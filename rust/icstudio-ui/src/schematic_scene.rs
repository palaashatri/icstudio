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
//! like instance positions. There is no wire/label selection model: wires
//! and labels only take the cross-probe/highlight colouring the workbench
//! derives from their net name.

use std::collections::BTreeMap;

use icstudio_schematic::{PinRef, SCHEMATIC_GRID, Schematic, Wire};

/// Width of one instance box in canvas units.
pub const INSTANCE_WIDTH: f32 = 160.0;
/// Height of one instance box in canvas units.
pub const INSTANCE_HEIGHT: f32 = 72.0;
/// Horizontal and vertical gap between instance boxes.
pub const INSTANCE_GAP: f32 = 32.0;
/// Left and top margin before the first instance box.
pub const MARGIN: f32 = 24.0;
/// Instances per layout row.
pub const COLUMNS: usize = 3;
/// Radius of a terminal pin dot.
pub const PIN_RADIUS: f32 = 4.0;
/// Decimal places kept by a canvas voltage annotation.
pub const ANNOTATION_DECIMALS: usize = 3;
/// Clearance kept between a bus lane and an instance box edge.
const LANE_CLEARANCE: f32 = 8.0;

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

/// Which box edge a terminal pin sits on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSide {
    /// Left edge of the instance box.
    Left,
    /// Right edge of the instance box.
    Right,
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
    /// Four-terminal MOSFET.
    Mosfet,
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
            "primitive:mosfet" => SymbolKind::Mosfet,
            _ => SymbolKind::Subcircuit,
        }
    }

    /// Visible name of the device class.
    pub fn label(self) -> &'static str {
        match self {
            SymbolKind::Resistor => "resistor",
            SymbolKind::Capacitor => "capacitor",
            SymbolKind::VoltageSource => "voltage source",
            SymbolKind::Mosfet => "MOSFET",
            SymbolKind::Subcircuit => "subcircuit",
        }
    }
}

/// One axis-aligned paint primitive of a device symbol.
#[derive(Debug, Clone, PartialEq)]
pub enum SymbolShape {
    /// Horizontal or vertical stroke.
    Line {
        /// Stroke start.
        from: Point,
        /// Stroke end.
        to: Point,
    },
    /// Axis-aligned outline.
    Rect {
        /// Outline rectangle.
        rect: Rect,
    },
    /// Circle, painted as its bounding box.
    Circle {
        /// Centre.
        center: Point,
        /// Radius.
        radius: f32,
    },
}

/// Symbol geometry of one device class inside an instance box.
///
/// Everything is axis-aligned so both the gpui canvas (divs) and the draw-list
/// golden can paint the same shapes. The text label occupies the top of the
/// box, so the symbol body sits in the lower half.
pub fn symbol_shapes(kind: SymbolKind, rect: Rect) -> Vec<SymbolShape> {
    let center_x = rect.x + rect.width / 2.0;
    let center_y = rect.y + rect.height * 0.66;
    let lead = rect.width / 2.0 - 12.0;
    let line = |from: Point, to: Point| SymbolShape::Line { from, to };
    let point = |x: f32, y: f32| Point::new(x, y);
    match kind {
        SymbolKind::Resistor => vec![
            line(
                point(center_x - lead, center_y),
                point(center_x - 15.0, center_y),
            ),
            SymbolShape::Rect {
                rect: Rect::new(center_x - 15.0, center_y - 8.0, 30.0, 16.0),
            },
            line(
                point(center_x + 15.0, center_y),
                point(center_x + lead, center_y),
            ),
        ],
        SymbolKind::Capacitor => vec![
            line(
                point(center_x - lead, center_y),
                point(center_x - 6.0, center_y),
            ),
            line(
                point(center_x - 6.0, center_y - 10.0),
                point(center_x - 6.0, center_y + 10.0),
            ),
            line(
                point(center_x + 6.0, center_y - 10.0),
                point(center_x + 6.0, center_y + 10.0),
            ),
            line(
                point(center_x + 6.0, center_y),
                point(center_x + lead, center_y),
            ),
        ],
        SymbolKind::VoltageSource => vec![
            line(
                point(center_x - lead, center_y),
                point(center_x - 14.0, center_y),
            ),
            SymbolShape::Circle {
                center: point(center_x, center_y),
                radius: 14.0,
            },
            line(
                point(center_x + 14.0, center_y),
                point(center_x + lead, center_y),
            ),
            // Plus and minus marks inside the circle.
            line(
                point(center_x - 6.0, center_y - 4.0),
                point(center_x - 2.0, center_y - 4.0),
            ),
            line(
                point(center_x - 4.0, center_y - 6.0),
                point(center_x - 4.0, center_y - 2.0),
            ),
            line(
                point(center_x + 2.0, center_y + 4.0),
                point(center_x + 6.0, center_y + 4.0),
            ),
        ],
        SymbolKind::Mosfet => vec![
            // Gate lead and gate bar.
            line(
                point(center_x - lead, center_y),
                point(center_x - 12.0, center_y),
            ),
            line(
                point(center_x - 12.0, center_y - 10.0),
                point(center_x - 12.0, center_y + 10.0),
            ),
            // Channel bar.
            line(
                point(center_x - 6.0, center_y - 12.0),
                point(center_x - 6.0, center_y + 12.0),
            ),
            // Drain, gate-adjacent body, and source stubs.
            line(
                point(center_x - 6.0, center_y - 8.0),
                point(center_x + 30.0, center_y - 8.0),
            ),
            line(
                point(center_x - 6.0, center_y),
                point(center_x + 30.0, center_y),
            ),
            line(
                point(center_x - 6.0, center_y + 8.0),
                point(center_x + 30.0, center_y + 8.0),
            ),
        ],
        SymbolKind::Subcircuit => vec![
            SymbolShape::Rect {
                rect: Rect::new(center_x - 40.0, center_y - 14.0, 80.0, 28.0),
            },
            line(
                point(center_x - lead, center_y),
                point(center_x - 40.0, center_y),
            ),
            line(
                point(center_x + 40.0, center_y),
                point(center_x + lead, center_y),
            ),
        ],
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

    /// Box rectangle.
    pub fn rect(&self) -> Rect {
        self.rect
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

    /// Paint primitives of the device symbol, in box coordinates.
    pub fn symbol_shapes(&self) -> Vec<SymbolShape> {
        symbol_shapes(self.symbol, self.rect)
    }
}

/// One orthogonal wire segment of a routed net.
#[derive(Debug, Clone, PartialEq)]
pub struct WireSegment {
    net: String,
    from: Point,
    to: Point,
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
}

/// One graphical IR wire resolved between its two pin anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneWire {
    from: PinRef,
    to: PinRef,
    points: Vec<Point>,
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

/// A fully laid-out schematic canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SchematicScene {
    name: String,
    instances: Vec<SceneInstance>,
    wires: Vec<WireSegment>,
    graphical_wires: Vec<SceneWire>,
    labels: Vec<SceneLabel>,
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
        let instances = layout_instances(schematic, positions, preview);
        let mut wires = route_nets(&instances);
        let (graphical_wires, warnings) = resolve_graphical_wires(&instances, schematic.wires());
        for wire in &graphical_wires {
            for pair in wire.points.windows(2) {
                wires.push(WireSegment {
                    net: wire.net.clone(),
                    from: pair[0],
                    to: pair[1],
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
        let bounds = scene_bounds(&instances, &wires, &labels);
        SchematicScene {
            name: schematic.name().to_string(),
            instances,
            wires,
            graphical_wires,
            labels,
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

    /// Placed instance boxes in instance-name order.
    pub fn instances(&self) -> &[SceneInstance] {
        &self.instances
    }

    /// Routed wire segments, grouped by net in net-name order, followed
    /// by the segments of the graphical IR wires.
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

    /// Non-fatal scene problems (for example dangling wire endpoints),
    /// in wire order. Empty for a well-formed graphical schematic.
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
        annotated
    }
}

fn layout_instances(
    schematic: &Schematic,
    positions: &BTreeMap<String, Point>,
    preview: Option<(&str, Point)>,
) -> Vec<SceneInstance> {
    // `BTreeMap` iteration is instance-name order, which fixes the grid slots.
    schematic
        .instances()
        .values()
        .enumerate()
        .map(|(slot, instance)| {
            let column = slot % COLUMNS;
            let row = slot / COLUMNS;
            let grid = Rect::new(
                MARGIN + column as f32 * (INSTANCE_WIDTH + INSTANCE_GAP),
                MARGIN + row as f32 * (INSTANCE_HEIGHT + INSTANCE_GAP),
                INSTANCE_WIDTH,
                INSTANCE_HEIGHT,
            );
            // Precedence: drag preview, then IR position, then the sidecar,
            // then the grid slot.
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
                        .unwrap_or(grid),
                },
            };
            let master = instance.master().text();
            SceneInstance {
                name: instance.name().to_string(),
                symbol: SymbolKind::of(&master),
                master,
                model: instance.model_or_value().to_string(),
                rect,
                pins: layout_pins(instance.terminals(), rect),
                parameters: instance.parameters().clone(),
            }
        })
        .collect()
}

/// Distributes pins on the left and right edges: even indices left, odd right,
/// each side evenly spaced by the pin's order on that side.
fn layout_pins(terminals: &[String], rect: Rect) -> Vec<ScenePin> {
    let left_count = terminals.iter().step_by(2).count();
    let right_count = terminals.len() - left_count;

    let mut left_seen = 0;
    let mut right_seen = 0;
    terminals
        .iter()
        .enumerate()
        .map(|(index, terminal)| {
            let (side, slot, count) = if index % 2 == 0 {
                left_seen += 1;
                (PinSide::Left, left_seen, left_count)
            } else {
                right_seen += 1;
                (PinSide::Right, right_seen, right_count)
            };
            let x = match side {
                PinSide::Left => rect.x,
                PinSide::Right => rect.right(),
            };
            let y = rect.y + rect.height * slot as f32 / (count + 1) as f32;
            ScenePin {
                terminal: terminal.clone(),
                index,
                side,
                position: Point::new(x, y),
                annotation: None,
            }
        })
        .collect()
}

/// Routes every net shared by two or more pins; single-pin nets stay unrouted.
fn route_nets(instances: &[SceneInstance]) -> Vec<WireSegment> {
    let mut pins_by_net: BTreeMap<&str, Vec<&ScenePin>> = BTreeMap::new();
    for instance in instances {
        for pin in &instance.pins {
            // An empty terminal is connected only through graphical
            // wires; grouping empties would invent a shared "" net.
            if !pin.terminal.is_empty() {
                pins_by_net.entry(&pin.terminal).or_default().push(pin);
            }
        }
    }

    let shared: Vec<(&str, Vec<&ScenePin>)> = pins_by_net
        .into_iter()
        .filter(|(_, pins)| pins.len() >= 2)
        .collect();

    let mut wires = Vec::new();
    for (lane, (net, pins)) in shared.iter().enumerate() {
        let trunk_x = lane_x(instances, pins, lane);
        let min_y = pins
            .iter()
            .map(|pin| pin.position.y)
            .fold(f32::INFINITY, f32::min);
        let max_y = pins
            .iter()
            .map(|pin| pin.position.y)
            .fold(f32::NEG_INFINITY, f32::max);

        for pin in pins {
            if pin.position.x != trunk_x {
                wires.push(WireSegment {
                    net: (*net).to_string(),
                    from: pin.position,
                    to: Point::new(trunk_x, pin.position.y),
                });
            }
        }
        if min_y != max_y {
            wires.push(WireSegment {
                net: (*net).to_string(),
                from: Point::new(trunk_x, min_y),
                to: Point::new(trunk_x, max_y),
            });
        }
    }
    wires
}

/// Vertical bus lane for one net: the midpoint of its pins, snapped out of any
/// instance box into a free channel, then spread by the net's lane index.
fn lane_x(instances: &[SceneInstance], pins: &[&ScenePin], lane: usize) -> f32 {
    let min_x = pins
        .iter()
        .map(|pin| pin.position.x)
        .fold(f32::INFINITY, f32::min);
    let max_x = pins
        .iter()
        .map(|pin| pin.position.x)
        .fold(f32::NEG_INFINITY, f32::max);
    let midpoint = (min_x + max_x) / 2.0;
    snap_to_channel(instances, midpoint) + lane_offset(lane)
}

/// Deterministic spread so different nets do not share the exact same lane.
fn lane_offset(lane: usize) -> f32 {
    ((lane % 3) as f32 - 1.0) * 5.0
}

/// Moves `x` out of instance boxes and their clearance into the nearest free
/// vertical channel (margin or inter-column gap).
fn snap_to_channel(instances: &[SceneInstance], x: f32) -> f32 {
    let mut columns: Vec<(f32, f32)> = instances
        .iter()
        .map(|instance| (instance.rect.x, instance.rect.right()))
        .collect();
    columns.sort_by(|a, b| a.0.total_cmp(&b.0));
    columns.dedup_by(|a, b| a.0 == b.0);
    if columns.is_empty() {
        return x;
    }

    let mut free = vec![(f32::NEG_INFINITY, columns[0].0 - LANE_CLEARANCE)];
    for pair in columns.windows(2) {
        free.push((pair[0].1 + LANE_CLEARANCE, pair[1].0 - LANE_CLEARANCE));
    }
    free.push((columns[columns.len() - 1].1 + LANE_CLEARANCE, f32::INFINITY));

    if free.iter().any(|(low, high)| x >= *low && x <= *high) {
        return x;
    }

    let mut best = x;
    let mut best_distance = f32::INFINITY;
    for (low, high) in free {
        for bound in [low, high] {
            if bound.is_finite() {
                let distance = (x - bound).abs();
                if distance < best_distance {
                    best_distance = distance;
                    best = bound;
                }
            }
        }
    }
    best
}

/// Resolves graphical IR wires between pin anchors.
///
/// A wire whose endpoint names an unknown instance or an out-of-range pin
/// is skipped and reported as a warning; it never panics. Resolved wires
/// are sorted by canonical endpoint order so the scene does not depend on
/// insertion order. The display net name is a non-empty endpoint terminal
/// (first endpoint preferred), or the synthetic `wire_<index>` name for a
/// wire joining two empty terminals, in resolved order.
fn resolve_graphical_wires(
    instances: &[SceneInstance],
    wires: &[Wire],
) -> (Vec<SceneWire>, Vec<String>) {
    let anchor = |pin_ref: &PinRef| -> Result<(Point, String), String> {
        let instance = instances
            .iter()
            .find(|instance| instance.name == pin_ref.instance)
            .ok_or_else(|| format!("unknown instance '{}'", pin_ref.instance))?;
        let pin = instance.pins.get(pin_ref.pin).ok_or_else(|| {
            format!(
                "pin {} on '{}' does not exist",
                pin_ref.pin, pin_ref.instance
            )
        })?;
        Ok((pin.position, pin.terminal.clone()))
    };

    let mut resolved: Vec<SceneWire> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    for wire in wires {
        let from = anchor(&wire.from);
        let to = anchor(&wire.to);
        match (from, to) {
            (Ok((from_point, from_terminal)), Ok((to_point, to_terminal))) => {
                let net = if !from_terminal.is_empty() {
                    from_terminal
                } else if !to_terminal.is_empty() {
                    to_terminal
                } else {
                    // Filled in after sorting: the index in resolved order.
                    String::new()
                };
                resolved.push(SceneWire {
                    from: wire.from.clone(),
                    to: wire.to.clone(),
                    points: orthogonal_wire_points(from_point, to_point),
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

fn scene_bounds(instances: &[SceneInstance], wires: &[WireSegment], labels: &[SceneLabel]) -> Rect {
    let mut bounds: Option<Rect> = None;
    for instance in instances {
        bounds = Some(match bounds {
            Some(current) => current.union(&instance.rect),
            None => instance.rect,
        });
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
    bounds.unwrap_or(Rect::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_schematic::{DeviceKind, Instance};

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
    fn instance_rects_do_not_overlap_and_wrap_three_per_row() {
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
        assert_eq!(rects[1].x, MARGIN + INSTANCE_WIDTH + INSTANCE_GAP);
        assert_eq!(rects[0].y, rects[2].y);
        assert!(rects[3].y > rects[0].y);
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
                MARGIN,
                MARGIN + INSTANCE_HEIGHT + INSTANCE_GAP,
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
            })
            .expect("valid wire")
            .with_wire(Wire {
                from: pin_ref("NOPE", 0),
                to: pin_ref("R2", 1),
            })
            .expect("wire to unknown instance")
            .with_wire(Wire {
                from: pin_ref("R1", 9),
                to: pin_ref("R2", 1),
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

    #[test]
    fn device_symbols_are_classified_and_distinct() {
        assert_eq!(SymbolKind::of("primitive:resistor"), SymbolKind::Resistor);
        assert_eq!(
            SymbolKind::of("primitive:voltage_source"),
            SymbolKind::VoltageSource
        );
        assert_eq!(SymbolKind::of("subckt:inv"), SymbolKind::Subcircuit);

        let rect = Rect::new(0.0, 0.0, INSTANCE_WIDTH, INSTANCE_HEIGHT);
        let kinds = [
            SymbolKind::Resistor,
            SymbolKind::Capacitor,
            SymbolKind::VoltageSource,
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
                    SymbolShape::Rect { rect } => vec![
                        Point::new(rect.x, rect.y),
                        Point::new(rect.right(), rect.bottom()),
                    ],
                    SymbolShape::Circle { center, radius } => vec![
                        Point::new(center.x - radius, center.y - radius),
                        Point::new(center.x + radius, center.y + radius),
                    ],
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
}
