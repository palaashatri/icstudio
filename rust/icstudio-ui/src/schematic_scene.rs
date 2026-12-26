//! Pure schematic canvas scene: deterministic placement, orthogonal wiring,
//! and hit testing for the workbench canvas.
//!
//! This module deliberately contains no gpui types, so the whole canvas model
//! is unit-testable; the workbench only paints what the scene describes.
//!
//! Placement precedence is IR positions, then the UI placement sidecar,
//! then the deterministic default grid (fixed slots in instance-name order,
//! three boxes per row). IR database units map 1:1 to canvas units,
//! translated by [`MARGIN`] so IR `(0, 0)` lands on the first default grid
//! slot (see [`ir_position_to_canvas`]).
//!
//! Every net shared by two or more named terminals is routed as an
//! orthogonal polyline: a pin stub to a vertical bus lane, the lane itself,
//! and a stub back to each other pin. Lane positions are derived from the
//! net's sorted position, so the same schematic always produces the same
//! scene. Graphical IR wires resolve between their pin anchor points as
//! orthogonal polylines (see [`orthogonal_wire_points`]); a wire whose
//! endpoint names an unknown instance or an out-of-range pin is skipped
//! and reported in [`SchematicScene::warnings`] instead of panicking.
//! Empty terminals are wire-only connectors, so they never take part in
//! net routing. Net labels render at their IR anchor positions, mapped
//! like instance positions. In Select mode a graphical wire segment
//! (within [`WIRE_HIT_TOLERANCE`], see [`SchematicScene::graphical_wire_at`])
//! selects that wire in the workbench, and a label selects its net
//! label; routed segments and otherwise unselected geometry only take
//! the cross-probe/highlight colouring the workbench derives from
//! their net name.
//!
//! A graphical wire carrying editable via points bypasses routing
//! entirely: its polyline is the from-anchor, the via points mapped
//! IR-to-canvas verbatim, and the to-anchor (see
//! [`SceneWire::via_points`]), even when that crosses an instance.
//! Wires without via points keep the routing above unchanged. Wire-mode
//! editing hits a wire segment within [`WIRE_HIT_TOLERANCE`] canvas
//! units of the segment and a via point within
//! [`VIA_POINT_HIT_TOLERANCE`] canvas units of its centre.
//!
//! Scene precedence: a resolved stored graphical wire suppresses the
//! generated routed lane for the *same definite pin pair* — the stored
//! wire renders alone for that pair. A routed segment carries its
//! definite pair in [`WireSegment::routed_endpoints`] exactly when the
//! router itself decides that pair: both pins of a two-pin net
//! (its bus-lane stub route, its A* chain, or the bus-lane fallback),
//! and each consecutive link of a multi-pin net's A* chain. A
//! multi-pin net's bus-lane route belongs to no pair (its stubs and
//! trunk are shared by every pin), so a stored wire between two of
//! its pins never suppresses it — the remaining pins still need the
//! shared lane. A dangling stored wire is not resolved and suppresses
//! nothing. The bend vertices of a definite-pair lane are the points
//! where two of its segments meet at a right angle (never a pin
//! anchor); they are materializable in Wire mode (see
//! [`SchematicScene::routed_bend_at`], tolerance
//! [`VIA_POINT_HIT_TOLERANCE`]). Presses on a multi-pin bus lane, on a
//! straight segment with no bend, or on a pin anchor have no bend.
//! Materializing a bend captures *every* bend of that lane's routed
//! path, in route order from the pair's canonical first pin anchor
//! to its second (see [`SchematicScene::routed_bends_for_pair`]):
//! straight-through (collinear) vertices and consecutive duplicate
//! points — in canvas coordinates, and again after snapping to IR
//! grid units — are dropped, while a point the path genuinely
//! revisits non-consecutively keeps one entry per visit.
//!
//! Graphical instance orientations rotate each pin anchor around the
//! instance centre (see [`orient_point`]): the quarter-turn cycles
//! counter-clockwise on the canvas and the mirror bit flips the
//! offset before rotating. The instance box itself stays the same
//! axis-aligned rectangle at its placed origin, and the hardcoded
//! device glyph drawn inside it keeps its classification and shapes;
//! only the anchors (and so routed/graphical wires and bus glyphs,
//! which follow the anchors) move. Because the box does not rotate
//! with its anchors, a rotated instance's anchors keep their
//! original distance from the centre and can lie outside the box
//! outline — on the top/bottom rays for a quarter turn of a side
//! pin, for example — rather than being re-projected onto the box.
//! A bound stored symbol is the exception for its body: its body
//! and pin-body shapes rotate with the orientation around the
//! centre (see the bound-symbol paragraph below), while its
//! connectors still end exactly on the rotated anchors.
//!
//! An instance whose name appears in the bound-symbol map of
//! [`layout_with_bound_symbols`](SchematicScene::layout_with_bound_symbols)
//! (the caller proves the binding — `bind_instance` for a subcircuit,
//! `bind_primitive` for a primitive — and keys the map by instance name)
//! renders its stored symbol instead of the hardcoded kind glyph: the
//! symbol's coordinate bounds are uniformly scaled (aspect preserved,
//! centred) into the instance box with +y flipped onto the canvas, then
//! its graphics (lines — axis-aligned or diagonal — rects honouring
//! `filled`, circles) paint in drawing order, followed per pin — in pin
//! order, the order the binding pairs pin `i` with terminal `i` — by
//! the pin body (anchor to endpoint, the IR +x rule) and an orthogonal
//! connector from that endpoint to the terminal's [`ScenePin`]
//! position, so the connector's outer end is exactly the point wires
//! attach to, under every orientation. The graphics and pin bodies
//! rotate with the instance orientation around the box centre
//! (reusing the [`orient_point`] dihedral mapping, so `R0` is
//! byte-identical to the unrotated mapping); the connectors are then
//! recomputed from each rotated endpoint to the (already rotated)
//! terminal, so they keep following the terminals exactly as before.
//! A text graphic paints as a [`SymbolShape::Text`] at the same
//! mapped, oriented position (see `stored_symbol_shapes`): the
//! stored format carries only a position and the string (no size
//! or anchor), so the position becomes the top-left anchor of the
//! draw-list text primitive / canvas label and the size and style
//! are the fixed conventions those consumers already use for
//! schematic labels (see [`SymbolShape::Text`]). An empty text
//! string renders nothing and does not count as a renderable
//! graphic (the stored format rejects empty text when the shape
//! is added, so the scene guard is defensive). Only a bound
//! symbol with no renderable graphic at all, a pin-count mismatch
//! with the instance, or a degenerate extent falls back to the
//! hardcoded glyph for that instance; instances with no bound
//! entry keep the glyphs exactly as before.
//!
//! Consecutive pins whose terminals parse (via
//! [`NetRef`](icstudio_schematic::NetRef)) to bit-selects or bus ranges
//! sharing one base, spanning a width of at least two, form one bus glyph
//! per run (see [`SceneBusGlyph`]): a thick bar just outside the instance
//! edge the run bundles onto, spanning the bit-pin anchors, labelled
//! `base[hi:lo]` with the indices normalized descending. The individual
//! bit pins stay the electrical anchors — wires still attach at their
//! positions exactly as for scalar pins — and instances without such a
//! run lay out and bound exactly as a purely scalar instance.
//!
//! Routing is obstacle-avoiding: when the stub/midpoint route (or a routed
//! net's bus-lane route) would cross an instance box inflated by
//! [`ROUTE_CLEARANCE`], the wire is rerouted with a deterministic grid A*
//! search (see `route_between`) on the [`SCHEMATIC_GRID`]-unit grid anchored
//! at the start pin, treating every non-endpoint instance's inflated box
//! as an obstacle. The two endpoint instances' own boxes are excepted, so
//! a pin anchor on a box edge is never an obstacle for its own wire. When
//! the current route crosses no inflated obstacle it is emitted unchanged,
//! byte for byte. When no route is found (an enclosed endpoint) or the
//! search exceeds its expansion cap, the stub route is kept and a warning
//! is recorded in [`SchematicScene::warnings`] instead of panicking.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use icstudio_schematic::{
    NetRef, Orientation, PinRef, SCHEMATIC_GRID, Schematic, Symbol as StoredSymbol,
    SymbolShape as StoredShape, Wire,
};

/// Width of one instance box in canvas units.
pub const INSTANCE_WIDTH: f32 = 160.0;
/// Height of one instance box in canvas units.
pub const INSTANCE_HEIGHT: f32 = 72.0;
/// Horizontal and vertical gap between instance boxes.
pub const INSTANCE_GAP: f32 = 32.0;
/// Horizontal gutter between topological signal-flow columns (aligned with
/// [`SCHEMATIC_GRID`] when combined with [`INSTANCE_WIDTH`]: `160 + 190 = 350`).
pub const SIGNAL_COLUMN_GAP: f32 = 190.0;
/// Vertical gutter between instances stacked in the same signal-flow column
/// (aligned with [`SCHEMATIC_GRID`] when combined with [`INSTANCE_HEIGHT`]: `72 + 128 = 200`).
pub const SIGNAL_ROW_GAP: f32 = 128.0;
/// Estimated bounding height of a schematic instance or pin annotation label.
pub const LABEL_HEIGHT: f32 = 14.0;
/// Vertical gap between an instance box and its outside name/model labels.
pub const LABEL_GAP: f32 = 3.0;
/// Spacing in canvas units between parallel vertical net trunks inside a channel.
pub const LANE_SPACING: f32 = 8.0;
/// Left and top margin before the first instance box.
pub const MARGIN: f32 = 24.0;
/// Instances per legacy row.
pub const COLUMNS: usize = 3;
/// Radius of a terminal pin dot.
pub const PIN_RADIUS: f32 = 4.0;
/// Canvas-distance tolerance for hit-testing a wire segment in Wire
/// mode and for graphical-wire selection in Select mode: a point
/// within this distance of a segment selects that wire.
pub const WIRE_HIT_TOLERANCE: f32 = 6.0;
/// Canvas-distance tolerance for hit-testing a via point in Wire mode:
/// a point within this distance of a via centre grabs that via point.
pub const VIA_POINT_HIT_TOLERANCE: f32 = 10.0;
/// Radius of a rendered via point dot.
pub const VIA_POINT_RADIUS: f32 = 5.0;
/// Thickness of a bus glyph bar, extending outward from the instance edge
/// it bundles its bit pins on. Wider than the 1px wire stroke so a bus
/// reads as a bundle, narrower than a pin spacing so neighbouring glyphs
/// stay distinct.
pub const BUS_GLYPH_THICKNESS: f32 = 8.0;
/// Gap between a bus glyph bar and its label.
pub const BUS_GLYPH_LABEL_GAP: f32 = 4.0;
/// Height of a bus glyph label, matching the net-label hit height.
pub const BUS_GLYPH_LABEL_HEIGHT: f32 = 18.0;
/// Decimal places kept by a canvas voltage annotation.
pub const ANNOTATION_DECIMALS: usize = 3;
/// Clearance kept between a bus lane and an instance box edge.
const LANE_CLEARANCE: f32 = 8.0;
/// Clearance by which instance boxes are inflated to form routing
/// obstacles: a route must not pass through the interior of any inflated
/// box except at its own endpoint instances' anchor edges.
pub const ROUTE_CLEARANCE: f32 = 25.0;
/// Routing grid step in canvas units: the [`SCHEMATIC_GRID`] database step,
/// mapped 1:1 to canvas units. A* grid lines are spaced by this step from
/// the start pin anchor, with the target anchor's lines inserted so the
/// endpoints stay exact.
const ROUTE_GRID_STEP: f32 = SCHEMATIC_GRID as f32;
/// Maximum number of A* state expansions per wire before giving up and
/// falling back to the stub route (with a recorded warning).
const ROUTE_EXPANSION_CAP: usize = 8192;
/// Cost added per direction change in the A* search, so equal-length paths
/// prefer fewer bends. Half a grid step keeps the Manhattan heuristic
/// admissible (every step costs at least its length).
const ROUTE_TURN_PENALTY: f32 = ROUTE_GRID_STEP / 2.0;
/// Largest number of regular grid lines generated along one axis. Wider
/// spans keep only the lines near the two anchors, which bounds the lattice
/// for far-flung placements; the expansion cap bounds the search itself.
const ROUTE_MAX_REGULAR_LINES: i64 = 256;

/// Formats a node voltage for a canvas annotation, bounded to three decimals.
///
/// A value that rounds to zero prints as `0.000`, never `-0.000`.
pub fn voltage_text(voltage: f64) -> String {
    let scale = 10f64.powi(-(ANNOTATION_DECIMALS as i32));
    let bounded = if voltage.abs() < 0.5 * scale {
        0.0
    } else {
        voltage
    };
    format!("{bounded:.*}", ANNOTATION_DECIMALS)
}

/// Maps an IR graphical position (database units on [`SCHEMATIC_GRID`])
/// to canvas coordinates: 1:1 with a [`MARGIN`] translation, so IR `(0, 0)`
/// is the first default grid slot at `(MARGIN, MARGIN)`.
pub fn ir_position_to_canvas(position: (i64, i64)) -> Point {
    Point::new(MARGIN + position.0 as f32, MARGIN + position.1 as f32)
}

/// Maps a canvas point back to IR database units, snapped to the nearest
/// [`SCHEMATIC_GRID`] multiple (the inverse of [`ir_position_to_canvas`]
/// for on-grid points).
pub fn canvas_position_to_ir(position: Point) -> (i64, i64) {
    let snap = |canvas: f32| -> i64 {
        (((canvas - MARGIN) / SCHEMATIC_GRID as f32).round() * SCHEMATIC_GRID as f32) as i64
    };
    (snap(position.x), snap(position.y))
}

/// Rotates an offset `(dx, dy)` by an orientation: the mirror bit
/// (when set) first flips `dx`, then the angle rotates
/// counter-clockwise as seen on the canvas (y grows downwards, so a
/// +90 degree turn maps east `(1, 0)` to north `(0, -1)`). This is
/// the dihedral action of the eight [`Orientation`]s: `R90` is
/// `(dy, -dx)`, `MX` is `(-dx, dy)`, `MXR90` is `(dy, dx)`, and so on.
fn oriented_offset(dx: f32, dy: f32, orientation: Orientation) -> (f32, f32) {
    match orientation {
        Orientation::R0 => (dx, dy),
        Orientation::R90 => (dy, -dx),
        Orientation::R180 => (-dx, -dy),
        Orientation::R270 => (-dy, dx),
        Orientation::MX => (-dx, dy),
        Orientation::MXR90 => (dy, dx),
        Orientation::MY => (dx, -dy),
        Orientation::MYR90 => (-dy, -dx),
    }
}

/// The point `point` rotated around `center` by `orientation` (see
/// [`oriented_offset`]): the offset's magnitude is preserved, so a
/// pin anchor keeps its distance from the instance centre under
/// every orientation.
pub fn orient_point(center: Point, point: Point, orientation: Orientation) -> Point {
    let (x, y) = oriented_offset(point.x - center.x, point.y - center.y, orientation);
    Point::new(center.x + x, center.y + y)
}

/// The box side a pin on `side` ends up on under `orientation`: the
/// side's direction from the centre is rotated exactly like a pin
/// offset, so a quarter turn moves side pins onto the top/bottom
/// rays.
fn oriented_side(side: PinSide, orientation: Orientation) -> PinSide {
    let (dx, dy) = match side {
        PinSide::Left => (-1.0, 0.0),
        PinSide::Right => (1.0, 0.0),
        PinSide::Top => (0.0, -1.0),
        PinSide::Bottom => (0.0, 1.0),
    };
    match oriented_offset(dx, dy, orientation) {
        (-1.0, 0.0) => PinSide::Left,
        (1.0, 0.0) => PinSide::Right,
        (0.0, -1.0) => PinSide::Top,
        _ => PinSide::Bottom,
    }
}

/// Orthogonal polyline points between two pin anchors: a direct segment
/// when the anchors share an axis, otherwise a horizontal stub from `from`
/// to the anchors' midpoint x, a vertical run, and a horizontal stub into
/// `to`. Always at least the two endpoints; consecutive points form the
/// segments of a [`SceneWire`].
pub fn orthogonal_wire_points(from: Point, to: Point) -> Vec<Point> {
    if from.x == to.x || from.y == to.y {
        return vec![from, to];
    }
    let mid_x = (from.x + to.x) / 2.0;
    vec![from, Point::new(mid_x, from.y), Point::new(mid_x, to.y), to]
}

/// Polyline of a wire carrying via points: `from`, each via point mapped
/// IR-to-canvas verbatim, then `to`. No orthogonalisation and no
/// obstacle avoidance is applied between consecutive points.
pub fn via_wire_points(from: Point, via: &[(i64, i64)], to: Point) -> Vec<Point> {
    let mut points = Vec::with_capacity(via.len() + 2);
    points.push(from);
    points.extend(via.iter().map(|point| ir_position_to_canvas(*point)));
    points.push(to);
    points
}

/// Polyline of the live click-to-place wire-creation preview: the start
/// pin anchor, each placed via point mapped IR-to-canvas, then the
/// snapped cursor point when there is one (otherwise the polyline ends
/// at the last placed via point, or at the start anchor when no via
/// point has been placed yet).
///
/// Placed legs mirror [`via_wire_points`] verbatim, so the preview of a
/// placed leg is exactly the geometry the committed wire will render;
/// bends placed on a shared axis therefore preview (and commit) as
/// orthogonal segments.
pub fn wire_creation_points(
    from: Point,
    via: &[(i64, i64)],
    cursor: Option<(i64, i64)>,
) -> Vec<Point> {
    let mut points = via_wire_points(from, via, from);
    points.pop();
    if let Some(cursor) = cursor {
        points.push(ir_position_to_canvas(cursor));
    }
    points
}

/// Distance from `point` to the closed segment `a`-`b` (canvas units).
fn point_segment_distance(point: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length_squared = dx * dx + dy * dy;
    let t = if length_squared == 0.0 {
        0.0
    } else {
        (((point.x - a.x) * dx + (point.y - a.y) * dy) / length_squared).clamp(0.0, 1.0)
    };
    let closest = Point::new(a.x + t * dx, a.y + t * dy);
    ((point.x - closest.x).powi(2) + (point.y - closest.y).powi(2)).sqrt()
}

/// A point in canvas coordinates (origin at the canvas top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

impl Point {
    /// Creates a point.
    pub const fn new(x: f32, y: f32) -> Self {
        Point { x, y }
    }
}

/// An axis-aligned rectangle in canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    /// The empty rectangle at the origin.
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    /// Creates a rectangle from its origin and size.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Centre point.
    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    /// Whether the point lies inside the half-open rectangle `[x, right) x [y, bottom)`.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Whether two rectangles share interior area.
    pub fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Rect::new(x, y, right - x, bottom - y)
    }
}

/// Which box edge a terminal pin sits on, after the instance's
/// orientation is applied to its anchor (see the module docs): for
/// an unrotated instance the anchor lies on this edge, while a
/// rotated anchor keeps its offset from the centre and can lie off
/// the (still axis-aligned) box outline along this side's ray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSide {
    /// Left edge of the instance box.
    Left,
    /// Right edge of the instance box.
    Right,
    /// Top edge of the instance box (a quarter-turned side pin).
    Top,
    /// Bottom edge of the instance box (a quarter-turned side pin).
    Bottom,
}

/// Device class drawn inside an instance box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    /// Two-terminal resistor.
    Resistor,
    /// Two-terminal capacitor.
    Capacitor,
    /// Two-terminal voltage source.
    VoltageSource,
    /// Two-terminal current source.
    CurrentSource,
    /// Four-terminal MOSFET.
    Mosfet,
    /// Two-terminal diode.
    Diode,
    /// Subcircuit block.
    Subcircuit,
}

impl SymbolKind {
    /// Classifies a durable master text (`primitive:<device>` or
    /// `subckt:<name>`); unknown masters draw as a subcircuit block.
    pub fn of(master: &str) -> Self {
        match master {
            "primitive:resistor" => SymbolKind::Resistor,
            "primitive:capacitor" => SymbolKind::Capacitor,
            "primitive:voltage_source" => SymbolKind::VoltageSource,
            "primitive:current_source" => SymbolKind::CurrentSource,
            "primitive:mosfet" => SymbolKind::Mosfet,
            "primitive:diode" => SymbolKind::Diode,
            _ => SymbolKind::Subcircuit,
        }
    }

    /// Visible name of the device class.
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::Resistor => "resistor",
            SymbolKind::Capacitor => "capacitor",
            SymbolKind::VoltageSource => "voltage source",
            SymbolKind::CurrentSource => "current source",
            SymbolKind::Mosfet => "MOSFET",
            SymbolKind::Diode => "diode",
            SymbolKind::Subcircuit => "subcircuit",
        }
    }
}

/// One paint primitive of a device symbol.
#[derive(Debug, Clone, PartialEq)]
pub enum SymbolShape {
    /// Straight segment stroke. The hardcoded glyphs are horizontal
    /// or vertical; a bound stored symbol may also carry a diagonal
    /// segment here, which the draw list paints as a two-point
    /// polyline between the same endpoints.
    Line {
        /// Stroke start.
        from: Point,
        /// Stroke end.
        to: Point,
    },
    /// Axis-aligned rectangle.
    Rect {
        /// Rectangle extent.
        rect: Rect,
        /// Whether the interior is filled (stored-symbol semantics);
        /// the hardcoded glyphs are outlines (`false`).
        filled: bool,
    },
    /// Circle, painted as its bounding box.
    Circle {
        /// Centre.
        center: Point,
        /// Radius.
        radius: f32,
    },
    /// Text label, from a bound stored symbol's text graphic (the
    /// hardcoded glyphs carry no text).
    ///
    /// The stored text graphic carries only its position and the
    /// string — no size, font, or anchor field exists in the stored
    /// format — so this variant carries exactly the mapped position
    /// and the string verbatim, and the downstream consumers pin
    /// the style from their existing schematic-label conventions:
    /// the draw list emits a `Text` primitive at this position
    /// (its documented top-left anchor) in its plain-text colour,
    /// and the canvas paints a caption-size label with its top-left
    /// at this position, like the net/bus labels. No per-symbol
    /// metric is invented and none is stored.
    Text {
        /// Mapped, oriented position in canvas coordinates; the
        /// top-left anchor for the downstream text consumers.
        position: Point,
        /// Text content, verbatim from the stored graphic.
        text: String,
    },
}

/// Symbol geometry of one device class inside an instance box.
///
/// Returns `true` when `model` denotes a P-channel MOSFET (`pmos`, `pfet`, `pch`).
pub fn is_pmos_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.contains("pmos")
        || lower.contains("pfet")
        || lower.contains("pch")
        || lower.starts_with("p_")
        || lower == "p"
}

fn mosfet_shapes(rect: Rect, pmos: bool) -> Vec<SymbolShape> {
    let center_x = rect.x + rect.width / 2.0;
    let center_y = rect.y + rect.height / 2.0;
    let left_x = rect.x;
    let right_x = rect.right();
    // Drain and source leads end on the pins at quarter height.
    let lead = rect.height / 4.0;
    let line = |from: Point, to: Point| SymbolShape::Line { from, to };
    let point = |x: f32, y: f32| Point::new(x, y);
    let mut shapes = Vec::new();
    if pmos {
        // Gate lead stops at the PMOS gate inversion bubble.
        shapes.push(line(
            point(left_x, center_y),
            point(center_x - 20.0, center_y),
        ));
        shapes.push(SymbolShape::Circle {
            center: point(center_x - 16.0, center_y),
            radius: 4.0,
        });
    } else {
        shapes.push(line(
            point(left_x, center_y),
            point(center_x - 12.0, center_y),
        ));
    }
    // Gate plate, insulating oxide gap, and channel bar.
    shapes.push(line(
        point(center_x - 12.0, center_y - 14.0),
        point(center_x - 12.0, center_y + 14.0),
    ));
    shapes.push(line(
        point(center_x - 6.0, center_y - lead - 2.0),
        point(center_x - 6.0, center_y + lead + 2.0),
    ));
    // Drain, bulk/body, and source leads.
    shapes.push(line(
        point(center_x - 6.0, center_y - lead),
        point(right_x, center_y - lead),
    ));
    shapes.push(line(
        point(center_x - 6.0, center_y),
        point(right_x, center_y),
    ));
    shapes.push(line(
        point(center_x - 6.0, center_y + lead),
        point(right_x, center_y + lead),
    ));
    // Bulk arrow: NMOS points inward toward channel; PMOS points outward.
    if pmos {
        shapes.push(line(
            point(center_x + 8.0, center_y),
            point(center_x + 1.0, center_y - 4.5),
        ));
        shapes.push(line(
            point(center_x + 8.0, center_y),
            point(center_x + 1.0, center_y + 4.5),
        ));
    } else {
        shapes.push(line(
            point(center_x - 2.0, center_y),
            point(center_x + 5.0, center_y - 4.5),
        ));
        shapes.push(line(
            point(center_x - 2.0, center_y),
            point(center_x + 5.0, center_y + 4.5),
        ));
    }
    shapes
}

fn subcircuit_shapes(rect: Rect, pins: &[ScenePin]) -> Vec<SymbolShape> {
    if pins.is_empty() {
        return symbol_shapes(SymbolKind::Subcircuit, rect);
    }
    let block = Rect::new(
        rect.x + 12.0,
        rect.y + 8.0,
        (rect.width - 24.0).max(8.0),
        (rect.height - 16.0).max(8.0),
    );
    let mut shapes = vec![SymbolShape::Rect {
        rect: block,
        filled: false,
    }];
    for pin in pins {
        match pin.side {
            PinSide::Left => {
                shapes.push(SymbolShape::Line {
                    from: Point::new(rect.x, pin.position.y),
                    to: Point::new(block.x, pin.position.y),
                });
                let text_y = (pin.position.y - 5.0).clamp(block.y + 2.0, block.bottom() - 12.0);
                shapes.push(SymbolShape::Text {
                    position: Point::new(block.x + 4.0, text_y),
                    text: pin.terminal.clone(),
                });
            }
            PinSide::Right => {
                shapes.push(SymbolShape::Line {
                    from: Point::new(block.right(), pin.position.y),
                    to: Point::new(rect.right(), pin.position.y),
                });
                let est_w = (pin.terminal.chars().count().min(8) as f32 * 5.8 + 4.0)
                    .min(block.width * 0.42);
                let text_y = (pin.position.y - 5.0).clamp(block.y + 2.0, block.bottom() - 12.0);
                shapes.push(SymbolShape::Text {
                    position: Point::new(block.right() - est_w, text_y),
                    text: pin.terminal.clone(),
                });
            }
            PinSide::Top => {
                shapes.push(SymbolShape::Line {
                    from: Point::new(pin.position.x, rect.y),
                    to: Point::new(pin.position.x, block.y),
                });
                let text_x = (pin.position.x - 10.0).clamp(block.x + 4.0, block.right() - 28.0);
                shapes.push(SymbolShape::Text {
                    position: Point::new(text_x, block.y + 2.0),
                    text: pin.terminal.clone(),
                });
            }
            PinSide::Bottom => {
                shapes.push(SymbolShape::Line {
                    from: Point::new(pin.position.x, block.bottom()),
                    to: Point::new(pin.position.x, rect.bottom()),
                });
                let text_x = (pin.position.x - 10.0).clamp(block.x + 4.0, block.right() - 28.0);
                shapes.push(SymbolShape::Text {
                    position: Point::new(text_x, block.bottom() - 12.0),
                    text: pin.terminal.clone(),
                });
            }
        }
    }
    shapes
}

/// Deterministic IEEE vector paint shapes for each device class, inside `rect`.
///
/// Labels are placed outside the body box by [`SceneInstance::name_label_rect`]
/// and [`SceneInstance::model_label_rect`], so primitive symbols sit vertically
/// centered inside `rect`. [`SymbolKind::Subcircuit`] keeps the bare fallback
/// block for callers without pin metadata; see [`symbol_shapes_for_instance`]
/// for PMOS bubbles and named subcircuit port pins.
pub fn symbol_shapes(kind: SymbolKind, rect: Rect) -> Vec<SymbolShape> {
    let center_x = rect.x + rect.width / 2.0;
    let center_y = rect.y + rect.height / 2.0;
    let left_x = rect.x + 8.0;
    let right_x = rect.right() - 8.0;
    let line = |from: Point, to: Point| SymbolShape::Line { from, to };
    let point = |x: f32, y: f32| Point::new(x, y);
    match kind {
        SymbolKind::Resistor => vec![
            line(point(left_x, center_y), point(center_x - 24.0, center_y)),
            line(
                point(center_x - 24.0, center_y),
                point(center_x - 20.0, center_y - 9.0),
            ),
            line(
                point(center_x - 20.0, center_y - 9.0),
                point(center_x - 12.0, center_y + 9.0),
            ),
            line(
                point(center_x - 12.0, center_y + 9.0),
                point(center_x - 4.0, center_y - 9.0),
            ),
            line(
                point(center_x - 4.0, center_y - 9.0),
                point(center_x + 4.0, center_y + 9.0),
            ),
            line(
                point(center_x + 4.0, center_y + 9.0),
                point(center_x + 12.0, center_y - 9.0),
            ),
            line(
                point(center_x + 12.0, center_y - 9.0),
                point(center_x + 20.0, center_y + 9.0),
            ),
            line(
                point(center_x + 20.0, center_y + 9.0),
                point(center_x + 24.0, center_y),
            ),
            line(point(center_x + 24.0, center_y), point(right_x, center_y)),
        ],
        SymbolKind::Capacitor => vec![
            line(point(left_x, center_y), point(center_x - 5.0, center_y)),
            line(
                point(center_x - 5.0, center_y - 14.0),
                point(center_x - 5.0, center_y + 14.0),
            ),
            line(
                point(center_x + 5.0, center_y - 14.0),
                point(center_x + 5.0, center_y + 14.0),
            ),
            line(point(center_x + 5.0, center_y), point(right_x, center_y)),
        ],
        SymbolKind::VoltageSource => vec![
            line(point(left_x, center_y), point(center_x - 16.0, center_y)),
            SymbolShape::Circle {
                center: point(center_x, center_y),
                radius: 16.0,
            },
            line(point(center_x + 16.0, center_y), point(right_x, center_y)),
            // Crisp '+' on the positive left side and '-' on the negative right side.
            line(
                point(center_x - 9.0, center_y),
                point(center_x - 3.0, center_y),
            ),
            line(
                point(center_x - 6.0, center_y - 3.0),
                point(center_x - 6.0, center_y + 3.0),
            ),
            line(
                point(center_x + 3.0, center_y),
                point(center_x + 9.0, center_y),
            ),
        ],
        SymbolKind::CurrentSource => vec![
            line(point(left_x, center_y), point(center_x - 16.0, center_y)),
            SymbolShape::Circle {
                center: point(center_x, center_y),
                radius: 16.0,
            },
            line(point(center_x + 16.0, center_y), point(right_x, center_y)),
            // Directional arrow pointing from pin 0 (`p`) toward pin 1 (`n`).
            line(
                point(center_x - 9.0, center_y),
                point(center_x + 8.0, center_y),
            ),
            line(
                point(center_x + 8.0, center_y),
                point(center_x + 2.0, center_y - 5.0),
            ),
            line(
                point(center_x + 8.0, center_y),
                point(center_x + 2.0, center_y + 5.0),
            ),
        ],
        SymbolKind::Mosfet => mosfet_shapes(rect, false),
        SymbolKind::Diode => vec![
            line(point(left_x, center_y), point(center_x - 12.0, center_y)),
            line(
                point(center_x - 12.0, center_y - 12.0),
                point(center_x - 12.0, center_y + 12.0),
            ),
            line(
                point(center_x - 12.0, center_y - 12.0),
                point(center_x + 10.0, center_y),
            ),
            line(
                point(center_x - 12.0, center_y + 12.0),
                point(center_x + 10.0, center_y),
            ),
            line(
                point(center_x + 10.0, center_y - 12.0),
                point(center_x + 10.0, center_y + 12.0),
            ),
            line(point(center_x + 10.0, center_y), point(right_x, center_y)),
        ],
        SymbolKind::Subcircuit => {
            let sub_y = rect.y + rect.height * 0.66;
            let lead = rect.width / 2.0 - 12.0;
            vec![
                SymbolShape::Rect {
                    rect: Rect::new(center_x - 40.0, sub_y - 14.0, 80.0, 28.0),
                    filled: false,
                },
                line(point(center_x - lead, sub_y), point(center_x - 40.0, sub_y)),
                line(point(center_x + 40.0, sub_y), point(center_x + lead, sub_y)),
            ]
        }
    }
}

/// Instance-aware IEEE vector paint shapes inside `rect`: draws a PMOS gate
/// inversion bubble and outward bulk arrow when `model` indicates PMOS, and
/// renders named port stubs/labels along edges for subcircuit blocks.
pub fn symbol_shapes_for_instance(
    kind: SymbolKind,
    rect: Rect,
    model: &str,
    pins: &[ScenePin],
) -> Vec<SymbolShape> {
    match kind {
        SymbolKind::Mosfet => mosfet_shapes(rect, is_pmos_model(model)),
        SymbolKind::Subcircuit => subcircuit_shapes(rect, pins),
        _ => symbol_shapes(kind, rect),
    }
}

/// One terminal pin of a placed instance.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenePin {
    terminal: String,
    index: usize,
    side: PinSide,
    position: Point,
    annotation: Option<String>,
    annotation_rect: Option<Rect>,
}

impl ScenePin {
    /// Net name bound to this terminal.
    pub fn terminal(&self) -> &str {
        &self.terminal
    }

    /// Zero-based terminal position on the instance.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Box edge the pin sits on.
    pub fn side(&self) -> PinSide {
        self.side
    }

    /// Pin dot centre in canvas coordinates.
    pub fn position(&self) -> Point {
        self.position
    }

    /// Voltage annotation text (`<net> <volts>`), when the scene was annotated.
    pub fn annotation(&self) -> Option<&str> {
        self.annotation.as_deref()
    }

    /// Guaranteed non-overlapping canvas bounding box for this pin's voltage
    /// annotation outside the instance body, when annotated.
    pub fn annotation_rect(&self) -> Option<Rect> {
        self.annotation_rect
    }
}

/// One instance box placed on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneInstance {
    name: String,
    master: String,
    model: String,
    rect: Rect,
    pins: Vec<ScenePin>,
    parameters: BTreeMap<String, String>,
    symbol: SymbolKind,
    orientation: Orientation,
    /// Canvas shapes of the bound stored symbol (see the module docs),
    /// in paint order; `None` renders the hardcoded kind glyph.
    stored_shapes: Option<Vec<SymbolShape>>,
    name_rect: Rect,
    model_rect: Option<Rect>,
}

impl SceneInstance {
    /// Instance name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Master in durable text form (`primitive:<device>` or `subckt:<name>`).
    pub fn master(&self) -> &str {
        &self.master
    }

    /// Model or value; empty for subcircuits.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Concise display subtitle: `model` when non-empty, else the stripped
    /// master cell/device name (`subckt:nand2` -> `"nand2"`).
    pub fn subtitle_text(&self) -> String {
        if !self.model.trim().is_empty() {
            self.model.clone()
        } else if let Some(cell) = self.master.strip_prefix("subckt:") {
            cell.to_string()
        } else if let Some(dev) = self.master.strip_prefix("primitive:") {
            dev.to_string()
        } else {
            self.master.clone()
        }
    }

    /// Box rectangle.
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// Guaranteed non-overlapping bounding box for the instance name above `rect`.
    pub fn name_label_rect(&self) -> Rect {
        self.name_rect
    }

    /// Guaranteed non-overlapping bounding box for the model/value subtitle below `rect`.
    pub fn model_label_rect(&self) -> Option<Rect> {
        self.model_rect
    }

    /// Every annotated pin index together with its non-overlapping canvas label box.
    pub fn annotation_rects(&self) -> Vec<(usize, Rect)> {
        self.pins
            .iter()
            .filter_map(|pin| pin.annotation_rect.map(|rect| (pin.index, rect)))
            .collect()
    }

    /// Terminal pins in terminal order.
    pub fn pins(&self) -> &[ScenePin] {
        &self.pins
    }

    /// First pin bound to `terminal`, if any.
    pub fn pin(&self, terminal: &str) -> Option<&ScenePin> {
        self.pins.iter().find(|pin| pin.terminal == terminal)
    }

    /// Instance parameters.
    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    /// Device class drawn inside the box.
    pub fn symbol(&self) -> SymbolKind {
        self.symbol
    }

    /// Graphical orientation of the instance (`R0` when the schematic
    /// carries no orientation record for it). The box stays the same
    /// axis-aligned rectangle and the hardcoded glyph keeps its
    /// shapes; the orientation is reflected in the pin anchors, and
    /// a bound stored symbol's body shapes rotate with it (see the
    /// module docs).
    pub fn orientation(&self) -> Orientation {
        self.orientation
    }

    /// Paint primitives of the device symbol, in box coordinates: the
    /// bound stored symbol's shapes when this instance resolved one
    /// (see the module docs), otherwise [`symbol_shapes_for_instance`].
    pub fn symbol_shapes(&self) -> Vec<SymbolShape> {
        match &self.stored_shapes {
            Some(shapes) => shapes.clone(),
            None => symbol_shapes_for_instance(self.symbol, self.rect, &self.model, &self.pins),
        }
    }

    /// Whether this instance renders a bound stored symbol instead of
    /// the hardcoded kind glyph.
    pub fn uses_stored_symbol(&self) -> bool {
        self.stored_shapes.is_some()
    }

    /// Bus glyphs formed by this instance's pins (see [`SceneBusGlyph`]),
    /// in pin order; empty for a purely scalar instance. These are the
    /// same glyphs the scene-level
    /// [`bus_glyphs`](SchematicScene::bus_glyphs) returns for this
    /// instance.
    pub fn bus_glyphs(&self) -> Vec<SceneBusGlyph> {
        bus_glyphs_for_instance(self)
    }
}

/// One wire segment: an orthogonal segment of a routed net, or one leg
/// of a graphical IR wire's polyline (which is orthogonal for a routed
/// wire and verbatim between anchors/via points for a via wire).
#[derive(Debug, Clone, PartialEq)]
pub struct WireSegment {
    net: String,
    from: Point,
    to: Point,
    /// Index into [`SchematicScene::graphical_wires`] when this segment
    /// belongs to a graphical wire; `None` for a routed net segment.
    graphical_index: Option<usize>,
    /// Index into the schematic's IR wire list when graphical; the
    /// stable identity Wire-mode via editing patches by.
    source_index: Option<usize>,
    /// Leg index within its graphical wire's polyline (0 for routed).
    segment_index: usize,
    /// Canonical definite endpoint pin pair this routed segment
    /// belongs to (see the module docs), or `None` for a graphical
    /// segment and for a routed segment of a multi-pin bus lane,
    /// which belongs to no single pair.
    routed_endpoints: Option<(PinRef, PinRef)>,
}

impl WireSegment {
    /// Net name this segment belongs to.
    pub fn net(&self) -> &str {
        &self.net
    }

    /// Segment start.
    pub fn from(&self) -> Point {
        self.from
    }

    /// Segment end.
    pub fn to(&self) -> Point {
        self.to
    }

    /// Whether the segment runs horizontally.
    pub fn horizontal(&self) -> bool {
        self.from.y == self.to.y
    }

    /// Whether the segment runs vertically.
    pub fn vertical(&self) -> bool {
        self.from.x == self.to.x
    }

    /// Length of the segment.
    pub fn length(&self) -> f32 {
        ((self.to.x - self.from.x).powi(2) + (self.to.y - self.from.y).powi(2)).sqrt()
    }

    /// Index into [`SchematicScene::graphical_wires`] for a graphical
    /// segment, or `None` for a routed net segment.
    pub fn graphical_wire_index(&self) -> Option<usize> {
        self.graphical_index
    }

    /// Index into the schematic's IR wires for a graphical segment.
    pub fn source_wire_index(&self) -> Option<usize> {
        self.source_index
    }

    /// Leg index within the graphical wire's polyline.
    pub fn segment_index(&self) -> usize {
        self.segment_index
    }

    /// The definite endpoint pin pair this routed segment was
    /// generated for (canonical order), or `None` when the segment
    /// belongs to no single pair: a graphical segment, or a stub or
    /// trunk segment of a multi-pin net's shared bus lane. Only
    /// segments with a pair can be suppressed by a stored graphical
    /// wire between the same pins, and only their bends are
    /// materializable (see [`SchematicScene::routed_bend_at`]).
    pub fn routed_endpoints(&self) -> Option<(&PinRef, &PinRef)> {
        self.routed_endpoints.as_ref().map(|(from, to)| (from, to))
    }
}

/// One bend vertex of an auto-routed named-net lane: a point where two
/// segments of the same definite pin pair meet at a right angle. The
/// pair are the lane's endpoint pins, so a bend identifies the stored
/// via wire that materializing it would create — the eligibility
/// rule is exactly that this pair exists (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct RoutedBend {
    from_pin: PinRef,
    to_pin: PinRef,
    point: Point,
    /// Index of this bend within [`RoutedBend::ordered_bends`] (its
    /// pair's full ordered bend list).
    bend_index: usize,
    /// Every bend of this bend's lane, in route order from the
    /// canonical first pin anchor to the second, as snapped IR
    /// coordinates (see [`SchematicScene::routed_bends_for_pair`]).
    ordered_bends: Vec<(i64, i64)>,
}

impl RoutedBend {
    /// First endpoint pin of the lane (canonical order).
    pub fn from_pin(&self) -> &PinRef {
        &self.from_pin
    }

    /// Second endpoint pin of the lane (canonical order).
    pub fn to_pin(&self) -> &PinRef {
        &self.to_pin
    }

    /// Bend vertex in canvas coordinates.
    pub fn point(&self) -> Point {
        self.point
    }

    /// Index of this bend within [`RoutedBend::ordered_bends`]: the
    /// entry a materializing drag replaces with the dragged position,
    /// every other entry staying at its lane position.
    pub fn bend_index(&self) -> usize {
        self.bend_index
    }

    /// Every bend of this lane's routed path, in route order from
    /// the first pin anchor ([`RoutedBend::from_pin`]) to the second,
    /// as snapped IR coordinates. This is the via list materializing
    /// this bend stores, with entry [`RoutedBend::bend_index`]
    /// replaced by the dragged snapped position.
    pub fn ordered_bends(&self) -> &[(i64, i64)] {
        &self.ordered_bends
    }
}

/// The unordered pin pair `(a, b)` in canonical (sorted) order.
fn canonical_pin_pair(a: &PinRef, b: &PinRef) -> (PinRef, PinRef) {
    if a <= b {
        (a.clone(), b.clone())
    } else {
        (b.clone(), a.clone())
    }
}

/// One graphical IR wire resolved between its two pin anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneWire {
    from: PinRef,
    to: PinRef,
    points: Vec<Point>,
    /// Via points in canvas coordinates; empty unless the IR wire
    /// carries via points (in which case `points` is anchors + these).
    via: Vec<Point>,
    /// Index into the schematic's IR wire list (insertion order); the
    /// identity Wire-mode via editing patches by, unaffected by the
    /// scene's canonical sort.
    source_index: usize,
    net: String,
}

impl SceneWire {
    /// First joined pin, as stored in the IR.
    pub fn from_pin(&self) -> &PinRef {
        &self.from
    }

    /// Second joined pin, as stored in the IR.
    pub fn to_pin(&self) -> &PinRef {
        &self.to
    }

    /// Orthogonal polyline points from the first anchor to the second.
    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// Net name shown for this wire: a non-empty endpoint terminal (the
    /// first pin's when both are named), or the synthetic `wire_<n>` name
    /// the netlister assigns an unnamed wire component when both
    /// terminals are empty.
    pub fn net(&self) -> &str {
        &self.net
    }

    /// Via points in canvas coordinates, in IR order; empty when the IR
    /// wire carries no via points (its `points` then come from routing).
    pub fn via_points(&self) -> &[Point] {
        &self.via
    }

    /// Whether the IR wire carries via points (and therefore bypasses
    /// routing with a verbatim polyline).
    pub fn has_via_points(&self) -> bool {
        !self.via.is_empty()
    }

    /// Index into the schematic's IR wire list (insertion order).
    pub fn source_index(&self) -> usize {
        self.source_index
    }

    /// Index into the via list at which a new via point nearest this
    /// canvas point would be inserted: the leg nearest the point maps
    /// to that insertion position (leg 0 is the from-anchor leg, the
    /// last leg appends). A wire without via points always inserts at
    /// 0, its only possible position, whatever its routed legs are.
    pub fn via_insertion_index(&self, point: Point) -> usize {
        if self.via.is_empty() {
            return 0;
        }
        let mut best_leg = 0usize;
        let mut best_distance = f32::MAX;
        for (leg, pair) in self.points.windows(2).enumerate() {
            let distance = point_segment_distance(point, pair[0], pair[1]);
            if distance < best_distance {
                best_distance = distance;
                best_leg = leg;
            }
        }
        best_leg.min(self.via.len())
    }

    /// Distance from a canvas point to this wire's polyline.
    fn polyline_distance(&self, point: Point) -> f32 {
        self.points
            .windows(2)
            .map(|pair| point_segment_distance(point, pair[0], pair[1]))
            .fold(f32::MAX, f32::min)
    }
}

/// One net label placed at its IR anchor position.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLabel {
    net: String,
    position: Point,
}

impl SceneLabel {
    /// Net reference the label names.
    pub fn net(&self) -> &str {
        &self.net
    }

    /// Label text: the net name itself.
    pub fn text(&self) -> &str {
        &self.net
    }

    /// Anchor position in canvas coordinates.
    pub fn position(&self) -> Point {
        self.position
    }
}

/// Estimated label width of a bus glyph, in canvas units.
///
/// Matches the per-character estimate the workbench uses for a net label
/// (`7` units per character plus padding, at least 16), so the scene
/// bounds, the draw list, and the canvas agree on where the label sits.
fn bus_label_width(label: &str) -> f32 {
    (label.chars().count() as f32 * 7.0 + 8.0).max(16.0)
}

/// One bus glyph: a maximal run of consecutive pins of one instance whose
/// terminals parse to bit-selects or bus ranges sharing a base and
/// spanning a width of at least two (see the module docs).
///
/// The glyph is presentation only. Its bit pins remain ordinary
/// [`ScenePin`]s and stay the electrical anchors for routed nets and
/// graphical wires; the glyph just groups them visually under one label.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneBusGlyph {
    instance: String,
    base: String,
    high: u16,
    low: u16,
    label: String,
    side: PinSide,
    rect: Rect,
    pin_indices: Vec<usize>,
    anchors: Vec<Point>,
    terminals: Vec<String>,
}

impl SceneBusGlyph {
    /// Name of the instance the bit pins belong to.
    pub fn instance(&self) -> &str {
        &self.instance
    }

    /// Bus base name shared by the grouped pins.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Highest bit index in the run.
    pub fn high(&self) -> u16 {
        self.high
    }

    /// Lowest bit index in the run.
    pub fn low(&self) -> u16 {
        self.low
    }

    /// Span width, `high - low + 1` (at least two for an emitted glyph).
    pub fn width(&self) -> usize {
        usize::from(self.high - self.low) + 1
    }

    /// Glyph label, `base[hi:lo]` with the indices normalized descending,
    /// whatever order the pins or a bus-range terminal were written in.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Label text (the same normalized `base[hi:lo]` spelling).
    pub fn text(&self) -> &str {
        &self.label
    }

    /// Box edge the glyph bar sits just outside of.
    pub fn side(&self) -> PinSide {
        self.side
    }

    /// Thick bar rectangle: [`BUS_GLYPH_THICKNESS`] across, just
    /// outside the anchors' side, spanning every grouped pin anchor
    /// (plus one pin radius at each end) along that side.
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// Terminal indices of the grouped bit pins, in terminal order.
    pub fn pin_indices(&self) -> &[usize] {
        &self.pin_indices
    }

    /// Canvas anchors of the grouped bit pins, parallel to
    /// [`pin_indices`](SceneBusGlyph::pin_indices); these are the points
    /// wires attach at.
    pub fn anchors(&self) -> &[Point] {
        &self.anchors
    }

    /// Terminal strings of the grouped pins, as stored in the IR and
    /// parallel to [`pin_indices`](SceneBusGlyph::pin_indices) (for a
    /// bus-range terminal this is the stored range spelling).
    pub fn terminals(&self) -> &[String] {
        &self.terminals
    }

    /// Anchor (top-left) of the glyph label: just outside the bar,
    /// centred on it along its long axis (vertically for a side bar,
    /// horizontally for a top/bottom bar from a rotated instance).
    pub fn label_position(&self) -> Point {
        let width = bus_label_width(&self.label);
        match self.side {
            PinSide::Left => Point::new(
                self.rect.x - width - BUS_GLYPH_LABEL_GAP,
                self.rect.y + (self.rect.height - BUS_GLYPH_LABEL_HEIGHT) / 2.0,
            ),
            PinSide::Right => Point::new(
                self.rect.right() + BUS_GLYPH_LABEL_GAP,
                self.rect.y + (self.rect.height - BUS_GLYPH_LABEL_HEIGHT) / 2.0,
            ),
            PinSide::Top => Point::new(
                self.rect.center().x - width / 2.0,
                self.rect.y - BUS_GLYPH_LABEL_HEIGHT - BUS_GLYPH_LABEL_GAP,
            ),
            PinSide::Bottom => Point::new(
                self.rect.center().x - width / 2.0,
                self.rect.bottom() + BUS_GLYPH_LABEL_GAP,
            ),
        }
    }

    /// Rectangle covered by the glyph label text.
    pub fn label_rect(&self) -> Rect {
        let position = self.label_position();
        Rect::new(
            position.x,
            position.y,
            bus_label_width(&self.label),
            BUS_GLYPH_LABEL_HEIGHT,
        )
    }

    /// Whether the point lies inside the glyph bar (the label area is not
    /// part of the hit region).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.rect.contains(x, y)
    }
}

/// A fully laid-out schematic canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SchematicScene {
    name: String,
    instances: Vec<SceneInstance>,
    wires: Vec<WireSegment>,
    graphical_wires: Vec<SceneWire>,
    labels: Vec<SceneLabel>,
    bus_glyphs: Vec<SceneBusGlyph>,
    warnings: Vec<String>,
    bounds: Rect,
}

impl SchematicScene {
    /// Lays out a schematic deterministically.
    ///
    /// IR positions, wires, and labels are consumed; instances the IR did
    /// not place keep their deterministic grid slot.
    pub fn layout(schematic: &Schematic) -> Self {
        Self::layout_with_positions(schematic, &BTreeMap::new())
    }

    /// Lays out a schematic with the placement precedence IR positions,
    /// then the UI placement sidecar, then the default grid.
    ///
    /// `positions` are canvas-space top-left corners keyed by instance name
    /// from the UI placement sidecar; an entry is shadowed whenever the
    /// schematic IR carries a position for that instance. Graphical wires
    /// resolve between pin anchors and their segments are appended after
    /// the routed net segments in [`wires`](SchematicScene::wires);
    /// dangling endpoints are skipped and collected in
    /// [`warnings`](SchematicScene::warnings). Labels render at their IR
    /// anchor positions (see [`SceneLabel`]).
    pub fn layout_with_positions(
        schematic: &Schematic,
        positions: &BTreeMap<String, Point>,
    ) -> Self {
        Self::layout_with_preview(schematic, positions, None)
    }

    /// Like [`layout_with_positions`](SchematicScene::layout_with_positions),
    /// but instances named in `bound` render the stored symbol bound to
    /// them (see the module docs). The caller owns the binding proof;
    /// this builder only re-checks that the symbol's pin count matches
    /// the instance's terminal count (a mismatch keeps the glyph).
    pub fn layout_with_bound_symbols(
        schematic: &Schematic,
        positions: &BTreeMap<String, Point>,
        bound: &BTreeMap<String, StoredSymbol>,
    ) -> Self {
        Self::layout_with_preview_bound(schematic, positions, None, bound)
    }

    /// Like [`layout_with_positions`](SchematicScene::layout_with_positions),
    /// but one instance's canvas origin is overridden by `preview`
    /// (instance name and canvas-space top-left corner), ahead of its IR
    /// position, the sidecar, and the grid. The workbench uses this to
    /// repaint a dragged instance at its snapped preview position without
    /// committing anything to the IR; the committed layout is always the
    /// plain [`layout_with_positions`](SchematicScene::layout_with_positions)
    /// result.
    pub fn layout_with_preview(
        schematic: &Schematic,
        positions: &BTreeMap<String, Point>,
        preview: Option<(&str, Point)>,
    ) -> Self {
        Self::layout_with_preview_bound(schematic, positions, preview, &BTreeMap::new())
    }

    /// [`layout_with_preview`](SchematicScene::layout_with_preview) with
    /// a bound-symbol map (see
    /// [`layout_with_bound_symbols`](SchematicScene::layout_with_bound_symbols)):
    /// the drag preview of a bound instance carries its stored symbol
    /// at the preview origin, exactly like the committed layout.
    pub fn layout_with_preview_bound(
        schematic: &Schematic,
        positions: &BTreeMap<String, Point>,
        preview: Option<(&str, Point)>,
        bound: &BTreeMap<String, StoredSymbol>,
    ) -> Self {
        let instances = layout_instances(schematic, positions, preview, bound);
        let (graphical_wires, graphical_warnings) =
            resolve_graphical_wires(&instances, schematic.wires());
        // Scene precedence (see the module docs): a resolved stored
        // graphical wire suppresses the generated routed lane for the
        // same definite pin pair, so the stored wire is the only
        // rendering of that pair. Dangling wires never resolve, so
        // they suppress nothing. Warnings keep their historical
        // order: routed nets first, then graphical wires.
        let suppressed: BTreeSet<(PinRef, PinRef)> = graphical_wires
            .iter()
            .map(|wire| canonical_pin_pair(&wire.from, &wire.to))
            .collect();
        let (mut wires, mut warnings) = route_nets(&instances, &suppressed);
        warnings.extend(graphical_warnings);
        for (graphical_index, wire) in graphical_wires.iter().enumerate() {
            for (segment_index, pair) in wire.points.windows(2).enumerate() {
                wires.push(WireSegment {
                    net: wire.net.clone(),
                    from: pair[0],
                    to: pair[1],
                    graphical_index: Some(graphical_index),
                    source_index: Some(wire.source_index),
                    segment_index,
                    routed_endpoints: None,
                });
            }
        }
        let labels: Vec<SceneLabel> = schematic
            .labels()
            .iter()
            .map(|label| SceneLabel {
                net: label.net.clone(),
                position: ir_position_to_canvas(label.position),
            })
            .collect();
        let bus_glyphs: Vec<SceneBusGlyph> =
            instances.iter().flat_map(bus_glyphs_for_instance).collect();
        let bounds = scene_bounds(&instances, &wires, &labels, &bus_glyphs);
        SchematicScene {
            name: schematic.name().to_string(),
            instances,
            wires,
            graphical_wires,
            labels,
            bus_glyphs,
            warnings,
            bounds,
        }
    }

    /// Schematic name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `true` when nothing was placed.
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Bounding box of every instance box and wire segment.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Bounding box covering [`bounds`](SchematicScene::bounds) plus every
    /// instance name label, model subtitle, and OP pin voltage annotation.
    pub fn visual_bounds(&self) -> Rect {
        let mut rect = self.bounds;
        for instance in &self.instances {
            rect = rect.union(&instance.name_rect);
            if let Some(model_rect) = instance.model_rect {
                rect = rect.union(&model_rect);
            }
            for pin in &instance.pins {
                if let Some(ann_rect) = pin.annotation_rect {
                    rect = rect.union(&ann_rect);
                }
            }
        }
        rect
    }

    /// Returns `true` when any pair among instance name labels, model labels,
    /// OP pin annotation boxes, or instance bodies overlaps.
    pub fn has_label_overlaps(&self) -> bool {
        let mut label_boxes = Vec::new();
        for instance in &self.instances {
            label_boxes.push(instance.name_rect);
            if let Some(model_rect) = instance.model_rect {
                label_boxes.push(model_rect);
            }
            for pin in &instance.pins {
                if let Some(ann_rect) = pin.annotation_rect {
                    label_boxes.push(ann_rect);
                }
            }
        }
        for (i, a) in label_boxes.iter().enumerate() {
            if self.instances.iter().any(|inst| inst.rect.overlaps(a)) {
                return true;
            }
            if label_boxes[i + 1..].iter().any(|b| a.overlaps(b)) {
                return true;
            }
        }
        false
    }

    /// Placed instance boxes in instance-name order.
    pub fn instances(&self) -> &[SceneInstance] {
        &self.instances
    }

    /// Routed wire segments, grouped by net in net-name order, followed
    /// by the segments of the graphical IR wires. A routed segment
    /// whose definite pin pair (see [`WireSegment::routed_endpoints`])
    /// is joined by a resolved stored graphical wire is suppressed:
    /// the stored wire's segments are the only rendering of that pair.
    pub fn wires(&self) -> &[WireSegment] {
        &self.wires
    }

    /// Graphical IR wires resolved between their pin anchors, in
    /// canonical endpoint order. Dangling wires are not present here;
    /// see [`warnings`](SchematicScene::warnings).
    pub fn graphical_wires(&self) -> &[SceneWire] {
        &self.graphical_wires
    }

    /// Net labels at their IR anchor positions, in IR order.
    pub fn labels(&self) -> &[SceneLabel] {
        &self.labels
    }

    /// Bus glyphs grouped from the instance pins, in instance-name order
    /// and then pin order. Empty when no instance carries a bus run of
    /// width two or more.
    pub fn bus_glyphs(&self) -> &[SceneBusGlyph] {
        &self.bus_glyphs
    }

    /// Non-fatal scene problems (for example dangling wire endpoints and
    /// routes that fell back to their stub), in net-name order for routed
    /// nets and then wire order for graphical wires. Empty for a
    /// well-formed graphical schematic.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Canvas position of one pin by instance name and pin index.
    pub fn pin_anchor(&self, instance: &str, pin: usize) -> Option<Point> {
        self.instance(instance)?
            .pins()
            .get(pin)
            .map(ScenePin::position)
    }

    /// The topmost bus glyph whose bar contains the point, if any.
    ///
    /// This is separate from [`hit_test`](SchematicScene::hit_test): the
    /// bar sits just outside its instance box, so a point on the bar hits
    /// the glyph here but no instance there.
    pub fn bus_glyph_at(&self, x: f32, y: f32) -> Option<&SceneBusGlyph> {
        self.bus_glyphs
            .iter()
            .rev()
            .find(|glyph| glyph.contains(x, y))
    }

    /// The graphical wire nearest the point, when within
    /// [`WIRE_HIT_TOLERANCE`] of its polyline: its index into
    /// [`graphical_wires`](SchematicScene::graphical_wires). Ties keep
    /// the earliest wire in scene order, so the result is stable.
    pub fn graphical_wire_at(&self, x: f32, y: f32) -> Option<usize> {
        let point = Point::new(x, y);
        let mut best: Option<(usize, f32)> = None;
        for (index, wire) in self.graphical_wires.iter().enumerate() {
            let distance = wire.polyline_distance(point);
            if distance <= WIRE_HIT_TOLERANCE
                && best.is_none_or(|(_, best_distance)| distance < best_distance)
            {
                best = Some((index, distance));
            }
        }
        best.map(|(index, _)| index)
    }

    /// The wire segment nearest the point, when within
    /// [`WIRE_HIT_TOLERANCE`]: its index into
    /// [`wires`](SchematicScene::wires) (routed and graphical segments
    /// alike). This is the empty-canvas test for Wire-mode via
    /// insertion: a point on any segment is not empty canvas.
    pub fn wire_segment_at(&self, x: f32, y: f32) -> Option<usize> {
        let point = Point::new(x, y);
        let mut best: Option<(usize, f32)> = None;
        for (index, segment) in self.wires.iter().enumerate() {
            let distance = point_segment_distance(point, segment.from, segment.to);
            if distance <= WIRE_HIT_TOLERANCE
                && best.is_none_or(|(_, best_distance)| distance < best_distance)
            {
                best = Some((index, distance));
            }
        }
        best.map(|(index, _)| index)
    }

    /// The via point nearest the point, when within
    /// [`VIA_POINT_HIT_TOLERANCE`] of its centre: `(graphical wire
    /// index, via index)`.
    pub fn via_point_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let mut best: Option<((usize, usize), f32)> = None;
        for (wire_index, wire) in self.graphical_wires.iter().enumerate() {
            for (via_index, via) in wire.via.iter().enumerate() {
                let distance = ((via.x - x).powi(2) + (via.y - y).powi(2)).sqrt();
                if distance <= VIA_POINT_HIT_TOLERANCE
                    && best.is_none_or(|(_, best_distance)| distance < best_distance)
                {
                    best = Some(((wire_index, via_index), distance));
                }
            }
        }
        best.map(|(hit, _)| hit)
    }

    /// Every bend vertex of every definite-pair routed lane: lanes
    /// in first-appearance (scene) order, bends within each lane in
    /// route order from the pair's canonical first pin anchor to
    /// its second (see the module docs for which lanes have a
    /// definite pair). A bend is a point where the lane's path
    /// changes direction at a right angle, excluding the pair's own
    /// pin anchors: multi-pin bus-lane stubs/trunks, straight
    /// segments, and straight-through (collinear) vertices
    /// contribute none. Each bend carries its index into, and a
    /// copy of, its lane's full ordered bend list (see
    /// [`RoutedBend::ordered_bends`]).
    pub fn routed_bends(&self) -> Vec<RoutedBend> {
        let mut bends = Vec::new();
        for ((from_pin, to_pin), segments) in self.routed_groups() {
            let Some(points) =
                self.ordered_bend_points(&(from_pin.clone(), to_pin.clone()), &segments)
            else {
                continue;
            };
            let (ordered_bends, indices) = snapped_bend_list(&points);
            for (point, bend_index) in points.into_iter().zip(indices) {
                bends.push(RoutedBend {
                    from_pin: from_pin.clone(),
                    to_pin: to_pin.clone(),
                    point,
                    bend_index,
                    ordered_bends: ordered_bends.clone(),
                });
            }
        }
        bends
    }

    /// Every bend of one definite pin pair's routed path, in route
    /// order from the pair's canonical first pin anchor to its
    /// second, as snapped IR coordinates (so every point is on the
    /// [`SCHEMATIC_GRID`] database grid, ready to store as a wire's
    /// via list). `pair` is canonicalized first, so either endpoint
    /// order returns the same anchor-to-anchor list.
    ///
    /// Ordering and dedup guarantees: the list walks the same
    /// polyline the lane renders, from the canonical first anchor
    /// to the second, keeping one entry per change of direction.
    /// Straight-through (collinear) vertices are not bends and
    /// never appear; consecutive duplicate points are dropped both
    /// in canvas coordinates (zero-length legs) and again after
    /// snapping to IR (two nearby canvas bends snapping to one grid
    /// point collapse to that point's first occurrence, which is
    /// also the [`RoutedBend::bend_index`] both bends report). A
    /// point the path genuinely revisits non-consecutively keeps
    /// one entry per visit. Returns empty when the pair has no
    /// definite routed lane in this scene — a straight lane with
    /// no bend, a multi-pin bus lane (no definite pair), a pair a
    /// stored wire already suppresses, or an unknown pin.
    ///
    /// Termination and exact segment coverage of the walk are
    /// guaranteed for every lane `route_nets` emits (bus-lane
    /// stubs/trunk and A* chains are single anchor-to-anchor
    /// trails); if a lane's segments ever failed to form one trail
    /// from anchor to anchor, the bends fall back to the historical
    /// incident-segment rule in first-appearance order (see
    /// `fallback_bend_points`).
    pub fn routed_bends_for_pair(&self, pair: &(PinRef, PinRef)) -> Vec<(i64, i64)> {
        let canonical = canonical_pin_pair(&pair.0, &pair.1);
        for ((from_pin, to_pin), segments) in self.routed_groups() {
            if (from_pin.clone(), to_pin.clone()) != canonical {
                continue;
            }
            let Some(points) = self.ordered_bend_points(&canonical, &segments) else {
                return Vec::new();
            };
            return snapped_bend_list(&points).0;
        }
        Vec::new()
    }

    /// Routed segments grouped by their definite pair, keeping
    /// first-appearance order so every derived list is
    /// deterministic.
    fn routed_groups(&self) -> Vec<((PinRef, PinRef), Vec<&WireSegment>)> {
        let mut groups: Vec<((PinRef, PinRef), Vec<&WireSegment>)> = Vec::new();
        for segment in &self.wires {
            let Some(pair) = segment.routed_endpoints.as_ref() else {
                continue;
            };
            match groups.iter_mut().find(|(key, _)| key == pair) {
                Some((_, segments)) => segments.push(segment),
                None => groups.push((pair.clone(), vec![segment])),
            }
        }
        groups
    }

    /// The bend vertices of one pair's lane in route order (canvas
    /// coordinates), or `None` when either pin anchor is unknown.
    fn ordered_bend_points(
        &self,
        pair: &(PinRef, PinRef),
        segments: &[&WireSegment],
    ) -> Option<Vec<Point>> {
        let from_anchor = self.pin_anchor(&pair.0.instance, pair.0.pin)?;
        let to_anchor = self.pin_anchor(&pair.1.instance, pair.1.pin)?;
        if let Some(polyline) = ordered_routed_polyline(segments, from_anchor, to_anchor) {
            return Some(bend_points_of_polyline(&polyline, from_anchor, to_anchor));
        }
        Some(fallback_bend_points(segments, from_anchor, to_anchor))
    }

    /// The routed-lane bend nearest the point, when within
    /// [`VIA_POINT_HIT_TOLERANCE`] of its vertex (the same tolerance
    /// family as a stored via point): the bend a Wire-mode press
    /// materializes. Ties keep the earliest bend in scene order.
    /// `None` everywhere else — notably on a multi-pin bus lane, on a
    /// straight segment, and at a pin anchor.
    pub fn routed_bend_at(&self, x: f32, y: f32) -> Option<RoutedBend> {
        let mut best: Option<(RoutedBend, f32)> = None;
        for bend in self.routed_bends() {
            let distance = ((bend.point.x - x).powi(2) + (bend.point.y - y).powi(2)).sqrt();
            if distance <= VIA_POINT_HIT_TOLERANCE
                && best
                    .as_ref()
                    .is_none_or(|(_, best_distance)| distance < *best_distance)
            {
                best = Some((bend, distance));
            }
        }
        best.map(|(bend, _)| bend)
    }

    /// The topmost instance containing the point, by name.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&str> {
        self.instances
            .iter()
            .rev()
            .find(|instance| instance.rect.contains(x, y))
            .map(SceneInstance::name)
    }

    /// Canvas position of a terminal pin.
    pub fn pin_position(&self, instance: &str, terminal: &str) -> Option<Point> {
        self.instance(instance)?
            .pin(terminal)
            .map(ScenePin::position)
    }

    /// One instance by name.
    pub fn instance(&self, name: &str) -> Option<&SceneInstance> {
        self.instances
            .binary_search_by(|instance| instance.name.as_str().cmp(name))
            .ok()
            .map(|index| &self.instances[index])
    }

    /// Returns a copy whose pins carry `<net> <voltage>` annotations.
    ///
    /// A pin is annotated only when its net has a voltage in `voltages`; the
    /// text is bounded to [`ANNOTATION_DECIMALS`] decimals. The layout itself
    /// is unchanged, so hit testing and wiring stay identical.
    pub fn with_net_voltages(&self, voltages: &BTreeMap<String, f64>) -> Self {
        let mut annotated = self.clone();
        for instance in &mut annotated.instances {
            for pin in &mut instance.pins {
                if let Some(voltage) = voltages.get(&pin.terminal) {
                    pin.annotation = Some(format!("{} {}", pin.terminal, voltage_text(*voltage)));
                }
            }
        }
        resolve_label_placements(&mut annotated.instances);
        annotated
    }
}

/// The polyline of one definite pair's lane, walked from `from`
/// anchor to `to` anchor over the pair's segments, or `None` when
/// the segments do not form one trail using every (non-degenerate)
/// segment exactly once and ending at `to`. The walk always takes
/// the earliest unused incident segment in scene order, which
/// reproduces the emitting route's own order for both lane shapes
/// `route_nets` produces: A* chains list their segments in path
/// order, and a bus lane's stubs-then-trunk emission still walks
/// stub -> trunk -> stub because only the trunk is incident at
/// each junction besides the stub just consumed. Consecutive
/// duplicate points are removed from the result.
fn ordered_routed_polyline(
    segments: &[&WireSegment],
    from: Point,
    to: Point,
) -> Option<Vec<Point>> {
    let usable: Vec<&WireSegment> = segments
        .iter()
        .copied()
        .filter(|segment| segment.from != segment.to)
        .collect();
    if usable.is_empty() {
        return None;
    }
    let mut used = vec![false; usable.len()];
    let mut points = vec![from];
    let mut current = from;
    while let Some(index) = usable
        .iter()
        .enumerate()
        .find(|(index, segment)| {
            !used[*index] && (segment.from == current || segment.to == current)
        })
        .map(|(index, _)| index)
    {
        used[index] = true;
        let segment = usable[index];
        current = if segment.from == current {
            segment.to
        } else {
            segment.from
        };
        points.push(current);
        if current == to {
            break;
        }
    }
    if points.last() != Some(&to) || used.iter().any(|used| !used) {
        return None;
    }
    points.dedup();
    Some(points)
}

/// The bends of an ordered lane polyline (canvas coordinates): the
/// interior points where the path changes axis (one leg horizontal,
/// the next vertical), excluding any point equal to either pin
/// anchor. Straight-through interior points (both legs on one axis)
/// are collinear and contribute none; a point revisited
/// non-consecutively contributes once per visit.
fn bend_points_of_polyline(points: &[Point], from_anchor: Point, to_anchor: Point) -> Vec<Point> {
    let mut bends = Vec::new();
    for index in 1..points.len().saturating_sub(1) {
        let (previous, point, next) = (points[index - 1], points[index], points[index + 1]);
        if point == from_anchor || point == to_anchor {
            continue;
        }
        let incoming_horizontal = previous.y == point.y;
        let outgoing_horizontal = point.y == next.y;
        if incoming_horizontal != outgoing_horizontal {
            bends.push(point);
        }
    }
    bends
}

/// Fallback bend detection for a lane whose segments do not form a
/// single anchor-to-anchor trail (never produced by `route_nets`
/// today): candidate vertices in first-appearance order, keeping
/// those with at least two incident segments of the pair, one
/// horizontal and one vertical, excluding the pin anchors. This is
/// the pre-route-order rule, kept so such a lane still reports the
/// same bends it always did.
fn fallback_bend_points(
    segments: &[&WireSegment],
    from_anchor: Point,
    to_anchor: Point,
) -> Vec<Point> {
    let mut vertices: Vec<Point> = Vec::new();
    for segment in segments {
        for point in [segment.from, segment.to] {
            if !vertices.contains(&point) {
                vertices.push(point);
            }
        }
    }
    let mut bends = Vec::new();
    for point in vertices {
        if point == from_anchor || point == to_anchor {
            continue;
        }
        let mut horizontal = false;
        let mut vertical = false;
        let mut incident = 0usize;
        for segment in segments.iter() {
            if segment.from == point {
                incident += 1;
                if segment.horizontal() {
                    horizontal = true;
                } else {
                    vertical = true;
                }
            }
            if segment.to == point {
                incident += 1;
                if segment.horizontal() {
                    horizontal = true;
                } else {
                    vertical = true;
                }
            }
        }
        if incident >= 2 && horizontal && vertical {
            bends.push(point);
        }
    }
    bends
}

/// Snaps canvas bend points to IR grid coordinates (see
/// [`canvas_position_to_ir`]) and drops consecutive duplicates the
/// snapping creates, returning the ordered IR list plus, per input
/// point, the index of its entry in that list (a collapsed
/// duplicate reports the first occurrence's index).
fn snapped_bend_list(points: &[Point]) -> (Vec<(i64, i64)>, Vec<usize>) {
    let mut ordered = Vec::new();
    let mut indices = Vec::with_capacity(points.len());
    for point in points {
        let ir = canvas_position_to_ir(*point);
        if ordered.last() == Some(&ir) {
            indices.push(ordered.len() - 1);
        } else {
            ordered.push(ir);
            indices.push(ordered.len() - 1);
        }
    }
    (ordered, indices)
}

fn is_supply_or_ground_net(net: &str) -> bool {
    let base = net.trim().trim_end_matches('!').to_ascii_lowercase();
    matches!(
        base.as_str(),
        "0" | "gnd"
            | "vss"
            | "vdd"
            | "vcc"
            | "vee"
            | "vbb"
            | "avdd"
            | "avss"
            | "dvdd"
            | "dvss"
            | "iovdd"
            | "iovss"
            | "vddh"
            | "vddl"
    )
}

fn looks_like_output_port(port: &str) -> bool {
    let lower = port.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "out" | "y" | "q" | "qb" | "sum" | "cout" | "carry" | "z" | "dout"
    ) || lower.starts_with("out_")
        || lower.starts_with("sum_")
        || lower.starts_with("cout")
}

/// Deterministic topological signal-flow placement for unpositioned instances:
/// independent sources on the left, logic/analog stages left-to-right by net
/// connectivity depth (ignoring supply/ground rails), and output/loads right,
/// deterministically sorted by instance name within each column.
fn topological_slots(
    schematic: &Schematic,
    bound: &BTreeMap<String, StoredSymbol>,
) -> BTreeMap<String, Point> {
    use icstudio_schematic::PinDirection;

    let instances: Vec<&icstudio_schematic::Instance> = schematic.instances().values().collect();
    let count = instances.len();
    if count == 0 {
        return BTreeMap::new();
    }

    struct NodeMeta {
        name: String,
        sig_nets: Vec<String>,
        input_nets: BTreeSet<String>,
        is_source: bool,
        is_passive_two_term: bool,
        is_mosfet: bool,
    }

    let mut nodes = Vec::with_capacity(count);
    let mut net_degree: BTreeMap<String, usize> = BTreeMap::new();
    for instance in &instances {
        let master = instance.master().text();
        let kind = SymbolKind::of(&master);
        let is_source = matches!(kind, SymbolKind::VoltageSource | SymbolKind::CurrentSource);
        let is_passive_two_term = matches!(
            kind,
            SymbolKind::Resistor | SymbolKind::Capacitor | SymbolKind::Diode
        );
        let is_mosfet = kind == SymbolKind::Mosfet;
        let stored = bound.get(instance.name());

        let mut sig_nets = Vec::new();
        let mut seen = BTreeSet::new();
        let mut input_nets = BTreeSet::new();
        for (pin_idx, net) in instance.terminals().iter().enumerate() {
            if net.is_empty() || is_supply_or_ground_net(net) {
                continue;
            }
            let dir = stored
                .and_then(|s| s.pins().get(pin_idx))
                .map(|p| p.direction());
            if dir == Some(PinDirection::Power) {
                continue;
            }
            if dir == Some(PinDirection::Input)
                || (dir.is_none() && is_mosfet && pin_idx == 1)
                || (dir.is_none() && kind == SymbolKind::Diode && pin_idx == 0)
            {
                input_nets.insert(net.clone());
            }
            if seen.insert(net.clone()) {
                sig_nets.push(net.clone());
            }
        }
        for net in &sig_nets {
            *net_degree.entry(net.clone()).or_insert(0) += 1;
        }
        nodes.push(NodeMeta {
            name: instance.name().to_string(),
            sig_nets,
            input_nets,
            is_source,
            is_passive_two_term,
            is_mosfet,
        });
    }

    let mut cols: Vec<Option<usize>> = vec![None; count];
    let mut known_nets: BTreeSet<String> = BTreeSet::new();
    let has_sources = nodes.iter().any(|n| n.is_source);

    if has_sources {
        for (idx, node) in nodes.iter().enumerate() {
            if node.is_source {
                cols[idx] = Some(0);
                for net in &node.sig_nets {
                    known_nets.insert(net.clone());
                }
            }
        }
    }

    for port in schematic.ports() {
        if !port.is_empty() && !is_supply_or_ground_net(port) && !looks_like_output_port(port) {
            known_nets.insert(port.clone());
        }
    }

    // Seed components lacking independent sources or input ports so disconnected
    // chains (e.g. `R1..R5`) and subcircuits flow cleanly left-to-right.
    let mut visited_comp = vec![false; count];
    for start in 0..count {
        if visited_comp[start] || cols[start].is_some() {
            visited_comp[start] = true;
            continue;
        }
        let mut stack = vec![start];
        let mut component = Vec::new();
        visited_comp[start] = true;
        while let Some(curr) = stack.pop() {
            component.push(curr);
            for (other, other_node) in nodes.iter().enumerate() {
                if !visited_comp[other]
                    && cols[other].is_none()
                    && nodes[curr]
                        .sig_nets
                        .iter()
                        .any(|net| other_node.sig_nets.contains(net))
                {
                    visited_comp[other] = true;
                    stack.push(other);
                }
            }
        }
        let touches_known = component
            .iter()
            .any(|idx| nodes[*idx].sig_nets.iter().any(|n| known_nets.contains(n)));
        if !touches_known && component.len() >= 2 {
            component.sort();
            let mut seed_net: Option<String> = None;
            // Prefer non-passive active device root (or first chain resistor), picking a degree-1 terminal.
            for prefer_non_passive in [true, false] {
                for &idx in &component {
                    if prefer_non_passive && nodes[idx].is_passive_two_term {
                        continue;
                    }
                    let candidate = nodes[idx]
                        .input_nets
                        .iter()
                        .find(|n| net_degree.get(*n).copied().unwrap_or(0) == 1)
                        .or_else(|| {
                            nodes[idx]
                                .sig_nets
                                .iter()
                                .find(|n| net_degree.get(*n).copied().unwrap_or(0) == 1)
                        })
                        .or_else(|| nodes[idx].sig_nets.first());
                    if let Some(net) = candidate {
                        seed_net = Some(net.clone());
                        break;
                    }
                }
                if seed_net.is_some() {
                    break;
                }
            }
            if let Some(net) = seed_net {
                known_nets.insert(net);
            }
        }
    }

    let mut current_col = usize::from(has_sources);
    loop {
        let remaining: Vec<usize> = (0..count).filter(|idx| cols[*idx].is_none()).collect();
        if remaining.is_empty() {
            break;
        }

        // Handle pure floating/rail-only or isolated single-device components.
        let mut placed_any_touching = remaining
            .iter()
            .any(|&idx| nodes[idx].sig_nets.iter().any(|n| known_nets.contains(n)));
        if !placed_any_touching {
            for &idx in &remaining {
                cols[idx] = Some(current_col);
            }
            break;
        }

        // Partition ready frontier: prefer drivers / multi-net stages before terminal shunt loads
        // when those drivers still need to propagate downstream signals on the same column.
        let mut ready_active = Vec::new();
        let mut ready_loads = Vec::new();
        for &idx in &remaining {
            let node = &nodes[idx];
            if node.sig_nets.is_empty() {
                ready_loads.push(idx);
                continue;
            }
            let known_cnt = node
                .sig_nets
                .iter()
                .filter(|n| known_nets.contains(*n))
                .count();
            if known_cnt == 0 {
                continue;
            }
            let unknown_cnt = node.sig_nets.len() - known_cnt;
            let is_shunt_load = node.is_passive_two_term && node.sig_nets.len() == 1;
            let ready = if !node.input_nets.is_empty() {
                node.input_nets.iter().all(|n| known_nets.contains(n))
                    && (node.is_mosfet || unknown_cnt <= 1 || known_cnt >= node.input_nets.len())
            } else {
                unknown_cnt <= 1
            };
            if ready {
                if is_shunt_load && unknown_cnt == 0 {
                    ready_loads.push(idx);
                } else {
                    ready_active.push(idx);
                }
            }
        }

        let wave = if !ready_active.is_empty() {
            ready_active
        } else if !ready_loads.is_empty() {
            // Only emit terminal loads once no remaining active device feeds those nets.
            ready_loads
        } else {
            // Feedback loop / cycle tie-breaker: advance highest known-input-ratio nodes.
            let mut best_score = (0usize, 0usize, 0usize);
            let mut best = Vec::new();
            for &idx in &remaining {
                let node = &nodes[idx];
                let known_inputs = node
                    .input_nets
                    .iter()
                    .filter(|n| known_nets.contains(*n))
                    .count();
                let known_cnt = node
                    .sig_nets
                    .iter()
                    .filter(|n| known_nets.contains(*n))
                    .count();
                if known_cnt == 0 {
                    continue;
                }
                let total = node.sig_nets.len().max(1);
                let ratio_bp = (known_cnt * 1000) / total;
                let non_load = usize::from(!(node.is_passive_two_term && total == 1));
                let score = (non_load, known_inputs, ratio_bp);
                if score > best_score {
                    best_score = score;
                    best.clear();
                    best.push(idx);
                } else if score == best_score {
                    best.push(idx);
                }
            }
            placed_any_touching = !best.is_empty();
            if !placed_any_touching {
                for &idx in &remaining {
                    cols[idx] = Some(current_col);
                }
                break;
            }
            best
        };

        for idx in &wave {
            cols[*idx] = Some(current_col);
        }
        for idx in wave {
            for net in &nodes[idx].sig_nets {
                known_nets.insert(net.clone());
            }
        }
        current_col += 1;
    }

    let mut columns: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (idx, col) in cols.into_iter().enumerate() {
        columns
            .entry(col.unwrap_or(0))
            .or_default()
            .push(nodes[idx].name.clone());
    }
    let mut slots = BTreeMap::new();
    for (col, mut names) in columns {
        names.sort();
        let x = MARGIN + col as f32 * (INSTANCE_WIDTH + SIGNAL_COLUMN_GAP);
        for (row, name) in names.into_iter().enumerate() {
            let y = MARGIN + row as f32 * (INSTANCE_HEIGHT + SIGNAL_ROW_GAP);
            slots.insert(name, Point::new(x, y));
        }
    }
    slots
}

fn text_box_width(text: &str) -> f32 {
    (text.chars().count().max(1) as f32 * 6.8 + 6.0).max(20.0)
}

fn resolve_label_placements(instances: &mut [SceneInstance]) {
    let mut occupied: Vec<Rect> = instances.iter().map(|inst| inst.rect).collect();
    for inst in instances.iter_mut() {
        let name_w = text_box_width(&inst.name);
        let mut name_rect = Rect::new(
            inst.rect.x + (inst.rect.width - name_w) * 0.5,
            inst.rect.y - LABEL_HEIGHT - LABEL_GAP,
            name_w,
            LABEL_HEIGHT,
        );
        while occupied.iter().any(|r| r.overlaps(&name_rect)) {
            name_rect.y -= LABEL_HEIGHT + 2.0;
        }
        occupied.push(name_rect);
        inst.name_rect = name_rect;

        let subtitle = inst.subtitle_text();
        if subtitle.is_empty() {
            inst.model_rect = None;
        } else {
            let sub_w = text_box_width(&subtitle);
            let mut model_rect = Rect::new(
                inst.rect.x + (inst.rect.width - sub_w) * 0.5,
                inst.rect.bottom() + LABEL_GAP,
                sub_w,
                LABEL_HEIGHT,
            );
            while occupied.iter().any(|r| r.overlaps(&model_rect)) {
                model_rect.y += LABEL_HEIGHT + 2.0;
            }
            occupied.push(model_rect);
            inst.model_rect = Some(model_rect);
        }
    }

    for inst in instances.iter_mut() {
        let name_bottom_y = inst.name_rect.y;
        let model_bottom_y = inst
            .model_rect
            .map_or(inst.rect.bottom(), |rect| rect.bottom());
        for pin in &mut inst.pins {
            let Some(text) = &pin.annotation else {
                pin.annotation_rect = None;
                continue;
            };
            let w = text_box_width(text);
            let base = match pin.side {
                PinSide::Left => Rect::new(
                    pin.position.x - 6.0 - w,
                    pin.position.y - LABEL_HEIGHT - 2.0,
                    w,
                    LABEL_HEIGHT,
                ),
                PinSide::Right => Rect::new(
                    pin.position.x + 6.0,
                    pin.position.y - LABEL_HEIGHT - 2.0,
                    w,
                    LABEL_HEIGHT,
                ),
                PinSide::Top => Rect::new(
                    pin.position.x + 6.0,
                    name_bottom_y - LABEL_HEIGHT - 4.0,
                    w,
                    LABEL_HEIGHT,
                ),
                PinSide::Bottom => {
                    Rect::new(pin.position.x + 6.0, model_bottom_y + 4.0, w, LABEL_HEIGHT)
                }
            };
            let mut chosen = None;
            let step = LABEL_HEIGHT + 2.0;
            let v_offsets = [
                0.0,
                -step,
                step,
                -2.0 * step,
                2.0 * step,
                -3.0 * step,
                3.0 * step,
            ];
            for dy in v_offsets {
                let candidate = Rect::new(base.x, base.y + dy, base.width, base.height);
                if !occupied.iter().any(|r| r.overlaps(&candidate)) {
                    chosen = Some(candidate);
                    break;
                }
            }
            let resolved = chosen.unwrap_or_else(|| {
                let mut fallback = base;
                let dir = if pin.side == PinSide::Left {
                    -(w + 8.0)
                } else {
                    w + 8.0
                };
                for _ in 0..16 {
                    if !occupied.iter().any(|r| r.overlaps(&fallback)) {
                        break;
                    }
                    fallback.x += dir;
                }
                fallback
            });
            occupied.push(resolved);
            pin.annotation_rect = Some(resolved);
        }
    }
}

fn layout_instances(
    schematic: &Schematic,
    positions: &BTreeMap<String, Point>,
    preview: Option<(&str, Point)>,
    bound: &BTreeMap<String, StoredSymbol>,
) -> Vec<SceneInstance> {
    let slots = topological_slots(schematic, bound);
    let mut instances: Vec<SceneInstance> = schematic
        .instances()
        .values()
        .map(|instance| {
            let slot_origin = slots
                .get(instance.name())
                .copied()
                .unwrap_or(Point::new(MARGIN, MARGIN));
            let auto_rect = Rect::new(
                slot_origin.x,
                slot_origin.y,
                INSTANCE_WIDTH,
                INSTANCE_HEIGHT,
            );
            // Precedence: drag preview, then IR position, then the sidecar,
            // then the topological signal-flow slot.
            let rect = match preview.filter(|(name, _)| *name == instance.name()) {
                Some((_, origin)) => Rect::new(origin.x, origin.y, INSTANCE_WIDTH, INSTANCE_HEIGHT),
                None => match schematic.position(instance.name()) {
                    Some(position) => {
                        let origin = ir_position_to_canvas(position);
                        Rect::new(origin.x, origin.y, INSTANCE_WIDTH, INSTANCE_HEIGHT)
                    }
                    None => positions
                        .get(instance.name())
                        .map(|position| {
                            Rect::new(position.x, position.y, INSTANCE_WIDTH, INSTANCE_HEIGHT)
                        })
                        .unwrap_or(auto_rect),
                },
            };
            let master = instance.master().text();
            let orientation = schematic.orientation(instance.name());
            // A stored symbol draws itself; the built-in transistor glyph,
            // also the fallback for an undrawable symbol, needs its pins
            // where it draws the leads.
            let mut pins = layout_pins(instance.terminals(), rect, orientation, None);
            let stored_shapes = bound
                .get(instance.name())
                .and_then(|symbol| stored_symbol_shapes(symbol, &pins, rect, orientation));
            if stored_shapes.is_none() && SymbolKind::of(&master) == SymbolKind::Mosfet {
                let pmos = Some(is_pmos_model(instance.model_or_value()));
                pins = layout_pins(instance.terminals(), rect, orientation, pmos);
            }
            SceneInstance {
                name: instance.name().to_string(),
                symbol: SymbolKind::of(&master),
                master,
                model: instance.model_or_value().to_string(),
                rect,
                pins,
                parameters: instance.parameters().clone(),
                orientation,
                stored_shapes,
                name_rect: Rect::ZERO,
                model_rect: None,
            }
        })
        .collect();
    resolve_label_placements(&mut instances);
    instances
}

/// Canvas shapes of one bound stored `symbol` inside the instance box
/// `rect`, for the laid-out terminal `pins` (see the module docs):
/// graphics in drawing order, then per pin its body segment and the
/// orthogonal connector ending exactly at that pin's position — pin
/// `i` of the symbol pairs with terminal `i` by the binding the caller
/// proved, and with `pins[i]` by construction here, so the connector
/// endpoint cannot drift from the wire attach point.
///
/// The graphics and the pin bodies rotate by `orientation` around
/// the box centre, reusing [`orient_point`] (the same dihedral
/// mapping `layout_pins` applies to the terminals: `R90` is
/// `(dy, -dx)`, `MX` is `(-dx, dy)`, and so on). Rects rotate by
/// their two mapped corners and renormalize to an axis-aligned
/// rect; a circle's centre rotates and its radius is unchanged.
/// The connectors are recomputed from each rotated endpoint to the
/// terminal exactly as before, so their outer end still lands on
/// the wire attach point. `R0` takes the identity branch in
/// `orient` below, so its output is byte-identical to the
/// unrotated mapping.
///
/// A diagonal line graphic renders as a [`SymbolShape::Line`]
/// segment between its mapped endpoints instead of rejecting the
/// whole instance: `Line` is already segment-capable in the scene
/// and the draw list paints any `Line` as a two-point polyline
/// (the stored graphic carries only its endpoints — no thickness
/// or colour field to preserve).
///
/// A text graphic renders as a [`SymbolShape::Text`] at its mapped
/// position, rotated by `orientation` around the box centre exactly
/// like every other graphic (position only — the text itself is
/// never rotated, because the consumers paint axis-aligned labels):
/// the stored text carries only a position and the string (no size
/// or anchor to honour), so the mapped position is the top-left
/// anchor the draw list and the canvas already use for schematic
/// labels, and those consumers pin the fixed caption size/style
/// documented on [`SymbolShape::Text`]. An empty text string
/// renders nothing and does not count as a renderable graphic; the
/// stored format already rejects empty text when a shape is added,
/// so this guard is defensive only.
///
/// `None` (the caller then keeps the hardcoded glyph) only when
/// the symbol cannot render at all: a pin-count mismatch, no
/// extent or a degenerate (zero-width or zero-height) extent to
/// scale, or no renderable graphic (there are none, or every one
/// is an empty text).
#[inline(never)]
fn stored_symbol_shapes(
    symbol: &StoredSymbol,
    pins: &[ScenePin],
    rect: Rect,
    orientation: Orientation,
) -> Option<Vec<SymbolShape>> {
    if symbol.pins().len() != pins.len() {
        return None;
    }
    let bounds = symbol.bounds()?;
    let (min_x, min_y) = bounds.min();
    let (max_x, max_y) = bounds.max();
    let (span_x, span_y) = (max_x - min_x, max_y - min_y);
    if span_x <= 0 || span_y <= 0 {
        return None;
    }
    let scale = (rect.width / span_x as f32).min(rect.height / span_y as f32);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    // Uniform fit, centred in the box; the stored +y axis flips onto
    // the canvas (the largest stored y lands on the top inset).
    let inset_x = rect.x + (rect.width - span_x as f32 * scale) / 2.0;
    let inset_y = rect.y + (rect.height - span_y as f32 * scale) / 2.0;
    let map = |x: i64, y: i64| {
        Point::new(
            inset_x + (x - min_x) as f32 * scale,
            inset_y + (max_y - y) as f32 * scale,
        )
    };
    // Rotate a mapped body point by the instance orientation around
    // the box centre. `R0` is the identity (no arithmetic), which
    // keeps the unrotated output byte-identical.
    let center = rect.center();
    let orient = |point: Point| {
        if orientation == Orientation::R0 {
            point
        } else {
            orient_point(center, point, orientation)
        }
    };
    let mut shapes = Vec::new();
    let mut has_renderable_graphic = false;
    for graphic in symbol.graphics() {
        match graphic {
            StoredShape::Line { a, b } => {
                has_renderable_graphic = true;
                shapes.push(SymbolShape::Line {
                    from: orient(map(a.0, a.1)),
                    to: orient(map(b.0, b.1)),
                });
            }
            StoredShape::Rect { a, b, filled } => {
                has_renderable_graphic = true;
                let first = orient(map(a.0, a.1));
                let second = orient(map(b.0, b.1));
                shapes.push(SymbolShape::Rect {
                    rect: Rect::new(
                        first.x.min(second.x),
                        first.y.min(second.y),
                        (second.x - first.x).abs(),
                        (second.y - first.y).abs(),
                    ),
                    filled: *filled,
                });
            }
            StoredShape::Circle { center, radius } => {
                has_renderable_graphic = true;
                shapes.push(SymbolShape::Circle {
                    center: orient(map(center.0, center.1)),
                    radius: *radius as f32 * scale,
                });
            }
            StoredShape::Text { position, text } => {
                // An empty string renders nothing and does not make
                // the symbol renderable on its own (see the doc
                // comment above); a non-empty text is renderable
                // by itself, so a text-only symbol paints its text
                // instead of falling back to the glyph.
                if !text.is_empty() {
                    has_renderable_graphic = true;
                    shapes.push(SymbolShape::Text {
                        position: orient(map(position.0, position.1)),
                        text: text.clone(),
                    });
                }
            }
        }
    }
    if !has_renderable_graphic {
        return None;
    }
    for (symbol_pin, pin) in symbol.pins().iter().zip(pins) {
        let anchor = orient(map(symbol_pin.anchor().0, symbol_pin.anchor().1));
        let endpoint = orient(map(symbol_pin.endpoint().0, symbol_pin.endpoint().1));
        shapes.push(SymbolShape::Line {
            from: anchor,
            to: endpoint,
        });
        let terminal = pin.position();
        if endpoint == terminal {
            continue;
        }
        if endpoint.x == terminal.x || endpoint.y == terminal.y {
            shapes.push(SymbolShape::Line {
                from: endpoint,
                to: terminal,
            });
        } else {
            let elbow = Point::new(terminal.x, endpoint.y);
            shapes.push(SymbolShape::Line {
                from: endpoint,
                to: elbow,
            });
            shapes.push(SymbolShape::Line {
                from: elbow,
                to: terminal,
            });
        }
    }
    Some(shapes)
}

/// Distributes pins on the left and right edges: even indices left, odd
/// right, each side evenly spaced by the pin's order on that side.
///
/// Pins of a qualifying bus run (see [`qualifying_bus_runs`]) are the one
/// exception: the whole run bundles onto the edge its first pin would
/// have taken, so a single bus glyph can span it instead of the bits
/// alternating between the two edges. Every other pin keeps its parity
/// side and its per-side order, so an instance without a bus run — in
/// particular every purely scalar instance — positions its pins exactly
/// as the alternating distribution always has.
///
/// The instance `orientation` is then applied: each anchor rotates
/// around the box centre (and its side with it, see
/// [`orient_point`]). The default `R0` leaves every anchor exactly
/// where the distribution put it.
///
/// A four-terminal transistor (`mosfet` holds "is PMOS") skips the
/// alternation; see [`mosfet_slots`].
fn layout_pins(
    terminals: &[String],
    rect: Rect,
    orientation: Orientation,
    mosfet: Option<bool>,
) -> Vec<ScenePin> {
    let slots = match mosfet {
        Some(pmos) if terminals.len() == 4 => mosfet_slots(pmos),
        _ => alternating_slots(terminals),
    };
    terminals
        .iter()
        .zip(slots)
        .enumerate()
        .map(|(index, (terminal, (side, fraction)))| {
            let x = if side == PinSide::Left {
                rect.x
            } else {
                rect.right()
            };
            let position = Point::new(x, rect.y + rect.height * fraction);
            let center = rect.center();
            ScenePin {
                terminal: terminal.clone(),
                index,
                side: oriented_side(side, orientation),
                position: orient_point(center, position, orientation),
                annotation: None,
                annotation_rect: None,
            }
        })
        .collect()
}

/// Pins of a `d g s b` transistor, matching [`mosfet_shapes`]: gate on the
/// left, then drain, bulk and source down the right (source on top for PMOS).
fn mosfet_slots(pmos: bool) -> Vec<(PinSide, f32)> {
    let (drain, source) = if pmos { (0.75, 0.25) } else { (0.25, 0.75) };
    vec![
        (PinSide::Right, drain),
        (PinSide::Left, 0.5),
        (PinSide::Right, source),
        (PinSide::Right, 0.5),
    ]
}

/// Side and height fraction of every other pin.
fn alternating_slots(terminals: &[String]) -> Vec<(PinSide, f32)> {
    let mut sides: Vec<PinSide> = terminals
        .iter()
        .enumerate()
        .map(|(index, _)| {
            if index % 2 == 0 {
                PinSide::Left
            } else {
                PinSide::Right
            }
        })
        .collect();
    for run in qualifying_bus_runs(terminals) {
        let side = sides[run.indices[0]];
        for index in &run.indices {
            sides[*index] = side;
        }
    }
    let left_count = sides.iter().filter(|side| **side == PinSide::Left).count();
    let right_count = sides.len() - left_count;

    let mut left_seen = 0;
    let mut right_seen = 0;
    sides
        .into_iter()
        .map(|side| {
            // `sides` holds only Left/Right here; Top/Bottom appear only
            // once the orientation is applied.
            let (slot, count) = if side == PinSide::Left {
                left_seen += 1;
                (left_seen, left_count)
            } else {
                right_seen += 1;
                (right_seen, right_count)
            };
            (side, slot as f32 / (count + 1) as f32)
        })
        .collect()
}

/// One maximal run of consecutive terminals sharing a bus base, with the
/// span of bit indices it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BusRun {
    /// Bus base name shared by every terminal in the run.
    base: String,
    /// Lowest bit index covered.
    low: u16,
    /// Highest bit index covered.
    high: u16,
    /// Terminal positions in the run, in order.
    indices: Vec<usize>,
}

impl BusRun {
    /// Span width, `high - low + 1`.
    fn width(&self) -> usize {
        usize::from(self.high - self.low) + 1
    }
}

/// The `(base, low, high)` span of one bus-like terminal, or `None` for a
/// scalar (including a bracketed scalar such as `foo[bar]`, which
/// [`NetRef::parse`] keeps scalar) and for an empty wire-only terminal.
fn bus_terminal_span(terminal: &str) -> Option<(String, u16, u16)> {
    match NetRef::parse(terminal).ok()? {
        NetRef::Scalar(_) => None,
        NetRef::Bit { base, index } => Some((base, index, index)),
        NetRef::Bus { base, high, low } => Some((base, low, high)),
    }
}

/// Maximal `[base, low, high]` runs of consecutive bus-like terminals,
/// keeping only runs that span a width of at least two.
///
/// A run is broken by any scalar or empty terminal and by a change of
/// base; a single bus-range terminal (`data[3:0]`, in either written
/// direction) is a run of one pin with width four. Bit indices are
/// pooled across the run, so ascending, descending, and mixed
/// bit-selects (and a bus range beside bit-selects of the same base)
/// normalize to the same `[low, high]` span.
fn qualifying_bus_runs(terminals: &[String]) -> Vec<BusRun> {
    let mut runs: Vec<BusRun> = Vec::new();
    for (index, terminal) in terminals.iter().enumerate() {
        let Some((base, low, high)) = bus_terminal_span(terminal) else {
            continue;
        };
        let extends = index > 0
            && runs.last().is_some_and(|run| {
                run.base == base && run.indices.last().copied() == Some(index - 1)
            });
        if extends {
            let run = runs.last_mut().expect("run present");
            run.low = run.low.min(low);
            run.high = run.high.max(high);
            run.indices.push(index);
        } else {
            runs.push(BusRun {
                base,
                low,
                high,
                indices: vec![index],
            });
        }
    }
    runs.into_iter().filter(|run| run.width() >= 2).collect()
}

/// Bus glyphs of one laid-out instance, in pin order.
///
/// [`layout_pins`] has already bundled every qualifying run onto one box
/// edge and then applied the instance orientation to the anchors, so
/// all of a run's anchors share the (possibly rotated) side and the
/// coordinate along that side's axis that the bar is placed at: a
/// vertical bar for Left/Right runs, a horizontal bar for the
/// Top/Bottom runs a quarter turn produces.
fn bus_glyphs_for_instance(instance: &SceneInstance) -> Vec<SceneBusGlyph> {
    // The built-in transistor spreads adjacent terminals over its sides.
    if instance.symbol == SymbolKind::Mosfet && instance.stored_shapes.is_none() {
        return Vec::new();
    }
    let terminals: Vec<String> = instance
        .pins
        .iter()
        .map(|pin| pin.terminal.clone())
        .collect();
    qualifying_bus_runs(&terminals)
        .into_iter()
        .map(|run| {
            let pins: Vec<&ScenePin> = run
                .indices
                .iter()
                .map(|index| &instance.pins[*index])
                .collect();
            let side = pins[0].side;
            let min_x = pins
                .iter()
                .map(|pin| pin.position.x)
                .fold(f32::INFINITY, f32::min);
            let max_x = pins
                .iter()
                .map(|pin| pin.position.x)
                .fold(f32::NEG_INFINITY, f32::max);
            let min_y = pins
                .iter()
                .map(|pin| pin.position.y)
                .fold(f32::INFINITY, f32::min);
            let max_y = pins
                .iter()
                .map(|pin| pin.position.y)
                .fold(f32::NEG_INFINITY, f32::max);
            let rect = match side {
                PinSide::Left => {
                    let y = min_y - PIN_RADIUS;
                    Rect::new(
                        pins[0].position.x - BUS_GLYPH_THICKNESS,
                        y,
                        BUS_GLYPH_THICKNESS,
                        max_y + PIN_RADIUS - y,
                    )
                }
                PinSide::Right => {
                    let y = min_y - PIN_RADIUS;
                    Rect::new(
                        pins[0].position.x,
                        y,
                        BUS_GLYPH_THICKNESS,
                        max_y + PIN_RADIUS - y,
                    )
                }
                PinSide::Top => {
                    let x = min_x - PIN_RADIUS;
                    Rect::new(
                        x,
                        pins[0].position.y - BUS_GLYPH_THICKNESS,
                        max_x + PIN_RADIUS - x,
                        BUS_GLYPH_THICKNESS,
                    )
                }
                PinSide::Bottom => {
                    let x = min_x - PIN_RADIUS;
                    Rect::new(
                        x,
                        pins[0].position.y,
                        max_x + PIN_RADIUS - x,
                        BUS_GLYPH_THICKNESS,
                    )
                }
            };
            SceneBusGlyph {
                instance: instance.name.clone(),
                label: format!("{}[{}:{}]", run.base, run.high, run.low),
                base: run.base,
                high: run.high,
                low: run.low,
                side,
                rect,
                pin_indices: run.indices,
                anchors: pins.iter().map(|pin| pin.position).collect(),
                terminals: pins.iter().map(|pin| pin.terminal.clone()).collect(),
            }
        })
        .collect()
}

/// Routes every net shared by two or more pins; single-pin nets stay unrouted.
///
/// The bus-lane route is emitted unchanged when none of its segments
/// crosses an inflated instance box other than the net's own pin instances.
/// When it does cross one, the net is rerouted as a chain of pin-to-pin
/// A* routes between consecutive pins (in instance/pin order); if any link
/// cannot be routed, the original bus-lane segments are kept and the
/// failures are returned as warnings. Returns the segments in net-name
/// order plus any routing warnings, also in net-name order.
///
/// Definite pairs (see the module docs): a two-pin net's segments —
/// bus lane, A* chain, or bus-lane fallback alike — all belong to its
/// one pair. A multi-pin net's A* chain segments belong to their
/// consecutive link pair; its bus-lane segments (emitted only when
/// unobstructed, or as the fallback when a chain link fails) belong
/// to no pair. Segments whose definite pair is in `suppressed` (a
/// resolved stored graphical wire joins the same pins) are dropped:
/// the stored wire wins, and the lane it replaces is never rendered,
/// materializable, or counted in the bounds.
fn route_nets(
    instances: &[SceneInstance],
    suppressed: &BTreeSet<(PinRef, PinRef)>,
) -> (Vec<WireSegment>, Vec<String>) {
    let pin_ref = |instance_index: usize, pin: &ScenePin| PinRef {
        instance: instances[instance_index].name.clone(),
        pin: pin.index,
    };
    // Appends `segments` unless a segment's definite pair is
    // suppressed by a stored graphical wire (scene precedence).
    let extend_unsuppressed = |wires: &mut Vec<WireSegment>, segments: Vec<WireSegment>| {
        for segment in segments {
            let suppressed_segment = segment
                .routed_endpoints
                .as_ref()
                .is_some_and(|pair| suppressed.contains(pair));
            if !suppressed_segment {
                wires.push(segment);
            }
        }
    };
    let mut pins_by_net: BTreeMap<&str, Vec<(usize, &ScenePin)>> = BTreeMap::new();
    for (instance_index, instance) in instances.iter().enumerate() {
        for pin in &instance.pins {
            // An empty terminal is connected only through graphical
            // wires; grouping empties would invent a shared "" net.
            if !pin.terminal.is_empty() {
                pins_by_net
                    .entry(&pin.terminal)
                    .or_default()
                    .push((instance_index, pin));
            }
        }
    }

    let shared: Vec<(&str, Vec<(usize, &ScenePin)>)> = pins_by_net
        .into_iter()
        .filter(|(_, pins)| pins.len() >= 2)
        .collect();

    let mut wires: Vec<WireSegment> = Vec::new();
    let mut warnings = Vec::new();
    let mut used_trunks: Vec<(f32, f32, f32)> = Vec::new();
    for (lane, (net, pins)) in shared.iter().enumerate() {
        let borrowed: Vec<&ScenePin> = pins.iter().map(|(_, pin)| *pin).collect();
        let min_y = pins
            .iter()
            .map(|(_, pin)| pin.position.y)
            .fold(f32::INFINITY, f32::min);
        let max_y = pins
            .iter()
            .map(|(_, pin)| pin.position.y)
            .fold(f32::NEG_INFINITY, f32::max);
        let trunk_x = allocate_lane_x(instances, &borrowed, lane, min_y, max_y, &used_trunks);

        // Exactly two pins make every bus-lane segment below definite
        // for that one pair; with more pins the shared stubs/trunk
        // belong to no pair (see the module docs).
        let net_pair = (pins.len() == 2).then(|| {
            canonical_pin_pair(
                &pin_ref(pins[0].0, pins[0].1),
                &pin_ref(pins[1].0, pins[1].1),
            )
        });

        let mut net_segments = Vec::new();
        for (_, pin) in pins {
            if pin.position.x != trunk_x {
                net_segments.push(WireSegment {
                    net: (*net).to_string(),
                    from: pin.position,
                    to: Point::new(trunk_x, pin.position.y),
                    graphical_index: None,
                    source_index: None,
                    segment_index: 0,
                    routed_endpoints: net_pair.clone(),
                });
            }
        }
        if min_y != max_y {
            net_segments.push(WireSegment {
                net: (*net).to_string(),
                from: Point::new(trunk_x, min_y),
                to: Point::new(trunk_x, max_y),
                graphical_index: None,
                source_index: None,
                segment_index: 0,
                routed_endpoints: net_pair.clone(),
            });
        }

        // The net's own pin instances are its endpoints: their inflated
        // boxes (which contain the anchors and the nearby lane) are not
        // obstacles for this net.
        let endpoint_instances: BTreeSet<usize> = pins.iter().map(|(index, _)| *index).collect();
        let mut obstacles = inflated_obstacles(instances, &endpoint_instances);
        // Touching another net's pin reads as a connection to it, on the
        // net's own instances too.
        let foreign = foreign_pins(instances, net);
        obstacles.extend_from_slice(&foreign);
        // Running along another net's wire reads as a short, so it is as
        // much an obstruction as crossing a box.
        let occupied: Vec<(Point, Point)> = wires.iter().map(|w| (w.from, w.to)).collect();
        let obstructed = net_segments.iter().any(|segment| {
            polyline_crosses_obstacles(&[segment.from, segment.to], &obstacles)
                || segment_overlaps_occupied(segment.from, segment.to, &occupied)
        });
        if !obstructed {
            if min_y != max_y {
                used_trunks.push((trunk_x, min_y, max_y));
            }
            extend_unsuppressed(&mut wires, net_segments);
            continue;
        }

        // Reroute as a pin-to-pin chain; keep the bus-lane route (and its
        // warnings) when any link falls back.
        let mut chain = Vec::new();
        let mut chain_warnings = Vec::new();
        for pair in pins.windows(2) {
            let (from_index, from_pin) = pair[0];
            let (to_index, to_pin) = pair[1];
            let pair_endpoints: BTreeSet<usize> = [from_index, to_index].into_iter().collect();
            let context = format!(
                "net '{net}' pin '{}' {} to '{}' {}",
                instances[from_index].name, from_pin.index, instances[to_index].name, to_pin.index
            );
            let mut obstacles = inflated_obstacles(instances, &pair_endpoints);
            obstacles.extend_from_slice(&foreign);
            let (points, warning) = route_between_with_congestion(
                &obstacles,
                from_pin.position,
                to_pin.position,
                orthogonal_wire_points(from_pin.position, to_pin.position),
                &occupied,
                &context,
            );
            if let Some(warning) = warning {
                chain_warnings.push(warning);
            }
            // Each chain link is a pin-to-pin route, so its segments
            // are definite for that link's pair — suppressible by a
            // stored wire between the same pins, and their bends
            // materializable to that pair.
            let link_pair =
                canonical_pin_pair(&pin_ref(from_index, from_pin), &pin_ref(to_index, to_pin));
            for window in points.windows(2) {
                chain.push(WireSegment {
                    net: (*net).to_string(),
                    from: window[0],
                    to: window[1],
                    graphical_index: None,
                    source_index: None,
                    segment_index: 0,
                    routed_endpoints: Some(link_pair.clone()),
                });
            }
        }
        if chain_warnings.is_empty() {
            if chain
                .iter()
                .any(|segment| segment_overlaps_occupied(segment.from, segment.to, &occupied))
            {
                warnings.push(format!(
                    "net '{net}' runs along another net's wire; they are not connected"
                ));
            }
            extend_unsuppressed(&mut wires, chain);
        } else {
            warnings.extend(chain_warnings);
            if min_y != max_y {
                used_trunks.push((trunk_x, min_y, max_y));
            }
            extend_unsuppressed(&mut wires, net_segments);
        }
    }
    (wires, warnings)
}

/// One instance box inflated by [`ROUTE_CLEARANCE`] on every side.
fn inflated_rect(rect: Rect) -> Rect {
    Rect::new(
        rect.x - ROUTE_CLEARANCE,
        rect.y - ROUTE_CLEARANCE,
        rect.width + 2.0 * ROUTE_CLEARANCE,
        rect.height + 2.0 * ROUTE_CLEARANCE,
    )
}

/// Inflated boxes of every instance outside `excluded` (indices into
/// `instances`), in instance order.
fn inflated_obstacles(instances: &[SceneInstance], excluded: &BTreeSet<usize>) -> Vec<Rect> {
    instances
        .iter()
        .enumerate()
        .filter(|(index, _)| !excluded.contains(index))
        .map(|(_, instance)| inflated_rect(instance.rect))
        .collect()
}

/// A small blocked square on every pin that is not on `net`.
fn foreign_pins(instances: &[SceneInstance], net: &str) -> Vec<Rect> {
    instances
        .iter()
        .flat_map(|instance| &instance.pins)
        .filter(|pin| pin.terminal != net)
        .map(|pin| pin_square(instances, pin.position))
        .collect()
}

/// The blocked square on the pin at `at`. It stays clear of the nearest other
/// pin, so dense bus pins do not block one another's endpoints.
fn pin_square(instances: &[SceneInstance], at: Point) -> Rect {
    let radius = instances
        .iter()
        .flat_map(|instance| &instance.pins)
        .map(|pin| (pin.position.x - at.x).hypot(pin.position.y - at.y))
        .filter(|&distance| distance > 0.0)
        .fold(2.0 * PIN_RADIUS, f32::min)
        / 2.0;
    Rect::new(at.x - radius, at.y - radius, 2.0 * radius, 2.0 * radius)
}

/// Whether `point` lies strictly inside `rect` (its boundary does not count).
fn point_strictly_inside(point: Point, rect: Rect) -> bool {
    point.x > rect.x && point.x < rect.right() && point.y > rect.y && point.y < rect.bottom()
}

/// Whether the open segment from `a` to `b` meets the interior of `rect`.
///
/// Slab test: the parameter values putting the segment strictly inside the
/// rect on each axis form one open interval per axis; the segment crosses
/// the interior exactly when the intersected interval meets `[0, 1]`. A
/// segment along or merely touching the boundary therefore does not cross,
/// while an endpoint strictly inside always counts.
fn segment_crosses_rect_interior(a: Point, b: Point, rect: Rect) -> bool {
    if point_strictly_inside(a, rect) || point_strictly_inside(b, rect) {
        return true;
    }
    let mut low = f32::NEG_INFINITY;
    let mut high = f32::INFINITY;
    for (start, delta, edge_low, edge_high) in [
        (a.x, b.x - a.x, rect.x, rect.right()),
        (a.y, b.y - a.y, rect.y, rect.bottom()),
    ] {
        if delta == 0.0 {
            if start <= edge_low || start >= edge_high {
                return false;
            }
        } else {
            let t1 = (edge_low - start) / delta;
            let t2 = (edge_high - start) / delta;
            low = low.max(t1.min(t2));
            high = high.min(t1.max(t2));
        }
    }
    low < high && low < 1.0 && high > 0.0
}

/// Whether any point of the polyline lies strictly inside, or any segment
/// crosses the interior of, an obstacle rectangle.
fn polyline_crosses_obstacles(points: &[Point], obstacles: &[Rect]) -> bool {
    points.iter().any(|point| {
        obstacles
            .iter()
            .any(|rect| point_strictly_inside(*point, *rect))
    }) || points.windows(2).any(|pair| {
        obstacles
            .iter()
            .any(|rect| segment_crosses_rect_interior(pair[0], pair[1], *rect))
    })
}

/// Why the A* router could not produce a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RouteFailure {
    /// An endpoint lies strictly inside a non-endpoint obstacle.
    BlockedEndpoint,
    /// The open set emptied: the endpoint is enclosed by obstacles.
    NoPath,
    /// The expansion cap was exceeded.
    ExpansionCap,
}

impl RouteFailure {
    /// Short reason text for a fallback warning.
    fn phrase(self) -> String {
        match self {
            RouteFailure::BlockedEndpoint => "endpoint inside an inflated instance box".to_string(),
            RouteFailure::NoPath => "no path found".to_string(),
            RouteFailure::ExpansionCap => {
                format!("expansion cap {ROUTE_EXPANSION_CAP} exceeded")
            }
        }
    }
}

/// Routes between two pin anchors, keeping `fallback` when it is already
/// clear of every obstacle.
///
/// `excluded` holds the indices of the endpoint instances whose inflated
/// boxes are excepted (their anchors sit on their box edges), and `pins` the
/// pin squares to avoid on those instances. When the
/// fallback crosses an obstacle, A* searches for a detour; on
/// failure the fallback is returned unchanged together with a warning
/// naming `context`.
fn route_between(
    instances: &[SceneInstance],
    pins: &[Rect],
    from: Point,
    to: Point,
    excluded: &BTreeSet<usize>,
    fallback: Vec<Point>,
    context: &str,
) -> (Vec<Point>, Option<String>) {
    let mut obstacles = inflated_obstacles(instances, excluded);
    obstacles.extend_from_slice(pins);
    route_between_with_congestion(&obstacles, from, to, fallback, &[], context)
}

fn route_between_with_congestion(
    obstacles: &[Rect],
    from: Point,
    to: Point,
    fallback: Vec<Point>,
    occupied: &[(Point, Point)],
    context: &str,
) -> (Vec<Point>, Option<String>) {
    if from == to {
        return (fallback, None);
    }
    let shares_a_wire = fallback
        .windows(2)
        .any(|pair| segment_overlaps_occupied(pair[0], pair[1], occupied));
    if !shares_a_wire && !polyline_crosses_obstacles(&fallback, obstacles) {
        return (fallback, None);
    }
    match astar_route_with_congestion(from, to, obstacles, occupied, ROUTE_EXPANSION_CAP) {
        Ok(points) => (points, None),
        Err(failure) => (
            fallback,
            Some(format!(
                "{context} could not be routed around instances; \
                 falling back to the stub route ({})",
                failure.phrase()
            )),
        ),
    }
}

/// Grid-line coordinates for one axis of the routing lattice.
///
/// Lines are spaced [`ROUTE_GRID_STEP`] from the start anchor `from`,
/// covering the domain from `domain_min` to `domain_max` (the endpoints and
/// obstacle extents, widened by one step in [`astar_route`]); the target
/// anchor and one step either side of it are always present so the goal is
/// exact even when it is off-step from the start. Very wide domains keep
/// only the lines near the two anchors instead of every step.
fn axis_lines(from: f32, to: f32, domain_min: f32, domain_max: f32) -> Vec<f32> {
    let low = domain_min - ROUTE_GRID_STEP;
    let high = domain_max + ROUTE_GRID_STEP;
    let mut lines = vec![from, to, to - ROUTE_GRID_STEP, to + ROUTE_GRID_STEP];
    let span_steps = ((high - low) / ROUTE_GRID_STEP).ceil();
    if span_steps <= ROUTE_MAX_REGULAR_LINES as f32 {
        let k_min = ((low - from) / ROUTE_GRID_STEP).floor() as i64;
        let k_max = ((high - from) / ROUTE_GRID_STEP).ceil() as i64;
        for k in k_min..=k_max {
            let value = from + k as f32 * ROUTE_GRID_STEP;
            if (low..=high).contains(&value) {
                lines.push(value);
            }
        }
    } else {
        for k in -8i64..=8 {
            lines.push(from + k as f32 * ROUTE_GRID_STEP);
            lines.push(to + k as f32 * ROUTE_GRID_STEP);
        }
    }
    lines.sort_by(|a, b| a.total_cmp(b));
    lines.dedup_by(|a, b| a == b);
    lines
}

/// One entry of the A* open set. Ordering is by estimated total cost, then
/// heuristic, then lattice position and direction, so ties always resolve
/// the same way regardless of push order.
#[derive(Debug, Clone, Copy, PartialEq)]
struct OpenEntry {
    f_score: f32,
    h_score: f32,
    x: usize,
    y: usize,
    direction: u8,
    g_score: f32,
}

impl Eq for OpenEntry {}

impl PartialOrd for OpenEntry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OpenEntry {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.f_score
            .total_cmp(&other.f_score)
            .then_with(|| self.h_score.total_cmp(&other.h_score))
            .then_with(|| self.x.cmp(&other.x))
            .then_with(|| self.y.cmp(&other.y))
            .then_with(|| self.direction.cmp(&other.direction))
            .then_with(|| self.g_score.total_cmp(&other.g_score))
    }
}

/// Direction codes of an A* state: the side the state was entered from, or
/// none at the start. The bend penalty needs the incoming direction, so it
/// is part of the state key.
const DIR_NONE: u8 = 0;
const DIR_EAST: u8 = 1;
const DIR_NORTH: u8 = 2;
const DIR_WEST: u8 = 3;
const DIR_SOUTH: u8 = 4;

/// Deterministic Manhattan A* between two anchors over the lattice from
/// [`axis_lines`].
///
/// Neighbours are generated in the fixed order east, north, west, south;
/// a step is rejected when its endpoint lies strictly inside an obstacle
/// or its segment crosses an obstacle interior. Edge cost is the step
/// length plus [`ROUTE_TURN_PENALTY`] per bend, and the heuristic is the
/// Manhattan distance, so the first goal state popped is optimal and the
/// result is identical on every run. At most `expansion_cap` states are
/// expanded. The returned polyline is collinear-compressed with the exact
/// endpoint anchors first and last.
fn segment_overlaps_occupied(a: Point, b: Point, occupied: &[(Point, Point)]) -> bool {
    const TOL: f32 = 2.0;
    occupied.iter().any(|&(oa, ob)| {
        if (a.x - b.x).abs() < 0.5 && (oa.x - ob.x).abs() < 0.5 && (a.x - oa.x).abs() < TOL {
            let (ay0, ay1) = (a.y.min(b.y), a.y.max(b.y));
            let (oy0, oy1) = (oa.y.min(ob.y), oa.y.max(ob.y));
            ay0 < oy1 && ay1 > oy0
        } else if (a.y - b.y).abs() < 0.5 && (oa.y - ob.y).abs() < 0.5 && (a.y - oa.y).abs() < TOL {
            let (ax0, ax1) = (a.x.min(b.x), a.x.max(b.x));
            let (ox0, ox1) = (oa.x.min(ob.x), oa.x.max(ob.x));
            ax0 < ox1 && ax1 > ox0
        } else {
            false
        }
    })
}

#[cfg(test)]
fn astar_route(
    from: Point,
    to: Point,
    obstacles: &[Rect],
    expansion_cap: usize,
) -> Result<Vec<Point>, RouteFailure> {
    astar_route_with_congestion(from, to, obstacles, &[], expansion_cap)
}

fn astar_route_with_congestion(
    from: Point,
    to: Point,
    obstacles: &[Rect],
    occupied: &[(Point, Point)],
    expansion_cap: usize,
) -> Result<Vec<Point>, RouteFailure> {
    if obstacles
        .iter()
        .any(|rect| point_strictly_inside(from, *rect) || point_strictly_inside(to, *rect))
    {
        return Err(RouteFailure::BlockedEndpoint);
    }
    let mut min_x = from.x.min(to.x);
    let mut max_x = from.x.max(to.x);
    let mut min_y = from.y.min(to.y);
    let mut max_y = from.y.max(to.y);
    for rect in obstacles {
        min_x = min_x.min(rect.x);
        max_x = max_x.max(rect.right());
        min_y = min_y.min(rect.y);
        max_y = max_y.max(rect.bottom());
    }
    let xs = axis_lines(from.x, to.x, min_x, max_x);
    let ys = axis_lines(from.y, to.y, min_y, max_y);
    let axis_index = |lines: &[f32], value: f32| lines.iter().position(|line| *line == value);
    let (Some(start_x), Some(start_y), Some(goal_x), Some(goal_y)) = (
        axis_index(&xs, from.x),
        axis_index(&ys, from.y),
        axis_index(&xs, to.x),
        axis_index(&ys, to.y),
    ) else {
        return Err(RouteFailure::NoPath);
    };
    let heuristic = |x: usize, y: usize| -> f32 { (xs[x] - to.x).abs() + (ys[y] - to.y).abs() };
    let start = (start_x, start_y, DIR_NONE);
    let mut g_score: BTreeMap<(usize, usize, u8), f32> = BTreeMap::new();
    let mut parent: BTreeMap<(usize, usize, u8), (usize, usize, u8)> = BTreeMap::new();
    let mut open = BinaryHeap::new();
    g_score.insert(start, 0.0);
    let start_h = heuristic(start_x, start_y);
    open.push(Reverse(OpenEntry {
        f_score: start_h,
        h_score: start_h,
        x: start_x,
        y: start_y,
        direction: DIR_NONE,
        g_score: 0.0,
    }));
    // Fixed neighbour order: east, north, west, south.
    const NEIGHBOURS: [(isize, isize, u8); 4] = [
        (1, 0, DIR_EAST),
        (0, -1, DIR_NORTH),
        (-1, 0, DIR_WEST),
        (0, 1, DIR_SOUTH),
    ];
    let mut expansions = 0usize;
    while let Some(Reverse(entry)) = open.pop() {
        let state = (entry.x, entry.y, entry.direction);
        if g_score
            .get(&state)
            .is_some_and(|best| entry.g_score > *best)
        {
            continue;
        }
        if expansions >= expansion_cap {
            return Err(RouteFailure::ExpansionCap);
        }
        expansions += 1;
        if entry.x == goal_x && entry.y == goal_y {
            let mut states = vec![state];
            let mut current = state;
            while current != start {
                current = parent[&current];
                states.push(current);
            }
            states.reverse();
            let points: Vec<Point> = states
                .into_iter()
                .map(|(x, y, _)| Point::new(xs[x], ys[y]))
                .collect();
            let mut points = compress_collinear(points);
            if !points.is_empty() {
                points[0] = from;
                let last = points.len() - 1;
                points[last] = to;
            }
            return Ok(points);
        }
        let current_point = Point::new(xs[entry.x], ys[entry.y]);
        for (dx, dy, direction) in NEIGHBOURS {
            let next_x = entry.x as isize + dx;
            let next_y = entry.y as isize + dy;
            if next_x < 0 || next_y < 0 {
                continue;
            }
            let (next_x, next_y) = (next_x as usize, next_y as usize);
            if next_x >= xs.len() || next_y >= ys.len() {
                continue;
            }
            let next_point = Point::new(xs[next_x], ys[next_y]);
            if obstacles
                .iter()
                .any(|rect| point_strictly_inside(next_point, *rect))
            {
                continue;
            }
            if obstacles
                .iter()
                .any(|rect| segment_crosses_rect_interior(current_point, next_point, *rect))
            {
                continue;
            }
            let step =
                (next_point.x - current_point.x).abs() + (next_point.y - current_point.y).abs();
            let bend = if entry.direction != DIR_NONE && entry.direction != direction {
                ROUTE_TURN_PENALTY
            } else {
                0.0
            };
            let congestion = if !occupied.is_empty()
                && segment_overlaps_occupied(current_point, next_point, occupied)
            {
                // Dearer than any sensible detour; a crossing costs nothing.
                20.0 * ROUTE_GRID_STEP
            } else {
                0.0
            };
            let next_g = entry.g_score + step + bend + congestion;
            let next_state = (next_x, next_y, direction);
            if g_score.get(&next_state).is_some_and(|best| next_g >= *best) {
                continue;
            }
            g_score.insert(next_state, next_g);
            parent.insert(next_state, state);
            let h = heuristic(next_x, next_y);
            open.push(Reverse(OpenEntry {
                f_score: next_g + h,
                h_score: h,
                x: next_x,
                y: next_y,
                direction,
                g_score: next_g,
            }));
        }
    }
    Err(RouteFailure::NoPath)
}

/// Removes duplicate and collinear-intermediate points from a lattice path,
/// keeping the first and last points exact.
fn compress_collinear(points: Vec<Point>) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for point in points {
        if out.last() == Some(&point) {
            continue;
        }
        if out.len() >= 2 {
            let previous = out[out.len() - 2];
            let last = out[out.len() - 1];
            let collinear = (previous.x == last.x && last.x == point.x)
                || (previous.y == last.y && last.y == point.y);
            if collinear {
                *out.last_mut().expect("two points present") = point;
                continue;
            }
        }
        out.push(point);
    }
    out
}

fn free_vertical_channels(instances: &[SceneInstance]) -> Vec<(f32, f32)> {
    let mut blocked: Vec<(f32, f32)> = instances
        .iter()
        .map(|inst| {
            (
                inst.rect.x - LANE_CLEARANCE,
                inst.rect.right() + LANE_CLEARANCE,
            )
        })
        .collect();
    if blocked.is_empty() {
        return vec![(f32::NEG_INFINITY, f32::INFINITY)];
    }
    blocked.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut merged: Vec<(f32, f32)> = Vec::new();
    for (lo, hi) in blocked {
        if let Some(last) = merged.last_mut()
            && lo <= last.1
        {
            last.1 = last.1.max(hi);
        } else {
            merged.push((lo, hi));
        }
    }
    let mut free = vec![(f32::NEG_INFINITY, merged[0].0)];
    for pair in merged.windows(2) {
        free.push((pair[0].1, pair[1].0));
    }
    free.push((merged[merged.len() - 1].1, f32::INFINITY));
    free
}

/// Picks an unoccupied vertical trunk coordinate inside a free inter-column
/// channel, keeping parallel trunks separated by [`LANE_SPACING`].
fn allocate_lane_x(
    instances: &[SceneInstance],
    pins: &[&ScenePin],
    lane: usize,
    min_y: f32,
    max_y: f32,
    used_trunks: &[(f32, f32, f32)],
) -> f32 {
    let min_x = pins
        .iter()
        .map(|pin| pin.position.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = pins
        .iter()
        .map(|pin| pin.position.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let midpoint = (min_x + max_x) / 2.0;
    let channels = free_vertical_channels(instances);
    let (ch_low, ch_high, base_x) = snap_channel_and_point(&channels, midpoint);

    let collides = |x: f32| {
        used_trunks.iter().any(|&(ux, uy0, uy1)| {
            (ux - x).abs() < LANE_SPACING - 1.0 && (min_y - 2.0) <= uy1 && (max_y + 2.0) >= uy0
        })
    };

    if !collides(base_x) {
        return base_x;
    }
    for step in 1..=24 {
        for sign in [1.0_f32, -1.0_f32] {
            let candidate = base_x + sign * step as f32 * LANE_SPACING;
            let in_bounds = (!ch_low.is_finite() || candidate >= ch_low)
                && (!ch_high.is_finite() || candidate <= ch_high);
            if in_bounds && !collides(candidate) {
                return candidate;
            }
        }
    }
    base_x + ((lane % 5) as f32 - 2.0) * LANE_SPACING
}

fn snap_channel_and_point(channels: &[(f32, f32)], x: f32) -> (f32, f32, f32) {
    if let Some(&(low, high)) = channels.iter().find(|(low, high)| x >= *low && x <= *high) {
        return (low, high, x);
    }
    let mut best = (f32::NEG_INFINITY, f32::INFINITY, x);
    let mut best_distance = f32::INFINITY;
    for &(low, high) in channels {
        for bound in [low, high] {
            if bound.is_finite() {
                let distance = (x - bound).abs();
                if distance < best_distance {
                    best_distance = distance;
                    best = (low, high, bound);
                }
            }
        }
    }
    best
}

#[cfg(test)]
#[allow(dead_code)]
fn lane_x(instances: &[SceneInstance], pins: &[&ScenePin], lane: usize) -> f32 {
    allocate_lane_x(instances, pins, lane, 0.0, 0.0, &[])
}

#[cfg(test)]
#[allow(dead_code)]
fn snap_to_channel(instances: &[SceneInstance], x: f32) -> f32 {
    let channels = free_vertical_channels(instances);
    snap_channel_and_point(&channels, x).2
}

/// Resolves graphical IR wires between pin anchors.
///
/// A wire whose endpoint names an unknown instance or an out-of-range pin
/// is skipped and reported as a warning; it never panics. Resolved wires
/// are sorted by canonical endpoint order so the scene does not depend on
/// insertion order. The display net name is a non-empty endpoint terminal
/// (first endpoint preferred), or the synthetic `wire_<index>` name for a
/// wire joining two empty terminals, in resolved order. Points come from
/// [`route_between`] for a wire without via points: the midpoint stub
/// route when it crosses no inflated obstacle, otherwise an
/// obstacle-avoiding A* detour, otherwise the stub route again with a
/// fallback warning. A wire with via points bypasses routing entirely:
/// its points are the anchors plus the verbatim via points
/// ([`via_wire_points`]) and no routing warning is produced for it.
fn resolve_graphical_wires(
    instances: &[SceneInstance],
    wires: &[Wire],
) -> (Vec<SceneWire>, Vec<String>) {
    let anchor = |pin_ref: &PinRef| -> Result<(usize, Point, String), String> {
        let (index, instance) = instances
            .iter()
            .enumerate()
            .find(|(_, instance)| instance.name == pin_ref.instance)
            .ok_or_else(|| format!("unknown instance '{}'", pin_ref.instance))?;
        let pin = instance.pins.get(pin_ref.pin).ok_or_else(|| {
            format!(
                "pin {} on '{}' does not exist",
                pin_ref.pin, pin_ref.instance
            )
        })?;
        Ok((index, pin.position, pin.terminal.clone()))
    };

    let mut resolved: Vec<SceneWire> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for (source_index, wire) in wires.iter().enumerate() {
        let from = anchor(&wire.from);
        let to = anchor(&wire.to);
        match (from, to) {
            (
                Ok((from_index, from_point, from_terminal)),
                Ok((to_index, to_point, to_terminal)),
            ) => {
                let net = if !from_terminal.is_empty() {
                    from_terminal.clone()
                } else if !to_terminal.is_empty() {
                    to_terminal.clone()
                } else {
                    // Filled in after sorting: the index in resolved order.
                    String::new()
                };
                let (points, via) = if wire.via.is_empty() {
                    let endpoints: BTreeSet<usize> = [from_index, to_index].into_iter().collect();
                    let context = format!(
                        "wire '{}' pin {} to '{}' pin {}",
                        wire.from.instance, wire.from.pin, wire.to.instance, wire.to.pin
                    );
                    // The endpoint boxes are no obstacle, but their other
                    // pins still are.
                    let own = [from_point, to_point];
                    let nets = [from_terminal.as_str(), to_terminal.as_str()];
                    let pins: Vec<Rect> = endpoints
                        .iter()
                        .flat_map(|&index| &instances[index].pins)
                        .filter(|pin| !own.contains(&pin.position))
                        .filter(|pin| !nets.contains(&pin.terminal.as_str()))
                        .map(|pin| pin_square(instances, pin.position))
                        .collect();
                    let (points, warning) = route_between(
                        instances,
                        &pins,
                        from_point,
                        to_point,
                        &endpoints,
                        orthogonal_wire_points(from_point, to_point),
                        &context,
                    );
                    if let Some(warning) = warning {
                        warnings.push(warning);
                    }
                    (points, Vec::new())
                } else {
                    // Via points are user-routed: verbatim, bypassing A*.
                    let points = via_wire_points(from_point, &wire.via, to_point);
                    let via = points[1..points.len() - 1].to_vec();
                    (points, via)
                };
                resolved.push(SceneWire {
                    from: wire.from.clone(),
                    to: wire.to.clone(),
                    points,
                    via,
                    source_index,
                    net,
                });
            }
            (from, to) => {
                let describe =
                    |pin_ref: &PinRef| format!("'{}' pin {}", pin_ref.instance, pin_ref.pin);
                let mut problems = Vec::new();
                if let Err(reason) = &from {
                    problems.push(format!("{} ({reason})", describe(&wire.from)));
                }
                if let Err(reason) = &to {
                    problems.push(format!("{} ({reason})", describe(&wire.to)));
                }
                warnings.push(format!(
                    "wire {} to {} skipped: dangling endpoint {}",
                    describe(&wire.from),
                    describe(&wire.to),
                    problems.join("; ")
                ));
            }
        }
    }
    resolved.sort_by(|a, b| {
        let key = |wire: &SceneWire| {
            let (first, second) = if wire.from <= wire.to {
                (&wire.from, &wire.to)
            } else {
                (&wire.to, &wire.from)
            };
            (first.clone(), second.clone())
        };
        key(a).cmp(&key(b))
    });
    for (index, wire) in resolved.iter_mut().enumerate() {
        if wire.net.is_empty() {
            wire.net = format!("wire_{index}");
        }
    }
    (resolved, warnings)
}

fn scene_bounds(
    instances: &[SceneInstance],
    wires: &[WireSegment],
    labels: &[SceneLabel],
    bus_glyphs: &[SceneBusGlyph],
) -> Rect {
    let mut bounds: Option<Rect> = None;
    for instance in instances {
        bounds = Some(match bounds {
            Some(current) => current.union(&instance.rect),
            None => instance.rect,
        });
        // Rotated pin anchors can lie outside the axis-aligned box
        // (see the module docs); unrotated anchors lie on its edges,
        // so this never widens an `R0` scene's bounds.
        for pin in &instance.pins {
            let rect = Rect::new(pin.position.x, pin.position.y, 0.0, 0.0);
            bounds = Some(match bounds {
                Some(current) => current.union(&rect),
                None => rect,
            });
        }
    }
    for wire in wires {
        let rect = Rect::new(
            wire.from.x.min(wire.to.x),
            wire.from.y.min(wire.to.y),
            (wire.from.x - wire.to.x).abs(),
            (wire.from.y - wire.to.y).abs(),
        );
        bounds = Some(match bounds {
            Some(current) => current.union(&rect),
            None => rect,
        });
    }
    for label in labels {
        let rect = Rect::new(label.position.x, label.position.y, 0.0, 0.0);
        bounds = Some(match bounds {
            Some(current) => current.union(&rect),
            None => rect,
        });
    }
    for glyph in bus_glyphs {
        for rect in [glyph.rect, glyph.label_rect()] {
            bounds = Some(match bounds {
                Some(current) => current.union(&rect),
                None => rect,
            });
        }
    }
    bounds.unwrap_or(Rect::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_schematic::{DeviceKind, Instance, PinDirection, PinShape, SymbolPin};

    /// Two instances sharing `out` and `gnd`; `vdd` and `in` are single-pin.
    fn fixture() -> Schematic {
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
        Schematic::new("amp")
            .expect("schematic")
            .with_port("gnd")
            .expect("port")
            .with_instance(m1)
            .expect("add M1")
            .with_instance(r1)
            .expect("add R1")
    }

    /// Five resistors in a chain, enough for two layout rows.
    fn many_fixture() -> Schematic {
        let mut schematic = Schematic::new("chain").expect("schematic");
        for index in 0..5 {
            let instance = Instance::primitive(
                format!("R{}", index + 1),
                DeviceKind::Resistor,
                vec![format!("n{index}"), format!("n{}", index + 1)],
                "1k",
            )
            .expect("resistor instance");
            schematic = schematic.with_instance(instance).expect("add instance");
        }
        schematic
    }

    #[test]
    fn layout_is_deterministic_and_insertion_order_independent() {
        let first = Instance::primitive(
            "A1",
            DeviceKind::Resistor,
            vec!["n1".into(), "n2".into()],
            "1k",
        )
        .expect("A1");
        let second = Instance::primitive(
            "B1",
            DeviceKind::Resistor,
            vec!["n2".into(), "n3".into()],
            "2k",
        )
        .expect("B1");
        let one = Schematic::new("order")
            .expect("schematic")
            .with_instance(first.clone())
            .expect("add A1")
            .with_instance(second.clone())
            .expect("add B1");
        let other = Schematic::new("order")
            .expect("schematic")
            .with_instance(second)
            .expect("add B1")
            .with_instance(first)
            .expect("add A1");

        let scene = SchematicScene::layout(&one);
        assert_eq!(scene, SchematicScene::layout(&one));
        assert_eq!(scene, SchematicScene::layout(&other));
        let names: Vec<&str> = scene.instances().iter().map(SceneInstance::name).collect();
        assert_eq!(names, ["A1", "B1"]);
    }

    #[test]
    fn instance_rects_do_not_overlap_and_flow_left_to_right() {
        let scene = SchematicScene::layout(&many_fixture());
        let rects: Vec<Rect> = scene.instances().iter().map(SceneInstance::rect).collect();
        assert_eq!(rects.len(), 5);
        for (index, a) in rects.iter().enumerate() {
            for b in &rects[index + 1..] {
                assert!(!a.overlaps(b), "{a:?} overlaps {b:?}");
            }
        }
        assert_eq!(rects[0].x, MARGIN);
        assert_eq!(rects[0].y, MARGIN);
        for pair in rects.windows(2) {
            assert_eq!(
                pair[1].x,
                pair[0].x + INSTANCE_WIDTH + SIGNAL_COLUMN_GAP,
                "signal chain should advance by one column gutter"
            );
            assert_eq!(pair[1].y, MARGIN);
        }
    }

    #[test]
    fn hit_test_finds_inside_and_rejects_outside() {
        let scene = SchematicScene::layout(&fixture());
        let first = &scene.instances()[0];
        let center = first.rect().center();
        assert_eq!(scene.hit_test(center.x, center.y), Some(first.name()));
        assert_eq!(scene.hit_test(-1.0, -1.0), None);
        let last = scene.instances().last().expect("instance");
        assert_eq!(
            scene.hit_test(last.rect().right() + 1.0, last.rect().center().y),
            None
        );
    }

    #[test]
    fn shared_nets_route_and_single_pin_nets_do_not() {
        let scene = SchematicScene::layout(&fixture());
        // `out` joins M1 and R1; `gnd` joins two pins and is also a port.
        assert!(scene.wires().iter().any(|wire| wire.net() == "out"));
        assert!(scene.wires().iter().any(|wire| wire.net() == "gnd"));
        // `vdd` and `in` each have exactly one pin.
        assert!(!scene.wires().iter().any(|wire| wire.net() == "vdd"));
        assert!(!scene.wires().iter().any(|wire| wire.net() == "in"));
    }

    #[test]
    fn wires_are_orthogonal_and_inside_bounds() {
        let scene = SchematicScene::layout(&fixture());
        let bounds = scene.bounds();
        for wire in scene.wires() {
            assert!(
                wire.horizontal() || wire.vertical(),
                "wire {wire:?} is not orthogonal"
            );
            assert!(wire.length() > 0.0);
            for point in [wire.from(), wire.to()] {
                assert!(
                    point.x >= bounds.x
                        && point.x <= bounds.right()
                        && point.y >= bounds.y
                        && point.y <= bounds.bottom(),
                    "wire point {point:?} escapes {bounds:?}"
                );
            }
        }
    }

    #[test]
    fn pin_positions_lie_on_box_edges() {
        let scene = SchematicScene::layout(&fixture());
        let m1 = scene.instance("M1").expect("M1");
        let rect = m1.rect();
        for pin in m1.pins() {
            assert!(pin.position().x == rect.x || pin.position().x == rect.right());
            assert!(pin.position().y >= rect.y && pin.position().y <= rect.bottom());
        }
        assert_eq!(
            scene.pin_position("M1", "out"),
            m1.pin("out").map(ScenePin::position)
        );
        assert_eq!(scene.pin_position("M1", "missing"), None);
        assert_eq!(scene.pin_position("missing", "out"), None);
    }

    #[test]
    fn transistor_pins_sit_where_the_glyph_draws_them() {
        for (model, drain_below_source) in [("nmos", false), ("pmos", true)] {
            let mosfet = Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                vec!["d".into(), "g".into(), "s".into(), "b".into()],
                model,
            )
            .expect("mosfet");
            let schematic = Schematic::new("m")
                .expect("schematic")
                .with_instance(mosfet)
                .expect("add");
            let scene = SchematicScene::layout(&schematic);
            let at = |net| scene.pin_position("M1", net).expect("pin");
            let rect = scene.instance("M1").expect("M1").rect();
            assert_eq!(at("g").x, rect.x, "gate on the left");
            for net in ["d", "s", "b"] {
                assert_eq!(at(net).x, rect.right(), "{net} on the right");
            }
            assert_eq!(at("d").y > at("s").y, drain_below_source, "{model}");
            assert_eq!(at("b").y, at("g").y);
        }
    }

    #[test]
    fn no_wire_touches_a_pin_of_another_net() {
        let inverter = [
            ("VDD", DeviceKind::VoltageSource, "vdd 0", "1.8"),
            ("VIN", DeviceKind::VoltageSource, "in 0", "0.9"),
            ("MP", DeviceKind::Mosfet, "out in vdd vdd", "pmos"),
            ("MN", DeviceKind::Mosfet, "out in 0 0", "nmos"),
            ("CL", DeviceKind::Capacitor, "out 0", "10f"),
        ];
        let cross_coupled = [
            ("M0", DeviceKind::Mosfet, "c a vdd vdd", "pmos"),
            ("M1", DeviceKind::Mosfet, "a c vdd vdd", "pmos"),
        ];
        for parts in [&inverter[..], &cross_coupled[..]] {
            let mut schematic = Schematic::new("auto").expect("schematic");
            for (name, kind, nets, value) in parts {
                let nets = nets.split(' ').map(String::from).collect();
                let instance = Instance::primitive(*name, *kind, nets, *value).expect("part");
                schematic = schematic.with_instance(instance).expect("add");
            }
            let scene = SchematicScene::layout(&schematic);
            for pin in scene.instances().iter().flat_map(|i| &i.pins) {
                let Point { x, y } = pin.position;
                for wire in scene.wires().iter().filter(|w| w.net != pin.terminal) {
                    let (a, b) = (wire.from, wire.to);
                    let touches = x >= a.x.min(b.x) - 1.0
                        && x <= a.x.max(b.x) + 1.0
                        && y >= a.y.min(b.y) - 1.0
                        && y <= a.y.max(b.y) + 1.0;
                    assert!(
                        !touches,
                        "net '{}' touches a '{}' pin at {x},{y}: {a:?}-{b:?}; {:?}",
                        wire.net,
                        pin.terminal,
                        scene.warnings()
                    );
                }
            }
        }
    }

    #[test]
    fn dense_bus_pins_do_not_block_one_another() {
        let terminals: Vec<String> = (0..32).map(|bit| format!("data[{bit}]")).collect();
        let part = |name: &str| Instance::subcircuit(name, "BUS", terminals.clone()).expect(name);
        let schematic = Schematic::new("bus")
            .expect("schematic")
            .with_instance(part("X1"))
            .expect("X1")
            .with_instance(part("X2"))
            .expect("X2")
            .with_instance(resistor("R1", &["a", "b"]))
            .expect("R1")
            .with_position("X1", (0, 0))
            .expect("X1")
            .with_position("R1", (300, 0))
            .expect("R1")
            .with_position("X2", (600, 0))
            .expect("X2");
        let scene = SchematicScene::layout(&schematic);
        assert!(
            !scene
                .warnings()
                .iter()
                .any(|warning| warning.contains("endpoint inside")),
            "{:?}",
            scene.warnings()
        );
    }

    #[test]
    fn graphical_wire_routes_around_its_instances_other_pins() {
        // Both ends are left pins, so the straight path runs over R1's right pin.
        let schematic = Schematic::new("wired")
            .expect("schematic")
            .with_instance(resistor("R1", &["", "out"]))
            .expect("R1")
            .with_instance(resistor("R2", &["", "far"]))
            .expect("R2")
            .with_position("R1", (0, 0))
            .expect("R1")
            .with_position("R2", (400, 0))
            .expect("R2")
            .with_wire(Wire {
                from: pin_ref("R1", 0),
                to: pin_ref("R2", 0),
                via: Vec::new(),
            })
            .expect("wire");
        let scene = SchematicScene::layout(&schematic);
        let pin = scene.pin_position("R1", "out").expect("pin");
        let routed: Vec<(Point, Point)> = scene
            .wires()
            .iter()
            .filter(|wire| wire.graphical_index.is_some())
            .map(|wire| (wire.from, wire.to))
            .collect();
        assert!(!routed.is_empty());
        for (from, to) in routed {
            assert!(
                !segment_crosses_rect_interior(from, to, pin_square(scene.instances(), pin)),
                "{from:?}-{to:?} runs over {pin:?}; {:?}",
                scene.warnings()
            );
        }
    }

    #[test]
    fn wires_of_different_nets_never_share_a_segment() {
        let parts = [
            ("VDD", DeviceKind::VoltageSource, "vdd 0", "1.8", (0, 0)),
            ("VIN", DeviceKind::VoltageSource, "in 0", "0.9", (0, 200)),
            ("MP", DeviceKind::Mosfet, "out in vdd vdd", "pmos", (350, 0)),
            ("MN", DeviceKind::Mosfet, "out in 0 0", "nmos", (350, 200)),
            ("CL", DeviceKind::Capacitor, "out 0", "10f", (650, 200)),
        ];
        let mut schematic = Schematic::new("inverter").expect("schematic");
        for (name, kind, nets, value, at) in parts {
            let nets = nets.split(' ').map(String::from).collect();
            let instance = Instance::primitive(name, kind, nets, value).expect(name);
            schematic = schematic
                .with_instance(instance)
                .expect("add")
                .with_position(name, at)
                .expect("position");
        }
        let scene = SchematicScene::layout(&schematic);
        let wires = scene.wires();
        for (index, a) in wires.iter().enumerate() {
            for b in &wires[index + 1..] {
                assert!(
                    a.net == b.net || !segment_overlaps_occupied(a.from, a.to, &[(b.from, b.to)]),
                    "nets '{}' and '{}' share {:?}-{:?}",
                    a.net,
                    b.net,
                    a.from,
                    a.to
                );
            }
        }
    }

    /// One resistor placed at the IR origin: its box is the first
    /// default grid slot, centre `(MARGIN + 80, MARGIN + 36)`.
    fn oriented_resistor(orientation: Orientation) -> Schematic {
        let schematic = Schematic::new("oriented")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", "out"]))
            .expect("add R1")
            .with_position("R1", (0, 0))
            .expect("position R1");
        if orientation == Orientation::R0 {
            schematic
        } else {
            schematic
                .with_orientation("R1", orientation)
                .expect("orientation R1")
        }
    }

    #[test]
    fn orientation_rotates_pin_anchors_around_the_centre() {
        let center = Point::new(MARGIN + 80.0, MARGIN + 36.0);

        // R0 (and no record at all): pins on the left/right edges.
        let plain = SchematicScene::layout(&oriented_resistor(Orientation::R0));
        let r1 = plain.instance("R1").expect("R1");
        assert_eq!(r1.orientation(), Orientation::R0);
        assert_eq!(r1.rect().center(), center);
        assert_eq!(
            plain.pin_anchor("R1", 0),
            Some(Point::new(MARGIN, center.y))
        );
        assert_eq!(
            plain.pin_anchor("R1", 1),
            Some(Point::new(MARGIN + INSTANCE_WIDTH, center.y))
        );
        assert_eq!(r1.pins()[0].side(), PinSide::Left);
        assert_eq!(r1.pins()[1].side(), PinSide::Right);

        // R90 (counter-clockwise on the canvas): the left pin's
        // (-80, 0) offset becomes (0, +80) — the bottom ray — and the
        // right pin's (+80, 0) becomes (0, -80), the top ray. The box
        // itself is unchanged and axis-aligned, so the anchors lie
        // off its outline at their original centre distance.
        let rotated = SchematicScene::layout(&oriented_resistor(Orientation::R90));
        let r1 = rotated.instance("R1").expect("R1");
        assert_eq!(r1.orientation(), Orientation::R90);
        assert_eq!(
            r1.rect(),
            Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT)
        );
        assert_eq!(
            rotated.pin_anchor("R1", 0),
            Some(Point::new(center.x, center.y + 80.0))
        );
        assert_eq!(
            rotated.pin_anchor("R1", 1),
            Some(Point::new(center.x, center.y - 80.0))
        );
        assert_eq!(r1.pins()[0].side(), PinSide::Bottom);
        assert_eq!(r1.pins()[1].side(), PinSide::Top);
        // Bounds cover the rotated anchors outside the box.
        let bounds = rotated.bounds();
        assert!(bounds.bottom() >= center.y + 80.0, "{bounds:?}");
        assert!(bounds.y <= center.y - 80.0, "{bounds:?}");
        // The orient_point helper agrees, and a quarter turn maps
        // east to north on the canvas.
        assert_eq!(
            orient_point(
                center,
                Point::new(center.x + 10.0, center.y),
                Orientation::R90
            ),
            Point::new(center.x, center.y - 10.0)
        );

        // MX mirrors left/right: the two pins swap edges, offsets
        // along y (here zero) preserved.
        let mirrored = SchematicScene::layout(&oriented_resistor(Orientation::MX));
        let r1 = mirrored.instance("R1").expect("R1");
        assert_eq!(r1.orientation(), Orientation::MX);
        assert_eq!(
            r1.rect(),
            Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT)
        );
        assert_eq!(
            mirrored.pin_anchor("R1", 0),
            Some(Point::new(MARGIN + INSTANCE_WIDTH, center.y))
        );
        assert_eq!(
            mirrored.pin_anchor("R1", 1),
            Some(Point::new(MARGIN, center.y))
        );
        assert_eq!(r1.pins()[0].side(), PinSide::Right);
        assert_eq!(r1.pins()[1].side(), PinSide::Left);
    }

    #[test]
    fn orientation_keeps_device_symbol_classification_and_shapes() {
        // The glyph classification (and the axis-aligned shapes drawn
        // from it) do not depend on the orientation: only anchors move.
        let plain = SchematicScene::layout(&oriented_resistor(Orientation::R0));
        for orientation in Orientation::ALL {
            let scene = SchematicScene::layout(&oriented_resistor(orientation));
            let instance = scene.instance("R1").expect("R1 rotated");
            assert_eq!(instance.orientation(), orientation);
            assert_eq!(instance.symbol(), SymbolKind::Resistor, "{orientation}");
            assert_eq!(
                instance.symbol_shapes(),
                plain.instance("R1").expect("R1 plain").symbol_shapes(),
                "{orientation}"
            );
            assert_eq!(
                instance.rect(),
                plain.instance("R1").expect("R1 plain").rect(),
                "{orientation}"
            );
            // Terminal identity is by index under every orientation.
            let terminals: Vec<&str> = instance.pins().iter().map(|pin| pin.terminal()).collect();
            assert_eq!(terminals, ["in", "out"], "{orientation}");
        }
    }

    #[test]
    fn rotated_bus_run_gets_a_top_or_bottom_glyph() {
        // The bus run bundles onto the left edge first, then R90
        // rotates those anchors onto the bottom ray: the glyph bar
        // becomes horizontal just below them.
        let schematic = bus_schematic(
            "busrot",
            vec![subcircuit(
                "X1",
                &["data[3]", "data[2]", "data[1]", "data[0]"],
            )],
        )
        .with_orientation("X1", Orientation::R90)
        .expect("orientation X1");
        let scene = SchematicScene::layout(&schematic);
        assert_eq!(scene.bus_glyphs().len(), 1, "{:?}", scene.bus_glyphs());
        let glyph = &scene.bus_glyphs()[0];
        assert_eq!(glyph.label(), "data[3:0]");
        assert_eq!(glyph.side(), PinSide::Bottom);
        let instance = scene.instance("X1").expect("X1");
        let center = instance.rect().center();
        for pin in instance.pins() {
            assert_eq!(pin.side(), PinSide::Bottom);
            assert_eq!(pin.position().y, center.y + INSTANCE_WIDTH / 2.0);
        }
        assert_eq!(
            glyph.anchors(),
            instance
                .pins()
                .iter()
                .map(ScenePin::position)
                .collect::<Vec<_>>()
                .as_slice()
        );
        // Horizontal bar flush below the anchors, spanning them.
        assert_eq!(glyph.rect().y, center.y + INSTANCE_WIDTH / 2.0);
        assert_eq!(glyph.rect().height, BUS_GLYPH_THICKNESS);
        assert_eq!(glyph.rect().x, glyph.anchors()[0].x - PIN_RADIUS);
        assert!(glyph.label_rect().y >= glyph.rect().bottom());
        assert!(scene.bounds().bottom() >= glyph.label_rect().bottom());
    }

    #[test]
    fn net_voltages_annotate_pins_with_three_decimals() {
        let scene = SchematicScene::layout(&fixture());
        let mut voltages = BTreeMap::new();
        voltages.insert("out".to_string(), 0.9);
        voltages.insert("gnd".to_string(), -0.0004);
        let annotated = scene.with_net_voltages(&voltages);

        // Only pins whose net has a voltage are annotated.
        for instance in annotated.instances() {
            for pin in instance.pins() {
                match pin.terminal() {
                    "out" => assert_eq!(pin.annotation(), Some("out 0.900")),
                    "gnd" => assert_eq!(pin.annotation(), Some("gnd 0.000")),
                    _ => assert_eq!(pin.annotation(), None),
                }
            }
        }
        // The layout is unchanged: same boxes, wires, and bounds.
        assert_eq!(annotated.bounds(), scene.bounds());
        assert_eq!(annotated.wires(), scene.wires());
        assert_eq!(
            annotated.instances().first().map(SceneInstance::rect),
            scene.instances().first().map(SceneInstance::rect)
        );

        assert_eq!(voltage_text(0.9004), "0.900");
        assert_eq!(voltage_text(-0.0004), "0.000");
        assert_eq!(voltage_text(1.0), "1.000");
    }

    #[test]
    fn explicit_positions_override_the_grid() {
        let schematic = many_fixture();
        let mut positions = BTreeMap::new();
        positions.insert("R4".to_string(), Point::new(5.0, 7.0));
        let scene = SchematicScene::layout_with_positions(&schematic, &positions);

        let moved = scene.instance("R4").expect("R4");
        assert_eq!(
            moved.rect(),
            Rect::new(5.0, 7.0, INSTANCE_WIDTH, INSTANCE_HEIGHT)
        );
        // Pins follow the moved box.
        for pin in moved.pins() {
            assert!(pin.position().x == moved.rect().x || pin.position().x == moved.rect().right());
            assert!(
                pin.position().y >= moved.rect().y && pin.position().y <= moved.rect().bottom()
            );
        }
        // Unpositioned instances keep their deterministic grid slots.
        assert_eq!(scene.instance("R1").expect("R1").rect().x, MARGIN);
        assert_eq!(scene.instance("R2").expect("R2").rect().y, MARGIN);
        // The plain layout is the empty-position case.
        assert_eq!(
            SchematicScene::layout(&schematic),
            SchematicScene::layout_with_positions(&schematic, &BTreeMap::new())
        );
    }

    fn resistor(name: &str, terminals: &[&str]) -> Instance {
        Instance::primitive(
            name,
            DeviceKind::Resistor,
            terminals
                .iter()
                .map(|terminal| terminal.to_string())
                .collect(),
            "1k",
        )
        .expect("resistor instance")
    }

    fn pin_ref(instance: &str, pin: usize) -> PinRef {
        PinRef {
            instance: instance.to_string(),
            pin,
        }
    }

    /// Two resistors joined only by a wire between empty terminals, with
    /// IR positions and a label on `out`.
    fn graphical_fixture() -> Schematic {
        Schematic::new("wired")
            .expect("schematic")
            .with_port("in")
            .expect("port in")
            .with_port("out")
            .expect("port out")
            .with_instance(resistor("R1", &["in", ""]))
            .expect("add R1")
            .with_instance(resistor("R2", &["", "out"]))
            .expect("add R2")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (400, 100))
            .expect("position R2")
            .with_wire(Wire {
                from: pin_ref("R1", 1),
                to: pin_ref("R2", 0),
                via: Vec::new(),
            })
            .expect("wire")
            .with_label(icstudio_schematic::NetLabel {
                net: "out".to_string(),
                position: (150, 100),
            })
            .expect("label out")
    }

    #[test]
    fn ir_positions_override_sidecar_and_grid() {
        let mut schematic = many_fixture();
        schematic = schematic
            .clone()
            .with_position("R2", (100, 50))
            .expect("IR position for R2");
        let mut sidecar = BTreeMap::new();
        sidecar.insert("R2".to_string(), Point::new(5.0, 7.0));
        sidecar.insert("R4".to_string(), Point::new(9.0, 11.0));
        let scene = SchematicScene::layout_with_positions(&schematic, &sidecar);

        // IR (100, 50) wins over the sidecar point for R2.
        assert_eq!(
            scene.instance("R2").expect("R2").rect(),
            Rect::new(
                MARGIN + 100.0,
                MARGIN + 50.0,
                INSTANCE_WIDTH,
                INSTANCE_HEIGHT
            )
        );
        // The sidecar still applies where the IR has no position.
        assert_eq!(
            scene.instance("R4").expect("R4").rect(),
            Rect::new(9.0, 11.0, INSTANCE_WIDTH, INSTANCE_HEIGHT)
        );
        // Unpositioned instances keep their deterministic grid slots.
        assert_eq!(scene.instance("R1").expect("R1").rect().x, MARGIN);
        // `layout` alone consumes IR positions too.
        let plain = SchematicScene::layout(&schematic);
        assert_eq!(
            plain.instance("R2").expect("R2").rect(),
            scene.instance("R2").expect("R2").rect()
        );
        assert_eq!(
            plain.instance("R4").expect("R4").rect(),
            Rect::new(
                MARGIN + 3.0 * (INSTANCE_WIDTH + SIGNAL_COLUMN_GAP),
                MARGIN,
                INSTANCE_WIDTH,
                INSTANCE_HEIGHT
            )
        );
        // Conversion round-trips on-grid points and snaps off-grid ones.
        assert_eq!(
            ir_position_to_canvas((100, 50)),
            Point::new(MARGIN + 100.0, MARGIN + 50.0)
        );
        assert_eq!(
            canvas_position_to_ir(Point::new(MARGIN + 100.0, MARGIN + 50.0)),
            (100, 50)
        );
        assert_eq!(
            canvas_position_to_ir(Point::new(MARGIN + 26.0, MARGIN + 26.0)),
            (50, 50)
        );
    }

    #[test]
    fn drag_preview_overrides_ir_position_and_pins_follow() {
        let schematic = graphical_fixture();
        let preview = Point::new(MARGIN + 500.0, MARGIN + 250.0);
        let scene = SchematicScene::layout_with_preview(
            &schematic,
            &BTreeMap::new(),
            Some(("R1", preview)),
        );
        let moved = scene.instance("R1").expect("R1");
        assert_eq!(
            moved.rect(),
            Rect::new(preview.x, preview.y, INSTANCE_WIDTH, INSTANCE_HEIGHT)
        );
        // Pins follow the previewed box, so wires resolve against it.
        for pin in moved.pins() {
            assert!(
                pin.position().x == preview.x || pin.position().x == preview.x + INSTANCE_WIDTH
            );
            assert!(
                pin.position().y >= preview.y && pin.position().y <= preview.y + INSTANCE_HEIGHT
            );
        }
        // The other instance keeps its IR position, and the plain layout is
        // unaffected by the preview.
        assert_eq!(scene.instance("R2").expect("R2").rect().x, MARGIN + 400.0);
        let plain = SchematicScene::layout(&schematic);
        assert_eq!(plain.instance("R1").expect("R1").rect().x, MARGIN);
        assert_eq!(
            SchematicScene::layout_with_preview(&schematic, &BTreeMap::new(), None),
            plain
        );
    }

    #[test]
    fn graphical_wire_segments_connect_pin_anchors_orthogonally() {
        let scene = SchematicScene::layout(&graphical_fixture());
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());

        let wire = scene.graphical_wires().first().expect("one graphical wire");
        assert_eq!(wire.from_pin(), &pin_ref("R1", 1));
        assert_eq!(wire.to_pin(), &pin_ref("R2", 0));
        assert_eq!(wire.net(), "wire_0");

        let from = scene.pin_anchor("R1", 1).expect("R1 pin 1 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        assert_eq!(from, Point::new(MARGIN + 160.0, MARGIN + 36.0));
        assert_eq!(to, Point::new(MARGIN + 400.0, MARGIN + 100.0 + 36.0));
        let mid_x = (from.x + to.x) / 2.0;
        assert_eq!(
            wire.points(),
            [from, Point::new(mid_x, from.y), Point::new(mid_x, to.y), to,]
        );
        // The polyline endpoints are the pin anchors, every leg is
        // orthogonal, and the same segments appear in the flat wire list.
        assert_eq!(wire.points().first(), Some(&from));
        assert_eq!(wire.points().last(), Some(&to));
        for pair in wire.points().windows(2) {
            assert!(pair[0].x == pair[1].x || pair[0].y == pair[1].y);
        }
        let segments: Vec<(Point, Point)> = scene
            .wires()
            .iter()
            .filter(|segment| segment.net() == "wire_0")
            .map(|segment| (segment.from(), segment.to()))
            .collect();
        assert_eq!(
            segments,
            vec![
                (from, Point::new(mid_x, from.y)),
                (Point::new(mid_x, from.y), Point::new(mid_x, to.y)),
                (Point::new(mid_x, to.y), to),
            ]
        );
        // Empty terminals never form a routed "" net.
        assert!(!scene.wires().iter().any(|segment| segment.net().is_empty()));

        // Same-row and same-column anchors route as one straight segment.
        let straight = orthogonal_wire_points(Point::new(0.0, 10.0), Point::new(50.0, 10.0));
        assert_eq!(straight.len(), 2);
        let vertical = orthogonal_wire_points(Point::new(10.0, 0.0), Point::new(10.0, 50.0));
        assert_eq!(vertical.len(), 2);
    }

    #[test]
    fn dangling_graphical_wires_are_reported_not_panicked() {
        let schematic = Schematic::new("dangling")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", "out"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["out", "gnd"]))
            .expect("add R2")
            .with_wire(Wire {
                from: pin_ref("R1", 1),
                to: pin_ref("R2", 0),
                via: Vec::new(),
            })
            .expect("valid wire")
            .with_wire(Wire {
                from: pin_ref("NOPE", 0),
                to: pin_ref("R2", 1),
                via: Vec::new(),
            })
            .expect("wire to unknown instance")
            .with_wire(Wire {
                from: pin_ref("R1", 9),
                to: pin_ref("R2", 1),
                via: Vec::new(),
            })
            .expect("wire to out-of-range pin");

        let scene = SchematicScene::layout(&schematic);
        // The valid wire resolves; both dangling wires are reported.
        assert_eq!(scene.graphical_wires().len(), 1);
        assert_eq!(scene.graphical_wires()[0].net(), "out");
        assert_eq!(scene.warnings().len(), 2, "{:?}", scene.warnings());
        assert!(
            scene.warnings()[0].contains("NOPE"),
            "{:?}",
            scene.warnings()
        );
        assert!(
            scene.warnings()[1].contains("pin 9"),
            "{:?}",
            scene.warnings()
        );
        assert!(
            scene
                .wires()
                .iter()
                .any(|segment| segment.net() == "out" && segment.length() > 0.0)
        );
    }

    #[test]
    fn labels_carry_their_net_at_their_position() {
        let scene = SchematicScene::layout(&graphical_fixture());
        let labels = scene.labels();
        assert_eq!(labels.len(), 1);
        assert_eq!(labels[0].net(), "out");
        assert_eq!(labels[0].text(), "out");
        assert_eq!(
            labels[0].position(),
            Point::new(MARGIN + 150.0, MARGIN + 100.0)
        );
        // Bounds cover the label anchor as well as boxes and wires.
        let bounds = scene.bounds();
        assert!(labels[0].position().x >= bounds.x && labels[0].position().x <= bounds.right());
        assert!(labels[0].position().y >= bounds.y && labels[0].position().y <= bounds.bottom());
        // A schematic without graphical data has no labels or warnings.
        let plain = SchematicScene::layout(&fixture());
        assert!(plain.labels().is_empty());
        assert!(plain.graphical_wires().is_empty());
        assert!(plain.warnings().is_empty());
    }

    /// Box inflated by the routing clearance, as the router sees it.
    fn inflated(rect: Rect) -> Rect {
        inflated_rect(rect)
    }

    /// Asserts every point is outside every obstacle interior and no
    /// segment crosses one; segments must also be orthogonal.
    fn assert_route_avoids(points: &[Point], obstacles: &[Rect]) {
        for point in points {
            for obstacle in obstacles {
                assert!(
                    !point_strictly_inside(*point, *obstacle),
                    "point {point:?} strictly inside obstacle {obstacle:?}"
                );
            }
        }
        for pair in points.windows(2) {
            assert!(
                pair[0].x == pair[1].x || pair[0].y == pair[1].y,
                "segment {pair:?} is not orthogonal"
            );
            for obstacle in obstacles {
                assert!(
                    !segment_crosses_rect_interior(pair[0], pair[1], *obstacle),
                    "segment {:?} crosses obstacle {:?}",
                    pair,
                    obstacle
                );
            }
        }
    }

    /// R1 and R2 share a row with R3 directly between their joined pins,
    /// so the direct stub route crosses R3.
    fn obstructed_graphical_fixture() -> Schematic {
        Schematic::new("obstructed")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", ""]))
            .expect("add R1")
            .with_instance(resistor("R2", &["", "out"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["aa", "bb"]))
            .expect("add R3")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (600, 0))
            .expect("position R2")
            .with_position("R3", (300, 0))
            .expect("position R3")
            .with_wire(Wire {
                from: pin_ref("R1", 1),
                to: pin_ref("R2", 0),
                via: Vec::new(),
            })
            .expect("wire")
    }

    #[test]
    fn graphical_wire_routes_around_third_instance_deterministically() {
        let scene = SchematicScene::layout(&obstructed_graphical_fixture());
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());

        let wire = scene.graphical_wires().first().expect("one graphical wire");
        let from = scene.pin_anchor("R1", 1).expect("R1 pin 1 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        // Endpoints stay exact and the detour is genuinely multi-segment.
        assert_eq!(wire.points().first(), Some(&from));
        assert_eq!(wire.points().last(), Some(&to));
        assert!(wire.points().len() > 2, "{:?}", wire.points());

        // The fixture really is obstructed: the midpoint stub crosses R3.
        let third = inflated(scene.instance("R3").expect("R3").rect());
        assert!(polyline_crosses_obstacles(
            &orthogonal_wire_points(from, to),
            &[third]
        ));
        assert_route_avoids(wire.points(), &[third]);

        // The same flat segments appear in the scene wire list.
        let flat: Vec<(Point, Point)> = scene
            .wires()
            .iter()
            .filter(|segment| segment.net() == wire.net())
            .map(|segment| (segment.from(), segment.to()))
            .collect();
        let expected: Vec<(Point, Point)> = wire
            .points()
            .windows(2)
            .map(|pair| (pair[0], pair[1]))
            .collect();
        assert_eq!(flat, expected);

        // Deterministic: rebuilding the scene yields the identical wire.
        let again = SchematicScene::layout(&obstructed_graphical_fixture());
        assert_eq!(scene, again);
        assert_eq!(again.graphical_wires()[0].points(), wire.points());
    }

    /// The obstructed fixture (R3 between the joined pins) but the wire
    /// carries via points straight through R3's box.
    fn via_obstructed_fixture() -> Schematic {
        Schematic::new("via-obstructed")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", ""]))
            .expect("add R1")
            .with_instance(resistor("R2", &["", "out"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["aa", "bb"]))
            .expect("add R3")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (600, 0))
            .expect("position R2")
            .with_position("R3", (300, 0))
            .expect("position R3")
            .with_wire(Wire {
                from: pin_ref("R1", 1),
                to: pin_ref("R2", 0),
                via: vec![(250, 100), (350, 100)],
            })
            .expect("wire with via")
    }

    #[test]
    fn wire_with_via_points_uses_them_verbatim_bypassing_astar() {
        let scene = SchematicScene::layout(&via_obstructed_fixture());
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());
        let wire = scene.graphical_wires().first().expect("one graphical wire");
        let from = scene.pin_anchor("R1", 1).expect("R1 pin 1 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        let expected = via_wire_points(from, &[(250, 100), (350, 100)], to);
        assert_eq!(wire.points(), expected.as_slice());
        assert_eq!(
            wire.via_points(),
            [
                ir_position_to_canvas((250, 100)),
                ir_position_to_canvas((350, 100))
            ]
            .as_slice()
        );
        assert!(wire.has_via_points());
        assert_eq!(wire.source_index(), 0);
        // Verbatim even though it crosses R3: the obstacle the empty-via
        // fixture detours around (see the A* test above) is crossed here.
        let third = inflated(scene.instance("R3").expect("R3").rect());
        assert!(polyline_crosses_obstacles(wire.points(), &[third]));
        // The flat segments are exactly the verbatim legs, tagged with
        // the graphical wire's scene and source indices.
        let flat: Vec<(Point, Point)> = scene
            .wires()
            .iter()
            .filter(|segment| segment.graphical_wire_index() == Some(0))
            .map(|segment| (segment.from(), segment.to()))
            .collect();
        let legs: Vec<(Point, Point)> =
            expected.windows(2).map(|pair| (pair[0], pair[1])).collect();
        assert_eq!(flat, legs);
        assert_eq!(
            scene
                .wires()
                .iter()
                .filter(|segment| segment.graphical_wire_index().is_some())
                .map(|segment| (segment.source_wire_index(), segment.segment_index()))
                .collect::<Vec<_>>(),
            vec![(Some(0), 0), (Some(0), 1), (Some(0), 2)]
        );
        // And the empty-via scene keeps its routed (non-verbatim) points.
        let plain = SchematicScene::layout(&obstructed_graphical_fixture());
        let plain_wire = plain.graphical_wires().first().expect("plain wire");
        assert!(!plain_wire.has_via_points());
        assert!(plain_wire.via_points().is_empty());
        assert_ne!(plain_wire.points(), expected.as_slice());
    }

    #[test]
    fn wire_creation_points_are_start_then_vias_then_cursor() {
        let from = Point::new(MARGIN, MARGIN + 36.0);
        let via = [(0, 150), (400, 150)];
        assert_eq!(
            wire_creation_points(from, &via, Some((400, 50))),
            [
                from,
                ir_position_to_canvas((0, 150)),
                ir_position_to_canvas((400, 150)),
                ir_position_to_canvas((400, 50)),
            ]
            .as_slice()
        );
        // Without a cursor the preview ends at the last placed via point.
        assert_eq!(
            wire_creation_points(from, &via, None),
            [
                from,
                ir_position_to_canvas((0, 150)),
                ir_position_to_canvas((400, 150)),
            ]
            .as_slice()
        );
        // With neither vias nor a cursor it is just the start anchor.
        assert_eq!(wire_creation_points(from, &[], None), [from].as_slice());
    }

    #[test]
    fn wire_and_via_hit_testing_respect_tolerances_and_insertion_legs() {
        let scene = SchematicScene::layout(&via_obstructed_fixture());
        let wire = scene.graphical_wires().first().expect("one graphical wire");
        let from = wire.points()[0];
        let via0 = wire.via_points()[0];
        let via1 = wire.via_points()[1];
        let to = *wire.points().last().expect("to anchor");
        // On the first leg (near its midpoint) hits the wire; far away
        // does not. The point is built from the leg itself so the
        // diagonal legs are respected exactly.
        let near_first_leg = Point::new((from.x + via0.x) / 2.0, (from.y + via0.y) / 2.0);
        assert_eq!(
            scene.graphical_wire_at(near_first_leg.x, near_first_leg.y),
            Some(0)
        );
        assert_eq!(scene.graphical_wire_at(from.x, from.y - 100.0), None);
        assert!(
            scene
                .wire_segment_at(near_first_leg.x, near_first_leg.y)
                .is_some()
        );
        assert_eq!(scene.wire_segment_at(from.x, from.y - 100.0), None);
        // A via centre hits that via; a point a tolerance away still
        // hits, far away does not.
        assert_eq!(scene.via_point_at(via0.x, via0.y), Some((0, 0)));
        assert_eq!(scene.via_point_at(via1.x + 5.0, via1.y), Some((0, 1)));
        assert_eq!(scene.via_point_at(via0.x, via0.y - 100.0), None);
        // Insertion follows the nearest leg: from->via0 leg inserts at
        // 0, via0->via1 at 1, via1->to at 2 (append).
        assert_eq!(wire.via_insertion_index(near_first_leg), 0);
        let near_second = Point::new((via0.x + via1.x) / 2.0, (via0.y + via1.y) / 2.0);
        assert_eq!(wire.via_insertion_index(near_second), 1);
        let near_last = Point::new((via1.x + to.x) / 2.0, (via1.y + to.y) / 2.0);
        assert_eq!(wire.via_insertion_index(near_last), 2);
        // A routed (empty-via) wire always inserts at 0.
        let plain = SchematicScene::layout(&graphical_fixture());
        let plain_wire = plain.graphical_wires().first().expect("plain wire");
        assert_eq!(plain_wire.via_insertion_index(plain_wire.points()[1]), 0);
        assert_eq!(plain_wire.via_insertion_index(from), 0);
    }

    #[test]
    fn routed_net_routes_around_third_instance() {
        // `n` joins R1 pin 0 to R2 pin 0; its bus-lane trunk lands inside
        // R3's inflated box, so the net must reroute pin-to-pin.
        let schematic = Schematic::new("net-obstructed")
            .expect("schematic")
            .with_instance(resistor("R1", &["n", "a"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "b"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["aa", "bb"]))
            .expect("add R3")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (600, 200))
            .expect("position R2")
            .with_position("R3", (300, 100))
            .expect("position R3");
        let scene = SchematicScene::layout(&schematic);
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());

        let segments: Vec<&WireSegment> = scene
            .wires()
            .iter()
            .filter(|segment| segment.net() == "n")
            .collect();
        assert!(!segments.is_empty());
        let from = scene.pin_anchor("R1", 0).expect("R1 pin 0 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        assert_eq!(segments.first().expect("first").from(), from);
        assert_eq!(segments.last().expect("last").to(), to);
        // The chain is connected end to end.
        for pair in segments.windows(2) {
            assert_eq!(pair[0].to(), pair[1].from());
        }
        let third = inflated(scene.instance("R3").expect("R3").rect());
        for segment in &segments {
            assert_route_avoids(&[segment.from(), segment.to()], &[third]);
        }
    }

    #[test]
    fn stored_wire_suppresses_routed_lane_for_same_pin_pair() {
        // `n` joins R1.0-R2.0 and `gnd` joins R1.1-R2.1. The stored
        // wire on the `n` pair must replace that pair's routed lane
        // outright (scene precedence), while the untouched `gnd`
        // lane keeps routing — and the plain scene's `n` bends are
        // the materializable ones.
        let plain_schematic = Schematic::new("precedence")
            .expect("schematic")
            .with_instance(resistor("R1", &["n", "gnd"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "gnd"]))
            .expect("add R2")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (400, 100))
            .expect("position R2");
        let pair = (pin_ref("R1", 0), pin_ref("R2", 0));
        let plain = SchematicScene::layout(&plain_schematic);
        assert!(plain.warnings().is_empty(), "{:?}", plain.warnings());
        let plain_n: Vec<&WireSegment> = plain
            .wires()
            .iter()
            .filter(|segment| segment.net() == "n")
            .collect();
        assert!(!plain_n.is_empty());
        assert!(
            plain_n
                .iter()
                .all(|segment| segment.routed_endpoints() == Some((&pair.0, &pair.1))),
            "every two-pin lane segment is definite for the pair: {plain_n:?}"
        );
        let bend = plain
            .routed_bends()
            .into_iter()
            .find(|bend| bend.from_pin() == &pair.0 && bend.to_pin() == &pair.1)
            .expect("two-pin lane bends are materializable");
        assert_eq!(
            plain.routed_bend_at(bend.point().x, bend.point().y),
            Some(bend.clone())
        );

        let stored = plain_schematic
            .clone()
            .with_wire(Wire {
                from: pair.0.clone(),
                to: pair.1.clone(),
                via: vec![(200, 50)],
            })
            .expect("stored wire on the n pair");
        let scene = SchematicScene::layout(&stored);
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());
        // The stored wire renders verbatim, alone for its pair.
        let wire = scene.graphical_wires().first().expect("stored wire");
        let from = scene.pin_anchor("R1", 0).expect("R1 pin 0 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        assert_eq!(
            wire.points(),
            via_wire_points(from, &[(200, 50)], to).as_slice()
        );
        assert!(
            scene
                .wires()
                .iter()
                .filter(|segment| segment.net() == "n")
                .all(|segment| segment.graphical_wire_index().is_some()),
            "no routed n segment survives beside the stored wire"
        );
        assert_eq!(scene.routed_bend_at(bend.point().x, bend.point().y), None);
        // The other net's lane is untouched by the suppression.
        assert!(
            scene
                .wires()
                .iter()
                .any(|segment| segment.net() == "gnd" && segment.graphical_wire_index().is_none()),
            "gnd lane still routed: {:?}",
            scene.wires()
        );
    }

    #[test]
    fn multi_pin_bus_lane_has_no_bend_but_astar_chain_links_do() {
        // Eligibility honesty: a three-pin net routed as a shared
        // bus lane has no definite pair — neither its trunk
        // junctions nor any other point is a materializable bend.
        let bus = Schematic::new("buslane")
            .expect("schematic")
            .with_instance(resistor("R1", &["n", "a"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "b"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["n", "c"]))
            .expect("add R3")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (0, 200))
            .expect("position R2")
            .with_position("R3", (0, 400))
            .expect("position R3");
        let scene = SchematicScene::layout(&bus);
        let n_segments: Vec<&WireSegment> = scene
            .wires()
            .iter()
            .filter(|segment| segment.net() == "n")
            .collect();
        assert!(!n_segments.is_empty());
        assert!(
            n_segments
                .iter()
                .all(|segment| segment.routed_endpoints().is_none()),
            "shared bus-lane segments belong to no pair: {n_segments:?}"
        );
        assert!(
            scene.routed_bends().is_empty(),
            "no bus-lane bend is materializable: {:?}",
            scene.routed_bends()
        );

        // The same three-pin net forced onto the A* chain (R4 sits
        // across the bus-lane stubs): each link is a definite pair,
        // the obstructed R1-R2 link has bends, and a stored wire on
        // R1-R2 suppresses only that link.
        let chain = Schematic::new("chainlane")
            .expect("schematic")
            .with_instance(resistor("R1", &["n", "a"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "b"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["n", "c"]))
            .expect("add R3")
            .with_instance(resistor("R4", &["aa", "bb"]))
            .expect("add R4")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (600, 0))
            .expect("position R2")
            .with_position("R3", (1200, 0))
            .expect("position R3")
            .with_position("R4", (300, 0))
            .expect("position R4");
        let scene = SchematicScene::layout(&chain);
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());
        let link1 = (pin_ref("R1", 0), pin_ref("R2", 0));
        let link2 = (pin_ref("R2", 0), pin_ref("R3", 0));
        assert!(
            scene
                .wires()
                .iter()
                .any(|segment| { segment.routed_endpoints() == Some((&link1.0, &link1.1)) }),
            "link R1-R2 is definite: {:?}",
            scene.wires()
        );
        assert!(
            scene
                .wires()
                .iter()
                .any(|segment| { segment.routed_endpoints() == Some((&link2.0, &link2.1)) }),
            "link R2-R3 is definite: {:?}",
            scene.wires()
        );
        let bend = scene
            .routed_bends()
            .into_iter()
            .find(|bend| bend.from_pin() == &link1.0 && bend.to_pin() == &link1.1)
            .expect("obstructed link bends are materializable");
        assert_eq!(
            scene.routed_bend_at(bend.point().x, bend.point().y),
            Some(bend.clone())
        );

        let stored = chain
            .clone()
            .with_wire(Wire {
                from: link1.0.clone(),
                to: link1.1.clone(),
                via: vec![(100, 200)],
            })
            .expect("stored wire on link R1-R2");
        let scene = SchematicScene::layout(&stored);
        assert!(
            !scene
                .wires()
                .iter()
                .any(|segment| segment.routed_endpoints() == Some((&link1.0, &link1.1))),
            "stored wire suppresses its link: {:?}",
            scene.wires()
        );
        assert!(
            scene
                .wires()
                .iter()
                .any(|segment| segment.routed_endpoints() == Some((&link2.0, &link2.1))),
            "the other link still routes: {:?}",
            scene.wires()
        );
        assert_eq!(scene.routed_bend_at(bend.point().x, bend.point().y), None);
    }

    #[test]
    fn routed_bends_for_pair_returns_every_bend_in_route_order() {
        // Obstacle-forced lane: R3's inflated box (canvas x
        // 299..509, y 49..171) covers both horizontal legs of either
        // one-bend L route between the anchors (24, 60) and
        // (624, 160), so the lane must detour around it with at
        // least two bends. The pair's bends come back as snapped
        // IR points in anchor-to-anchor route order — every bend,
        // not just one.
        let schematic = Schematic::new("net-obstructed-ordered-bends")
            .expect("schematic")
            .with_instance(resistor("R1", &["n", "a"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "b"]))
            .expect("add R2")
            .with_instance(resistor("R3", &["aa", "bb"]))
            .expect("add R3")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (600, 100))
            .expect("position R2")
            .with_position("R3", (300, 50))
            .expect("position R3");
        let scene = SchematicScene::layout(&schematic);
        assert!(scene.warnings().is_empty(), "{:?}", scene.warnings());
        let pair = (pin_ref("R1", 0), pin_ref("R2", 0));
        let bends = scene.routed_bends_for_pair(&pair);
        assert!(bends.len() >= 2, "obstructed lane bends: {bends:?}");
        for bend in &bends {
            assert_eq!(bend.0 % SCHEMATIC_GRID, 0, "on grid: {bend:?}");
            assert_eq!(bend.1 % SCHEMATIC_GRID, 0, "on grid: {bend:?}");
        }
        // Endpoints order: from-anchor, bends, to-anchor is one
        // orthogonal chain (consecutive points share an axis).
        let from = scene.pin_anchor("R1", 0).expect("R1 pin 0 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        let mut chain: Vec<Point> = vec![from];
        chain.extend(bends.iter().map(|bend| ir_position_to_canvas(*bend)));
        chain.push(to);
        for window in chain.windows(2) {
            assert!(
                window[0].x == window[1].x || window[0].y == window[1].y,
                "route-order chain is orthogonal-connected: {chain:?}"
            );
        }
        // The pair argument is canonicalized: reversed order, same list.
        assert_eq!(
            scene.routed_bends_for_pair(&(pair.1.clone(), pair.0.clone())),
            bends
        );
        // `routed_bends` agrees per bend: index == position in the
        // ordered list, ordered list attached, snapped point matches.
        let lane_bends: Vec<RoutedBend> = scene
            .routed_bends()
            .into_iter()
            .filter(|bend| bend.from_pin() == &pair.0 && bend.to_pin() == &pair.1)
            .collect();
        assert_eq!(lane_bends.len(), bends.len(), "{lane_bends:?}");
        for (index, bend) in lane_bends.iter().enumerate() {
            assert_eq!(bend.bend_index(), index);
            assert_eq!(bend.ordered_bends(), bends.as_slice());
            assert_eq!(canvas_position_to_ir(bend.point()), bends[index]);
        }
        // No definite routed lane: single-pin nets and unknown pins.
        assert!(
            scene
                .routed_bends_for_pair(&(pin_ref("R1", 1), pin_ref("R2", 1)))
                .is_empty()
        );
        assert!(
            scene
                .routed_bends_for_pair(&(pin_ref("R9", 0), pair.1.clone()))
                .is_empty()
        );

        // Unobstructed two-pin bus lane: both trunk junctions, in
        // anchor order (the first pin's junction first). The two pins
        // face each other, so the lane between them passes no pin.
        let plain = Schematic::new("ordered-buslane")
            .expect("schematic")
            .with_instance(resistor("R1", &["a", "n"]))
            .expect("add R1")
            .with_instance(resistor("R2", &["n", "b"]))
            .expect("add R2")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (400, 100))
            .expect("position R2");
        let scene = SchematicScene::layout(&plain);
        assert_eq!(
            scene.routed_bends_for_pair(&(pin_ref("R1", 1), pin_ref("R2", 0))),
            [(300, 50), (300, 150)]
        );
    }

    #[test]
    fn enclosed_endpoint_falls_back_to_stub_with_warning() {
        // Four third-party boxes inflated by the routing clearance form a
        // closed frame around R1's right pin (184, 60) in every direction:
        // east/west walls cover its row, the north wall covers the upward
        // exit and the south wall the downward one.
        let schematic = Schematic::new("enclosed")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", ""]))
            .expect("add R1")
            .with_instance(resistor("R2", &["", "out"]))
            .expect("add R2")
            .with_instance(resistor("EAST", &["east_a", "east_b"]))
            .expect("add EAST")
            .with_instance(resistor("WEST", &["west_a", "west_b"]))
            .expect("add WEST")
            .with_instance(resistor("NORTH", &["north_a", "north_b"]))
            .expect("add NORTH")
            .with_instance(resistor("SOUTH", &["south_a", "south_b"]))
            .expect("add SOUTH")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (1000, 0))
            .expect("position R2")
            .with_wire(Wire {
                from: pin_ref("R1", 1),
                to: pin_ref("R2", 0),
                via: Vec::new(),
            })
            .expect("wire");
        let mut sidecar = BTreeMap::new();
        sidecar.insert("EAST".to_string(), Point::new(220.0, 24.0));
        sidecar.insert("WEST".to_string(), Point::new(-1.0, 24.0));
        sidecar.insert("NORTH".to_string(), Point::new(119.0, -87.0));
        sidecar.insert("SOUTH".to_string(), Point::new(119.0, 85.0));
        let scene = SchematicScene::layout_with_positions(&schematic, &sidecar);

        let from = scene.pin_anchor("R1", 1).expect("R1 pin 1 anchor");
        let to = scene.pin_anchor("R2", 0).expect("R2 pin 0 anchor");
        assert_eq!(from, Point::new(MARGIN + 160.0, MARGIN + 36.0));
        let wire = scene.graphical_wires().first().expect("one graphical wire");
        // No panic and no detour: the stub route is kept verbatim ...
        assert_eq!(wire.points(), orthogonal_wire_points(from, to).as_slice());
        assert_eq!(wire.points().first(), Some(&from));
        assert_eq!(wire.points().last(), Some(&to));
        // ... and the fallback is reported, not hidden.
        assert_eq!(scene.warnings().len(), 1, "{:?}", scene.warnings());
        assert!(
            scene.warnings()[0].contains("falling back to the stub route"),
            "{:?}",
            scene.warnings()
        );
        assert!(scene.warnings()[0].contains("R1"), "{:?}", scene.warnings());
    }

    #[test]
    fn astar_respects_its_expansion_cap_and_avoids_obstacles() {
        let from = Point::new(0.0, 60.0);
        let to = Point::new(500.0, 60.0);
        let obstacles = vec![Rect::new(200.0, -25.0, 210.0, 122.0)];
        assert_eq!(
            astar_route(from, to, &obstacles, 1),
            Err(RouteFailure::ExpansionCap)
        );
        let points = astar_route(from, to, &obstacles, ROUTE_EXPANSION_CAP).expect("route");
        assert_eq!(points.first(), Some(&from));
        assert_eq!(points.last(), Some(&to));
        assert_route_avoids(&points, &obstacles);
    }

    fn subcircuit(name: &str, terminals: &[&str]) -> Instance {
        Instance::subcircuit(
            name,
            "buscell",
            terminals
                .iter()
                .map(|terminal| terminal.to_string())
                .collect(),
        )
        .expect("subcircuit instance")
    }

    fn bus_schematic(name: &str, instances: Vec<Instance>) -> Schematic {
        let mut schematic = Schematic::new(name).expect("schematic");
        for instance in instances {
            schematic = schematic.with_instance(instance).expect("add instance");
        }
        schematic
    }

    #[test]
    fn four_bit_terminal_set_forms_one_glyph_spanning_its_pins() {
        let schematic = bus_schematic(
            "bus4",
            vec![subcircuit(
                "X1",
                &["data[3]", "data[2]", "data[1]", "data[0]"],
            )],
        );
        let scene = SchematicScene::layout(&schematic);
        // Deterministic, glyphs included.
        assert_eq!(scene, SchematicScene::layout(&schematic));

        let glyphs = scene.bus_glyphs();
        assert_eq!(glyphs.len(), 1, "{glyphs:?}");
        let glyph = &glyphs[0];
        assert_eq!(glyph.instance(), "X1");
        assert_eq!(glyph.base(), "data");
        assert_eq!(glyph.high(), 3);
        assert_eq!(glyph.low(), 0);
        assert_eq!(glyph.width(), 4);
        assert_eq!(glyph.label(), "data[3:0]");
        assert_eq!(glyph.text(), "data[3:0]");
        assert_eq!(glyph.pin_indices(), [0, 1, 2, 3].as_slice());
        assert_eq!(
            glyph.terminals(),
            [
                "data[3]".to_string(),
                "data[2]".to_string(),
                "data[1]".to_string(),
                "data[0]".to_string()
            ]
            .as_slice()
        );

        let instance = scene.instance("X1").expect("X1");
        // The per-instance accessor returns the same glyph.
        assert_eq!(instance.bus_glyphs().as_slice(), glyphs);
        // The whole run bundles onto the first pin's (left) edge...
        assert_eq!(glyph.side(), PinSide::Left);
        for pin in instance.pins() {
            assert_eq!(pin.side(), PinSide::Left);
        }
        // ...and the glyph anchors are exactly the bit-pin anchors.
        let expected_anchors: Vec<Point> = instance.pins().iter().map(ScenePin::position).collect();
        assert_eq!(glyph.anchors(), expected_anchors.as_slice());
        for (index, anchor) in glyph.anchors().iter().enumerate() {
            assert_eq!(*anchor, scene.pin_anchor("X1", index).expect("pin anchor"));
        }
        // The bar is flush outside the left edge and spans every anchor.
        let rect = glyph.rect();
        assert_eq!(rect.x, instance.rect().x - BUS_GLYPH_THICKNESS);
        assert_eq!(rect.right(), instance.rect().x);
        assert_eq!(rect.width, BUS_GLYPH_THICKNESS);
        assert_eq!(rect.y, expected_anchors[0].y - PIN_RADIUS);
        assert_eq!(rect.bottom(), expected_anchors[3].y + PIN_RADIUS);
        assert!(glyph.contains(rect.x + 1.0, expected_anchors[1].y));
        // Bounds cover the bar and its label.
        let bounds = scene.bounds();
        let label_rect = glyph.label_rect();
        assert!(bounds.x <= label_rect.x && bounds.y <= glyph.rect().y);
        assert!(bounds.right() >= glyph.rect().right() && bounds.bottom() >= rect.bottom());
        // Voltage annotation keeps the glyphs untouched.
        let annotated = scene.with_net_voltages(&BTreeMap::new());
        assert_eq!(annotated.bus_glyphs(), glyphs);
    }

    #[test]
    fn bit_wires_attach_at_the_bit_pin_anchors() {
        // X1 writes the bus descending, X2 ascending; each bit net is
        // shared, so each bit routes between its two pin anchors.
        let schematic = bus_schematic(
            "buswires",
            vec![
                subcircuit("X1", &["data[3]", "data[2]", "data[1]", "data[0]"]),
                subcircuit("X2", &["data[0]", "data[1]", "data[2]", "data[3]"]),
            ],
        );
        let scene = SchematicScene::layout(&schematic);
        assert_eq!(scene.bus_glyphs().len(), 2);
        assert!(
            scene
                .bus_glyphs()
                .iter()
                .all(|glyph| glyph.label() == "data[3:0]")
        );
        for bit in ["data[3]", "data[2]", "data[1]", "data[0]"] {
            let segments: Vec<&WireSegment> = scene
                .wires()
                .iter()
                .filter(|segment| segment.net() == bit)
                .collect();
            assert!(!segments.is_empty(), "bit {bit} has no wire");
            let x1_terminal = scene
                .instance("X1")
                .expect("X1")
                .pins()
                .iter()
                .position(|pin| pin.terminal() == bit)
                .expect("X1 bit pin");
            let x2_terminal = scene
                .instance("X2")
                .expect("X2")
                .pins()
                .iter()
                .position(|pin| pin.terminal() == bit)
                .expect("X2 bit pin");
            let x1_anchor = scene.pin_anchor("X1", x1_terminal).expect("X1 anchor");
            let x2_anchor = scene.pin_anchor("X2", x2_terminal).expect("X2 anchor");
            assert!(
                segments
                    .iter()
                    .any(|segment| segment.from() == x1_anchor || segment.to() == x1_anchor),
                "bit {bit} wire does not start at the X1 anchor"
            );
            assert!(
                segments
                    .iter()
                    .any(|segment| segment.from() == x2_anchor || segment.to() == x2_anchor),
                "bit {bit} wire does not end at the X2 anchor"
            );
        }
    }

    #[test]
    fn bus_labels_normalize_ascending_spellings_descending() {
        // Ascending bit-selects pool to the descending range.
        let ascending = bus_schematic(
            "busasc",
            vec![subcircuit(
                "X1",
                &["data[0]", "data[1]", "data[2]", "data[3]"],
            )],
        );
        let scene = SchematicScene::layout(&ascending);
        assert_eq!(scene.bus_glyphs().len(), 1);
        let glyph = &scene.bus_glyphs()[0];
        assert_eq!(glyph.label(), "data[3:0]");
        assert_eq!((glyph.high(), glyph.low()), (3, 0));
        assert_eq!(glyph.pin_indices(), [0, 1, 2, 3].as_slice());
        // Stored spellings stay in pin order on the glyph.
        assert_eq!(glyph.terminals()[0], "data[0]");
        assert_eq!(glyph.terminals()[3], "data[3]");

        // A single ascending bus-range terminal is a width-4 glyph on
        // that one pin, labelled descending.
        let ranged = bus_schematic("busrange", vec![subcircuit("X1", &["data[0:3]", "clk"])]);
        let scene = SchematicScene::layout(&ranged);
        assert_eq!(scene.bus_glyphs().len(), 1, "{:?}", scene.bus_glyphs());
        let glyph = &scene.bus_glyphs()[0];
        assert_eq!(glyph.label(), "data[3:0]");
        assert_eq!(glyph.width(), 4);
        assert_eq!(glyph.pin_indices(), [0].as_slice());
        assert_eq!(glyph.terminals(), ["data[0:3]".to_string()].as_slice());
        assert_eq!(
            glyph.anchors(),
            [scene.pin_anchor("X1", 0).expect("pin 0 anchor")].as_slice()
        );
    }

    #[test]
    fn scalar_and_single_bit_instances_have_no_bus_glyphs() {
        // Purely scalar fixture: no glyphs at scene or instance level
        // (the byte-identical draw-list golden is checked in draw_list).
        let scene = SchematicScene::layout(&fixture());
        assert!(scene.bus_glyphs().is_empty());
        for instance in scene.instances() {
            assert!(instance.bus_glyphs().is_empty(), "{}", instance.name());
        }

        // A lone bit-select (width 1) and a bracketed scalar never group.
        let schematic = bus_schematic(
            "singlebit",
            vec![
                Instance::primitive(
                    "R1",
                    DeviceKind::Resistor,
                    vec!["data[1]".to_string(), "clk".to_string()],
                    "1k",
                )
                .expect("R1"),
                Instance::primitive(
                    "R2",
                    DeviceKind::Resistor,
                    vec!["data[foo]".to_string(), "clk".to_string()],
                    "1k",
                )
                .expect("R2"),
            ],
        );
        let scene = SchematicScene::layout(&schematic);
        assert!(scene.bus_glyphs().is_empty(), "{:?}", scene.bus_glyphs());
    }

    #[test]
    fn mixed_scalar_and_bus_instance_groups_only_the_bus_run() {
        let schematic = bus_schematic(
            "mixed",
            vec![
                subcircuit(
                    "X1",
                    &["clk", "data[3]", "data[2]", "data[1]", "data[0]", "en"],
                ),
                // Same-base bits separated by a scalar never group.
                subcircuit("X2", &["data[1]", "clk", "data[0]"]),
            ],
        );
        let scene = SchematicScene::layout(&schematic);
        let glyphs = scene.bus_glyphs();
        assert_eq!(glyphs.len(), 1, "{glyphs:?}");
        let glyph = &glyphs[0];
        assert_eq!(glyph.instance(), "X1");
        assert_eq!(glyph.label(), "data[3:0]");
        assert_eq!(glyph.pin_indices(), [1, 2, 3, 4].as_slice());

        let x1 = scene.instance("X1").expect("X1");
        // The run bundles onto its first pin's (right) edge; the scalar
        // pins keep their parity sides.
        assert_eq!(glyph.side(), PinSide::Right);
        assert_eq!(x1.pins()[0].side(), PinSide::Left);
        assert_eq!(x1.pins()[5].side(), PinSide::Right);
        for index in 1..=4 {
            assert_eq!(x1.pins()[index].side(), PinSide::Right, "pin {index}");
            assert_eq!(
                glyph.anchors()[index - 1],
                x1.pins()[index].position(),
                "pin {index} anchor"
            );
        }
        assert_eq!(glyph.rect().x, x1.rect().right());
        assert!(scene.instance("X2").expect("X2").bus_glyphs().is_empty());
    }

    #[test]
    fn bus_glyph_hit_test_finds_the_bar_only() {
        let schematic = bus_schematic(
            "bushit",
            vec![subcircuit(
                "X1",
                &["data[3]", "data[2]", "data[1]", "data[0]"],
            )],
        );
        let scene = SchematicScene::layout(&schematic);
        let glyph = &scene.bus_glyphs()[0];
        let center = glyph.rect().center();
        assert!(glyph.contains(center.x, center.y));
        assert_eq!(scene.bus_glyph_at(center.x, center.y), Some(glyph));
        // Just past the bar's bottom end is outside the glyph...
        assert_eq!(
            scene.bus_glyph_at(center.x, glyph.rect().bottom() + 1.0),
            None
        );
        // ...and the box interior hits the instance, not the glyph.
        let box_center = scene.instance("X1").expect("X1").rect().center();
        assert_eq!(scene.bus_glyph_at(box_center.x, box_center.y), None);
        assert_eq!(scene.hit_test(box_center.x, box_center.y), Some("X1"));
        assert_eq!(scene.bus_glyph_at(-100.0, -100.0), None);
    }

    #[test]
    fn device_symbols_are_classified_and_distinct() {
        assert_eq!(SymbolKind::of("primitive:resistor"), SymbolKind::Resistor);
        assert_eq!(
            SymbolKind::of("primitive:voltage_source"),
            SymbolKind::VoltageSource
        );
        assert_eq!(
            SymbolKind::of("primitive:current_source"),
            SymbolKind::CurrentSource
        );
        assert_eq!(SymbolKind::CurrentSource.label(), "current source");
        assert_eq!(SymbolKind::of("subckt:inv"), SymbolKind::Subcircuit);

        let rect = Rect::new(0.0, 0.0, INSTANCE_WIDTH, INSTANCE_HEIGHT);
        let kinds = [
            SymbolKind::Resistor,
            SymbolKind::Capacitor,
            SymbolKind::VoltageSource,
            SymbolKind::CurrentSource,
            SymbolKind::Mosfet,
            SymbolKind::Subcircuit,
        ];
        let mut seen: Vec<Vec<SymbolShape>> = Vec::new();
        for kind in kinds {
            let shapes = symbol_shapes(kind, rect);
            assert!(!shapes.is_empty(), "{kind:?} draws nothing");
            assert!(
                !seen.contains(&shapes),
                "{kind:?} duplicates another symbol"
            );
            for shape in &shapes {
                let points: Vec<Point> = match shape {
                    SymbolShape::Line { from, to } => vec![*from, *to],
                    SymbolShape::Rect { rect, .. } => vec![
                        Point::new(rect.x, rect.y),
                        Point::new(rect.right(), rect.bottom()),
                    ],
                    SymbolShape::Circle { center, radius } => vec![
                        Point::new(center.x - radius, center.y - radius),
                        Point::new(center.x + radius, center.y + radius),
                    ],
                    // The hardcoded glyphs carry no text; this arm
                    // keeps the match exhaustive over the variant.
                    SymbolShape::Text { position, .. } => vec![*position],
                };
                for point in points {
                    assert!(
                        point.x >= rect.x
                            && point.x <= rect.right()
                            && point.y >= rect.y
                            && point.y <= rect.bottom(),
                        "{kind:?} point {point:?} escapes {rect:?}"
                    );
                }
            }
            seen.push(shapes);
        }
    }

    #[test]
    fn diode_symbol_is_a_triangle_and_bar() {
        assert_eq!(SymbolKind::of("primitive:diode"), SymbolKind::Diode);
        assert_eq!(SymbolKind::Diode.label(), "diode");

        let rect = Rect::new(0.0, 0.0, INSTANCE_WIDTH, INSTANCE_HEIGHT);
        let center_x = rect.x + rect.width / 2.0;
        let center_y = rect.y + rect.height / 2.0;
        let left_x = rect.x + 8.0;
        let right_x = rect.right() - 8.0;
        let shapes = symbol_shapes(SymbolKind::Diode, rect);
        // Anode lead into the triangle base, two slanted sides to the
        // apex, the cathode bar through the apex, and the cathode lead.
        for expected in [
            SymbolShape::Line {
                from: Point::new(left_x, center_y),
                to: Point::new(center_x - 12.0, center_y),
            },
            SymbolShape::Line {
                from: Point::new(center_x - 12.0, center_y - 12.0),
                to: Point::new(center_x - 12.0, center_y + 12.0),
            },
            SymbolShape::Line {
                from: Point::new(center_x - 12.0, center_y - 12.0),
                to: Point::new(center_x + 10.0, center_y),
            },
            SymbolShape::Line {
                from: Point::new(center_x - 12.0, center_y + 12.0),
                to: Point::new(center_x + 10.0, center_y),
            },
            SymbolShape::Line {
                from: Point::new(center_x + 10.0, center_y - 12.0),
                to: Point::new(center_x + 10.0, center_y + 12.0),
            },
            SymbolShape::Line {
                from: Point::new(center_x + 10.0, center_y),
                to: Point::new(right_x, center_y),
            },
        ] {
            assert!(shapes.contains(&expected), "missing {expected:?}");
        }
        for kind in [
            SymbolKind::Resistor,
            SymbolKind::Capacitor,
            SymbolKind::VoltageSource,
            SymbolKind::CurrentSource,
            SymbolKind::Mosfet,
            SymbolKind::Subcircuit,
        ] {
            assert_ne!(shapes, symbol_shapes(kind, rect), "{kind:?}");
        }

        // A placed diode primitive classifies as the diode glyph with
        // its two pins on the left/right box edges.
        let diode = Instance::primitive(
            "D1",
            DeviceKind::Diode,
            vec!["out".to_string(), "0".to_string()],
            "diode",
        )
        .expect("D1");
        let schematic = Schematic::new("diode")
            .expect("schematic")
            .with_instance(diode)
            .expect("add D1");
        let scene = SchematicScene::layout(&schematic);
        let instance = scene.instance("D1").expect("D1");
        assert_eq!(instance.symbol(), SymbolKind::Diode);
        assert_eq!(
            instance.symbol_shapes(),
            symbol_shapes(SymbolKind::Diode, instance.rect())
        );
        assert_eq!(instance.pins().len(), 2);
        assert_eq!(instance.pins()[0].side(), PinSide::Left);
        assert_eq!(instance.pins()[1].side(), PinSide::Right);
    }

    #[test]
    fn current_source_symbol_mirrors_voltage_source_with_an_arrow() {
        let rect = Rect::new(0.0, 0.0, INSTANCE_WIDTH, INSTANCE_HEIGHT);
        let voltage = symbol_shapes(SymbolKind::VoltageSource, rect);
        let current = symbol_shapes(SymbolKind::CurrentSource, rect);

        // Same leads and circle geometry as the voltage source...
        assert_eq!(current[..3], voltage[..3]);
        assert!(matches!(
            current[1],
            SymbolShape::Circle { radius, .. } if radius == 16.0
        ));
        // ...but a direction arrow instead of the +/− marks.
        let center_x = rect.x + rect.width / 2.0;
        let center_y = rect.y + rect.height / 2.0;
        assert!(current.contains(&SymbolShape::Line {
            from: Point::new(center_x - 9.0, center_y),
            to: Point::new(center_x + 8.0, center_y),
        }));
        assert!(current.contains(&SymbolShape::Line {
            from: Point::new(center_x + 8.0, center_y),
            to: Point::new(center_x + 2.0, center_y - 5.0),
        }));
        for mark in &voltage[3..] {
            assert!(!current.contains(mark), "voltage mark {mark:?} redrawn");
        }
        assert_ne!(current, voltage);

        // Pins sit on the same sides as the two-terminal voltage source's.
        let voltage_source = Instance::primitive(
            "V1",
            DeviceKind::VoltageSource,
            vec!["vdd".to_string(), "0".to_string()],
            "1.8",
        )
        .expect("V1");
        let current_source = Instance::primitive(
            "I1",
            DeviceKind::CurrentSource,
            vec!["out".to_string(), "0".to_string()],
            "1m",
        )
        .expect("I1");
        let schematic = Schematic::new("sources")
            .expect("schematic")
            .with_instance(voltage_source)
            .expect("add V1")
            .with_instance(current_source)
            .expect("add I1");
        let scene = SchematicScene::layout(&schematic);
        for (name, kind) in [
            ("V1", SymbolKind::VoltageSource),
            ("I1", SymbolKind::CurrentSource),
        ] {
            let instance = scene.instance(name).expect(name);
            assert_eq!(instance.symbol(), kind, "{name}");
            assert_eq!(instance.pins().len(), 2, "{name}");
            assert_eq!(instance.pins()[0].side(), PinSide::Left, "{name} pin 0");
            assert_eq!(instance.pins()[1].side(), PinSide::Right, "{name} pin 1");
            assert_eq!(instance.pins()[0].position().x, instance.rect().x, "{name}");
            assert_eq!(
                instance.pins()[1].position().x,
                instance.rect().right(),
                "{name}"
            );
            assert_eq!(
                instance.pins()[0].position().y,
                instance.pins()[1].position().y,
                "{name}"
            );
        }
        assert_eq!(
            scene.instance("I1").expect("I1").pins()[0].terminal(),
            "out"
        );
        assert_eq!(scene.instance("I1").expect("I1").pins()[1].terminal(), "0");
    }

    /// Stored symbol on a 640x288 extent (a filled rect, a circle, and
    /// an axis-aligned line) with pins A/Y inside it. Scaled into the
    /// 160x72 first grid slot the uniform scale is exactly 0.25 with
    /// no inset, so every mapped coordinate below is exact.
    fn stored_inv_symbol() -> StoredSymbol {
        StoredSymbol::new("buscell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, -100), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_shape(StoredShape::Rect {
                a: (-100, -100),
                b: (540, 188),
                filled: true,
            })
            .expect("rect")
            .with_shape(StoredShape::Circle {
                center: (220, 44),
                radius: 64,
            })
            .expect("circle")
            .with_shape(StoredShape::Line {
                a: (0, 0),
                b: (440, 0),
            })
            .expect("line")
    }

    fn stored_inv_schematic() -> Schematic {
        bus_schematic("stored", vec![subcircuit("X1", &["a", "y"])])
    }

    /// Every terminal point of `instance` is the `to` end of some
    /// drawn line: the pin connector endpoint equals the terminal
    /// point wires attach to.
    fn assert_pin_connectors_end_at_terminals(instance: &SceneInstance) {
        let shapes = instance.symbol_shapes();
        for pin in instance.pins() {
            assert!(
                shapes.iter().any(|shape| matches!(
                    shape,
                    SymbolShape::Line { to, .. } if *to == pin.position()
                )),
                "pin {} terminal {:?} has no connector ending on it: {shapes:?}",
                pin.index(),
                pin.position(),
            );
        }
    }

    #[test]
    fn bound_stored_symbol_replaces_glyph_at_scaled_coords() {
        let schematic = stored_inv_schematic();
        let bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert!(instance.uses_stored_symbol());
        let shapes = instance.symbol_shapes();
        // The filled rect maps onto the whole instance box and the
        // circle scales by the same 0.25.
        assert_eq!(
            shapes[0],
            SymbolShape::Rect {
                rect: Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT),
                filled: true,
            }
        );
        assert!(shapes.contains(&SymbolShape::Circle {
            center: Point::new(MARGIN + 80.0, MARGIN + 36.0),
            radius: 16.0,
        }));
        // Pin A body: anchor (49,46) to endpoint (74,46) in canvas
        // coordinates (box origin (24,24), scale 0.25, y flipped).
        assert!(shapes.contains(&SymbolShape::Line {
            from: Point::new(MARGIN + 25.0, MARGIN + 22.0),
            to: Point::new(MARGIN + 50.0, MARGIN + 22.0),
        }));
        assert_pin_connectors_end_at_terminals(instance);
        assert_ne!(
            shapes,
            symbol_shapes(SymbolKind::Subcircuit, instance.rect())
        );

        // No bound entry renders the instance-aware subcircuit glyph with named port pins.
        let unbound = SchematicScene::layout(&schematic);
        let unbound_instance = unbound.instance("X1").expect("X1 unbound");
        assert!(!unbound_instance.uses_stored_symbol());
        assert_eq!(
            unbound_instance.symbol_shapes(),
            symbol_shapes_for_instance(
                SymbolKind::Subcircuit,
                unbound_instance.rect(),
                unbound_instance.model(),
                unbound_instance.pins(),
            )
        );
        assert_eq!(
            SchematicScene::layout_with_bound_symbols(
                &schematic,
                &BTreeMap::new(),
                &BTreeMap::new(),
            ),
            unbound
        );
    }

    #[test]
    fn bound_primitive_symbol_replaces_glyph_and_connects() {
        // The bound map is the caller's proof (the workbench binds a
        // primitive against its PDK device); here the fixture is the
        // entry that proof produces for a two-terminal resistor.
        let schematic = Schematic::new("primstored")
            .expect("schematic")
            .with_instance(resistor("R1", &["in", "out"]))
            .expect("add R1");
        let symbol = StoredSymbol::new("res")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("p", PinDirection::Passive, (0, 100), 100, PinShape::Line)
                    .expect("p"),
            )
            .expect("add p")
            .with_pin(
                SymbolPin::new("n", PinDirection::Passive, (400, -100), 100, PinShape::Line)
                    .expect("n"),
            )
            .expect("add n")
            .with_shape(StoredShape::Rect {
                a: (-100, -100),
                b: (540, 188),
                filled: false,
            })
            .expect("rect");
        let bound = BTreeMap::from([("R1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("R1").expect("R1");
        assert!(instance.uses_stored_symbol());
        assert_eq!(
            instance.symbol_shapes()[0],
            SymbolShape::Rect {
                rect: instance.rect(),
                filled: false,
            }
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn unrenderable_bound_symbols_fall_back_to_the_glyph() {
        // Only pin-count mismatch and degenerate extent fall back
        // as a whole instance now: a diagonal line renders as a
        // segment and a text graphic renders as a text shape (see
        // `diagonal_line_stored_symbol_renders_segment_without_glyph`
        // and `text_graphic_renders_at_mapped_position_with_rect`
        // below; a text-only symbol renders its text, see
        // `text_only_stored_symbol_renders_its_text_without_glyph`).
        let schematic = stored_inv_schematic();
        let baseline = SchematicScene::layout(&schematic);
        let baseline_x1 = baseline.instance("X1").expect("X1 baseline");
        let glyph = symbol_shapes_for_instance(
            SymbolKind::Subcircuit,
            baseline_x1.rect(),
            baseline_x1.model(),
            baseline_x1.pins(),
        );
        let degenerate = StoredSymbol::new("buscell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 0), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, 0), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_shape(StoredShape::Rect {
                a: (-100, 0),
                b: (540, 0),
                filled: true,
            })
            .expect("rect");
        let wrong_pin_count = StoredSymbol::new("buscell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, -100), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_pin(
                SymbolPin::new("B", PinDirection::Input, (0, 0), 100, PinShape::Line).expect("B"),
            )
            .expect("add B")
            .with_shape(StoredShape::Rect {
                a: (-100, -100),
                b: (540, 188),
                filled: true,
            })
            .expect("rect");
        for (label, symbol) in [
            ("degenerate extent", degenerate),
            ("pin-count mismatch", wrong_pin_count),
        ] {
            let bound = BTreeMap::from([("X1".to_string(), symbol)]);
            let scene =
                SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
            let instance = scene.instance("X1").expect("X1");
            assert!(
                !instance.uses_stored_symbol(),
                "{label}: expected glyph fallback"
            );
            assert_eq!(instance.symbol_shapes(), glyph, "{label}");
        }
    }

    #[test]
    fn bound_stored_symbol_connectors_follow_rotated_terminals() {
        // The stored body shapes rotate with the orientation
        // around the box centre (the full-image rect therefore
        // becomes a 72x160 rect centred on the same centre below),
        // while pin anchors rotate as before — the stored
        // connectors must still end exactly on the rotated
        // terminal points. The hardcoded glyphs keep their
        // unrotated shapes (see
        // `orientation_keeps_device_symbol_classification_and_shapes`).
        let schematic = stored_inv_schematic()
            .with_orientation("X1", Orientation::R90)
            .expect("orientation X1");
        let bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert_eq!(instance.orientation(), Orientation::R90);
        assert!(instance.uses_stored_symbol());
        assert_eq!(
            instance.symbol_shapes()[0],
            SymbolShape::Rect {
                rect: Rect::new(
                    MARGIN + 44.0,
                    MARGIN - 44.0,
                    INSTANCE_HEIGHT,
                    INSTANCE_WIDTH,
                ),
                filled: true,
            }
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn diagonal_line_stored_symbol_renders_segment_without_glyph() {
        // The diagonal (0,0)-(100,100) lies inside the fixture
        // extent, so the 0.25 scale is unchanged: it maps to
        // (49,71)-(74,46) in canvas coordinates (see
        // `stored_inv_symbol`).
        let schematic = stored_inv_schematic();
        let symbol = stored_inv_symbol()
            .with_shape(StoredShape::Line {
                a: (0, 0),
                b: (100, 100),
            })
            .expect("diagonal");
        let bound = BTreeMap::from([("X1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert!(instance.uses_stored_symbol());
        let shapes = instance.symbol_shapes();
        assert!(
            shapes.contains(&SymbolShape::Line {
                from: Point::new(MARGIN + 25.0, MARGIN + 47.0),
                to: Point::new(MARGIN + 50.0, MARGIN + 22.0),
            }),
            "diagonal segment missing: {shapes:?}"
        );
        assert_ne!(
            shapes,
            symbol_shapes(SymbolKind::Subcircuit, instance.rect())
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn text_graphic_renders_at_mapped_position_with_rect() {
        // R0: the stored text at (0,0) maps through the same
        // 0.25 scale / y-flip as the rect and line (see
        // `stored_inv_symbol`): (49,71) in canvas coordinates.
        // The mixed symbol renders the plain symbol's shapes plus
        // this text shape, in drawing order after the line.
        let schematic = stored_inv_schematic();
        let plain_bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
        let plain =
            SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &plain_bound);
        let with_text = stored_inv_symbol()
            .with_shape(StoredShape::Text {
                position: (0, 0),
                text: "hi".to_string(),
            })
            .expect("text");
        let bound = BTreeMap::from([("X1".to_string(), with_text)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert!(instance.uses_stored_symbol());
        let shapes = instance.symbol_shapes();
        assert_eq!(
            shapes[0],
            SymbolShape::Rect {
                rect: Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT),
                filled: true,
            },
            "mixed symbol still paints its rect: {shapes:?}"
        );
        assert!(
            shapes.contains(&SymbolShape::Text {
                position: Point::new(MARGIN + 25.0, MARGIN + 47.0),
                text: "hi".to_string(),
            }),
            "mapped text shape missing: {shapes:?}"
        );
        let without_text: Vec<SymbolShape> = shapes
            .iter()
            .filter(|shape| !matches!(shape, SymbolShape::Text { .. }))
            .cloned()
            .collect();
        assert_eq!(
            without_text,
            plain.instance("X1").expect("X1 plain").symbol_shapes(),
            "text must only add its own shape, in drawing order"
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn rotated_text_position_follows_the_body_rotation_r90() {
        // Hand-computed (not via `orient_point`): the unrotated
        // mapped position of stored (0,0) is (49,71) (see the R0
        // test above); the box centre is (104,60), so the offset
        // is (-55,+11). R90 maps an offset (dx,dy) to (dy,-dx) =
        // (+11,+55), giving (115,115) = (MARGIN+91, MARGIN+91).
        let schematic = stored_inv_schematic()
            .with_orientation("X1", Orientation::R90)
            .expect("orientation X1");
        let with_text = stored_inv_symbol()
            .with_shape(StoredShape::Text {
                position: (0, 0),
                text: "hi".to_string(),
            })
            .expect("text");
        let bound = BTreeMap::from([("X1".to_string(), with_text)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert!(instance.uses_stored_symbol());
        assert!(
            instance.symbol_shapes().contains(&SymbolShape::Text {
                position: Point::new(MARGIN + 91.0, MARGIN + 91.0),
                text: "hi".to_string(),
            }),
            "R90-rotated text position missing: {:?}",
            instance.symbol_shapes()
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn empty_text_graphic_is_rejected_by_the_stored_format() {
        // The stored format rejects an empty text string when the
        // shape is added, so no scene can ever receive one through
        // a validated symbol; `stored_symbol_shapes` additionally
        // skips (and does not count) an empty string defensively.
        let error = stored_inv_symbol()
            .with_shape(StoredShape::Text {
                position: (0, 0),
                text: String::new(),
            })
            .expect_err("empty text must be rejected");
        assert!(error.0.contains("empty"), "{error:?}");
    }

    #[test]
    fn text_only_stored_symbol_renders_its_text_without_glyph() {
        // A non-empty text graphic is itself renderable, so a
        // text-only symbol paints its stored text (plus the pin
        // bodies/connectors) instead of the hardcoded glyph.
        // Hand-computed mapping: pins/endpoints and the text point
        // give bounds (0,-100)..(500,100), span 500x200, uniform
        // scale 0.32 into the 160x72 box, insets (24,28); stored
        // (0,0) therefore maps to (24, 28+100*0.32) = (24,60) =
        // (MARGIN, MARGIN+36).
        let schematic = stored_inv_schematic();
        let symbol = StoredSymbol::new("buscell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, -100), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_shape(StoredShape::Text {
                position: (0, 0),
                text: "hi".to_string(),
            })
            .expect("text");
        let bound = BTreeMap::from([("X1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let instance = scene.instance("X1").expect("X1");
        assert!(instance.uses_stored_symbol());
        assert_eq!(
            instance.symbol_shapes()[0],
            SymbolShape::Text {
                position: Point::new(MARGIN, MARGIN + 36.0),
                text: "hi".to_string(),
            },
            "text-only symbol must paint its stored text first: {:?}",
            instance.symbol_shapes()
        );
        assert_ne!(
            instance.symbol_shapes(),
            symbol_shapes(SymbolKind::Subcircuit, instance.rect())
        );
        assert_pin_connectors_end_at_terminals(instance);
    }

    #[test]
    fn rotated_stored_body_shapes_have_rotated_endpoints() {
        // Unrotated fixture shapes (canvas, box origin (24,24),
        // scale 0.25): the body line (49,71)-(159,71), pin A body
        // (49,46)-(74,46), pin Y body (149,96)-(174,96), full-box
        // rect. Centre is (104,60). Expected endpoints below are
        // those points rotated around the centre by each
        // orientation (R90 (dy,-dx), R180 (-dx,-dy), MX (-dx,dy)),
        // computed by hand, not via `orient_point`.
        let cases: [(Orientation, Rect, SymbolShape, SymbolShape, SymbolShape); 3] = [
            (
                Orientation::R90,
                Rect::new(
                    MARGIN + 44.0,
                    MARGIN - 44.0,
                    INSTANCE_HEIGHT,
                    INSTANCE_WIDTH,
                ),
                SymbolShape::Line {
                    from: Point::new(MARGIN + 91.0, MARGIN + 91.0),
                    to: Point::new(MARGIN + 91.0, MARGIN - 19.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 66.0, MARGIN + 91.0),
                    to: Point::new(MARGIN + 66.0, MARGIN + 66.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 116.0, MARGIN - 9.0),
                    to: Point::new(MARGIN + 116.0, MARGIN - 34.0),
                },
            ),
            (
                Orientation::R180,
                Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT),
                SymbolShape::Line {
                    from: Point::new(MARGIN + 135.0, MARGIN + 25.0),
                    to: Point::new(MARGIN + 25.0, MARGIN + 25.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 135.0, MARGIN + 50.0),
                    to: Point::new(MARGIN + 110.0, MARGIN + 50.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 35.0, MARGIN + 0.0),
                    to: Point::new(MARGIN + 10.0, MARGIN + 0.0),
                },
            ),
            (
                Orientation::MX,
                Rect::new(MARGIN, MARGIN, INSTANCE_WIDTH, INSTANCE_HEIGHT),
                SymbolShape::Line {
                    from: Point::new(MARGIN + 135.0, MARGIN + 47.0),
                    to: Point::new(MARGIN + 25.0, MARGIN + 47.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 135.0, MARGIN + 22.0),
                    to: Point::new(MARGIN + 110.0, MARGIN + 22.0),
                },
                SymbolShape::Line {
                    from: Point::new(MARGIN + 35.0, MARGIN + 72.0),
                    to: Point::new(MARGIN + 10.0, MARGIN + 72.0),
                },
            ),
        ];
        for (orientation, rect, body_line, pin_a_body, pin_y_body) in cases {
            let schematic = stored_inv_schematic()
                .with_orientation("X1", orientation)
                .expect("orientation X1");
            let bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
            let scene =
                SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
            let instance = scene.instance("X1").expect("X1");
            assert!(instance.uses_stored_symbol(), "{orientation}");
            let shapes = instance.symbol_shapes();
            assert_eq!(
                shapes[0],
                SymbolShape::Rect { rect, filled: true },
                "{orientation} background rect"
            );
            assert!(
                shapes.contains(&body_line),
                "{orientation} body line {body_line:?} missing: {shapes:?}"
            );
            assert!(
                shapes.contains(&pin_a_body),
                "{orientation} pin A body {pin_a_body:?} missing: {shapes:?}"
            );
            assert!(
                shapes.contains(&pin_y_body),
                "{orientation} pin Y body {pin_y_body:?} missing: {shapes:?}"
            );
            assert_pin_connectors_end_at_terminals(instance);
        }

        // R0 stays byte-identical to the unrotated mapping (also
        // covered by `bound_stored_symbol_replaces_glyph_at_scaled_coords`).
        let schematic = stored_inv_schematic()
            .with_orientation("X1", Orientation::R0)
            .expect("orientation X1");
        let bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
        let rotated_r0 =
            SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let plain_bound = BTreeMap::from([("X1".to_string(), stored_inv_symbol())]);
        let plain = SchematicScene::layout_with_bound_symbols(
            &stored_inv_schematic(),
            &BTreeMap::new(),
            &plain_bound,
        );
        assert_eq!(rotated_r0, plain);
    }

    fn cmos_inverter_fixture() -> Schematic {
        let vdd = Instance::primitive(
            "VDD",
            DeviceKind::VoltageSource,
            vec!["vdd".into(), "0".into()],
            "1.8",
        )
        .expect("VDD");
        let vin = Instance::primitive(
            "VIN",
            DeviceKind::VoltageSource,
            vec!["in".into(), "0".into()],
            "0.9",
        )
        .expect("VIN");
        let mp = Instance::primitive(
            "MP",
            DeviceKind::Mosfet,
            vec!["out".into(), "in".into(), "vdd".into(), "vdd".into()],
            "pmos",
        )
        .expect("MP");
        let mn = Instance::primitive(
            "MN",
            DeviceKind::Mosfet,
            vec!["out".into(), "in".into(), "0".into(), "0".into()],
            "nmos",
        )
        .expect("MN");
        let cl = Instance::primitive(
            "CL",
            DeviceKind::Capacitor,
            vec!["out".into(), "0".into()],
            "10f",
        )
        .expect("CL");
        Schematic::new("cmos_inv")
            .expect("schematic")
            .with_instance(vdd)
            .expect("add VDD")
            .with_instance(vin)
            .expect("add VIN")
            .with_instance(mp)
            .expect("add MP")
            .with_instance(mn)
            .expect("add MN")
            .with_instance(cl)
            .expect("add CL")
    }

    #[test]
    fn topological_signal_flow_orders_sources_stages_and_loads() {
        let scene = SchematicScene::layout(&cmos_inverter_fixture());
        let vdd = scene.instance("VDD").expect("VDD");
        let vin = scene.instance("VIN").expect("VIN");
        let mn = scene.instance("MN").expect("MN");
        let mp = scene.instance("MP").expect("MP");
        let cl = scene.instance("CL").expect("CL");

        // Sources occupy leftmost column 0 sorted alphabetically [VDD, VIN].
        assert_eq!(vdd.rect().x, MARGIN);
        assert_eq!(vin.rect().x, MARGIN);
        assert!(vdd.rect().y < vin.rect().y);

        // MOSFET stage sits in middle column 1 sorted alphabetically [MN, MP].
        let stage_x = MARGIN + INSTANCE_WIDTH + SIGNAL_COLUMN_GAP;
        assert_eq!(mn.rect().x, stage_x);
        assert_eq!(mp.rect().x, stage_x);
        assert!(mn.rect().y < mp.rect().y);

        // Output capacitor load sits on rightmost column 2.
        let load_x = MARGIN + 2.0 * (INSTANCE_WIDTH + SIGNAL_COLUMN_GAP);
        assert_eq!(cl.rect().x, load_x);
    }

    #[test]
    fn upgraded_symbols_show_pmos_bubble_resistor_zigzag_and_subcircuit_ports() {
        let scene = SchematicScene::layout(&cmos_inverter_fixture());
        let mp_shapes = scene.instance("MP").expect("MP").symbol_shapes();
        let mn_shapes = scene.instance("MN").expect("MN").symbol_shapes();

        assert!(
            mp_shapes.iter().any(
                |s| matches!(s, SymbolShape::Circle { radius, .. } if (*radius - 4.0).abs() < 0.01)
            ),
            "PMOS must render a gate inversion bubble: {mp_shapes:?}"
        );
        assert!(
            !mn_shapes
                .iter()
                .any(|s| matches!(s, SymbolShape::Circle { .. })),
            "NMOS must not render a gate inversion bubble: {mn_shapes:?}"
        );

        let r_shapes = symbol_shapes(
            SymbolKind::Resistor,
            Rect::new(0.0, 0.0, INSTANCE_WIDTH, INSTANCE_HEIGHT),
        );
        let diagonal_lines = r_shapes
            .iter()
            .filter(
                |s| matches!(s, SymbolShape::Line { from, to } if from.x != to.x && from.y != to.y),
            )
            .count();
        assert!(
            diagonal_lines >= 6,
            "Resistor symbol must draw an IEEE zigzag polyline, got {r_shapes:?}"
        );

        let subckt = Instance::subcircuit(
            "U1",
            "nand2",
            vec!["A".into(), "B".into(), "Y".into(), "vdd".into()],
        )
        .expect("subckt");
        let sch = Schematic::new("sub")
            .expect("sch")
            .with_instance(subckt)
            .expect("add U1");
        let sub_scene = SchematicScene::layout(&sch);
        let u1_shapes = sub_scene.instance("U1").expect("U1").symbol_shapes();
        let port_texts: Vec<&str> = u1_shapes
            .iter()
            .filter_map(|s| match s {
                SymbolShape::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(port_texts, ["A", "B", "Y", "vdd"]);
        assert!(
            u1_shapes
                .iter()
                .any(|s| matches!(s, SymbolShape::Rect { .. }))
        );
    }

    #[test]
    fn annotated_cmos_inverter_has_zero_label_or_op_annotation_overlaps() {
        let base = SchematicScene::layout(&cmos_inverter_fixture());
        let voltages = BTreeMap::from([
            ("0".to_string(), 0.0),
            ("vdd".to_string(), 1.8),
            ("in".to_string(), 0.9),
            ("out".to_string(), 0.897),
        ]);
        let annotated = base.with_net_voltages(&voltages);

        assert!(
            !annotated.has_label_overlaps(),
            "annotated CMOS inverter must have zero label overlaps"
        );
        let mut all_rects: Vec<Rect> = Vec::new();
        for inst in annotated.instances() {
            let name_r = inst.name_label_rect();
            assert!(!inst.rect().overlaps(&name_r));
            assert!(name_r.bottom() <= inst.rect().y);
            all_rects.push(name_r);
            if let Some(model_r) = inst.model_label_rect() {
                assert!(!inst.rect().overlaps(&model_r));
                assert!(model_r.y >= inst.rect().bottom());
                all_rects.push(model_r);
            }
            for (_, ann_r) in inst.annotation_rects() {
                assert!(!inst.rect().overlaps(&ann_r));
                all_rects.push(ann_r);
            }
        }
        for (i, a) in all_rects.iter().enumerate() {
            for b in &all_rects[i + 1..] {
                assert!(!a.overlaps(b), "label overlap: {a:?} vs {b:?}");
            }
        }
    }

    #[test]
    fn full_adder_9nand_routes_in_flow_order_without_overlapping_trunks() {
        let mut sch = Schematic::new("fa9")
            .expect("sch")
            .with_instance(
                Instance::primitive(
                    "VA",
                    DeviceKind::VoltageSource,
                    vec!["a".into(), "0".into()],
                    "1.8",
                )
                .expect("VA"),
            )
            .expect("add VA")
            .with_instance(
                Instance::primitive(
                    "VB",
                    DeviceKind::VoltageSource,
                    vec!["b".into(), "0".into()],
                    "1.8",
                )
                .expect("VB"),
            )
            .expect("add VB")
            .with_instance(
                Instance::primitive(
                    "VC",
                    DeviceKind::VoltageSource,
                    vec!["cin".into(), "0".into()],
                    "0",
                )
                .expect("VC"),
            )
            .expect("add VC");

        let nands = [
            ("X1", vec!["a", "b", "n1"]),
            ("X2", vec!["a", "n1", "n2"]),
            ("X3", vec!["b", "n1", "n3"]),
            ("X4", vec!["n2", "n3", "s1"]),
            ("X5", vec!["s1", "cin", "n5"]),
            ("X6", vec!["s1", "n5", "n6"]),
            ("X7", vec!["n5", "cin", "n7"]),
            ("X8", vec!["n6", "n7", "sum"]),
            ("X9", vec!["n1", "n5", "cout"]),
        ];
        for (name, terms) in nands {
            sch = sch
                .with_instance(
                    Instance::subcircuit(
                        name,
                        "nand2",
                        terms.into_iter().map(String::from).collect(),
                    )
                    .expect(name),
                )
                .expect("add nand");
        }
        sch = sch
            .with_instance(
                Instance::primitive(
                    "COUT",
                    DeviceKind::Capacitor,
                    vec!["cout".into(), "0".into()],
                    "5f",
                )
                .expect("COUT"),
            )
            .expect("add COUT")
            .with_instance(
                Instance::primitive(
                    "CSUM",
                    DeviceKind::Capacitor,
                    vec!["sum".into(), "0".into()],
                    "5f",
                )
                .expect("CSUM"),
            )
            .expect("add CSUM");

        let scene = SchematicScene::layout(&sch);
        assert!(
            scene.instance("X1").expect("X1").rect().x < scene.instance("X2").expect("X2").rect().x
        );
        assert!(
            scene.instance("X2").expect("X2").rect().x < scene.instance("X4").expect("X4").rect().x
        );
        assert!(
            scene.instance("X4").expect("X4").rect().x < scene.instance("X8").expect("X8").rect().x
        );
        assert!(
            scene.instance("X8").expect("X8").rect().x
                < scene.instance("CSUM").expect("CSUM").rect().x
        );

        // Verify no two distinct nets' vertical trunk segments overlap on the same x & y-interval.
        let vertical_trunks: Vec<(&str, f32, f32, f32)> = scene
            .wires()
            .iter()
            .filter(|w| w.vertical())
            .map(|w| {
                let (y0, y1) = (w.from().y.min(w.to().y), w.from().y.max(w.to().y));
                (w.net(), w.from().x, y0, y1)
            })
            .collect();
        for (i, (n1, x1, a0, a1)) in vertical_trunks.iter().enumerate() {
            for (n2, x2, b0, b1) in &vertical_trunks[i + 1..] {
                if n1 != n2 && (*x1 - *x2).abs() < 1.0 {
                    assert!(
                        *a1 <= *b0 || *b1 <= *a0,
                        "vertical trunks of '{n1}' ({x1},{a0}..{a1}) and '{n2}' ({x2},{b0}..{b1}) overlap"
                    );
                }
            }
        }
    }
}
