//! Pure layout canvas scene: hierarchical flattening, viewport mapping,
//! clipping, and hit testing for the workbench layout canvas.
//!
//! This module deliberately contains no gpui types and never touches the
//! filesystem, so the whole canvas model is unit-testable; the workbench only
//! paints what the scene describes.
//!
//! [`LayoutScene::build`] walks the cell tree from a chosen top cell,
//! composing the eight GDS `STRANS` transforms through a bounded depth and
//! a bounded total flattened-shape count ([`MAX_FLATTENED_SHAPES`]). Every
//! drawn element becomes one [`ShapeRef`] carrying its full identity (cell
//! path, instance path, shape index, layer/datatype) plus its screen-space
//! geometry clipped to the viewport. The walk order is the layout's own
//! deterministic order (shapes in source order, then instances in source
//! order, depth first), so the same layout always produces the same scene and
//! the last shape drawn is the topmost for [`LayoutScene::hit_test`]. When
//! either cap cuts the walk, the scene is the deterministic walk-order
//! prefix emitted before the cut (see [`MAX_FLATTENED_SHAPES`]).
//!
//! XL connectivity flight lines ([`LayoutScene::flight_lines`]) reuse the
//! cross-probe association documented in `crate::cross_probe`: a GDSII shape
//! carries no net name, so a shape belongs to net `N` exactly when `N` is one
//! of its hierarchy labels — an instance name on its path or its leaf cell
//! name. Flight lines connect the canvas centres of the associated shapes in
//! [`ShapeKey`] order; they are pure scene data, so the workbench only paints
//! the dashes of the currently probed net.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_project::{Geometry, Instance, Layout, LayoutShape, Rect as LayoutRect, Transform};

/// Maximum cell nesting depth flattened by [`LayoutScene::build`].
///
/// The top cell is depth 0, so shapes from `MAX_DEPTH + 1` cell levels are
/// drawn; instances below that are not followed and
/// [`LayoutScene::truncated`] reports the cut. The bound is 16 (raised from
/// 8 for deep XL hierarchies, issue #35).
///
/// Depth bounds nesting only: on its own, with branching factor `b`
/// (instances per cell) and `s` shapes per cell, the flattened count would
/// be exponential in depth — at most `s * (b^17 - 1) / (b - 1)` shape
/// occurrences for `b > 1` (e.g. `b = 2`, `s = 1` allows 131,071 cell
/// visits versus 511 at the old depth 8). Total work is therefore also
/// bounded by [`MAX_FLATTENED_SHAPES`], which cuts the walk wherever its
/// budget runs out; both caps report through the same
/// [`LayoutScene::truncated`] flag.
pub const MAX_DEPTH: usize = 16;

/// Maximum total flattened-shape work walked by the scene builder.
///
/// The budget is counted in shape *occurrences considered* — every shape
/// of every visited cell occurrence, in walk order, whether or not it
/// survives viewport clipping — and cell *visits* (one [`InstanceRow`] per
/// visit) are separately capped at the same value, so an all-empty
/// hierarchy cannot expand without bound either. The builder checks the
/// budget at visit entry, before each shape, and before descending into
/// each instance; when it is exhausted it stops pushing shapes and stops
/// descending, unwinding to the top in O(depth) further steps, and sets
/// the existing [`LayoutScene::truncated`] flag — the same flag the depth
/// cap sets, reused deliberately instead of a second flag.
///
/// The resulting scene is the deterministic walk-order prefix emitted
/// before the cut (shapes in source order, then instances in source
/// order, depth first): [`LayoutScene::shapes`], `visible_layers`, and
/// `bounds` (computed from the emitted shapes only) all describe that
/// prefix, and instance rows describe the visited prefix occurrences
/// (a row emitted before a mid-cell cut still reports its source cell's
/// full direct shape/layer counts). Reaching the budget exactly as the
/// walk ends sets no flag, because nothing was omitted; the flag is set
/// only when a shape occurrence or a descent is actually skipped.
///
/// Guarantee and residuals: emitted shapes, rows, and considered shape
/// occurrences each stay at or below this value, so total cell visits and
/// shape projections are O(cap) plus the depth-bounded unwind. What the
/// cap does not bound is work proportional to an already-materialized
/// source cell — scanning one visited cell's defined shapes for its row
/// counts, or one shape's point list during projection/clipping — which
/// is linear in input the caller has already loaded. [`layout_bounds`]
/// applies the same counting and likewise returns bounds for the prefix
/// it considered.
///
/// The value is a round order-of-magnitude budget, not tuned to any
/// specific hardware timing: it sits orders of magnitude above the
/// shapes this crate's fixtures flatten (single digits), above the
/// 131,071 visits of a fully binary depth-16 tree with one shape per
/// cell, and keeps the emitted scene to at most one million shapes and
/// one million rows.
pub const MAX_FLATTENED_SHAPES: usize = 1_000_000;

/// Minimum clickable half-width of a zero-width polyline.
const HIT_TOLERANCE: f32 = 2.0;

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

    /// Whether the point lies inside the half-open rectangle.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Shared interior area, or `None` when the rectangles only touch.
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right > x && bottom > y {
            Some(Rect::new(x, y, right - x, bottom - y))
        } else {
            None
        }
    }

    /// Bounding box of a non-empty point list.
    fn from_points(points: &[Point]) -> Option<Rect> {
        let first = points.first()?;
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.x, first.y, first.x, first.y);
        for point in &points[1..] {
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
        Some(Rect::new(min_x, min_y, max_x - min_x, max_y - min_y))
    }
}

/// Layout-to-canvas mapping. Layout Y points up and canvas Y points down:
/// `screen_x = offset_x + x * scale`, `screen_y = offset_y - y * scale`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Canvas width in pixels.
    pub width: f32,
    /// Canvas height in pixels.
    pub height: f32,
    /// Canvas pixels per database unit.
    pub scale: f32,
    /// Canvas x of layout coordinate 0.
    pub offset_x: f64,
    /// Canvas y of layout coordinate 0.
    pub offset_y: f64,
}

impl Viewport {
    /// Explicit mapping.
    pub fn new(width: f32, height: f32, scale: f32, offset_x: f64, offset_y: f64) -> Self {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        Viewport {
            width,
            height,
            scale,
            offset_x,
            offset_y,
        }
    }

    /// One database unit per pixel, layout origin at the bottom-left corner.
    pub fn identity(width: f32, height: f32) -> Self {
        Viewport::new(width, height, 1.0, 0.0, f64::from(height))
    }

    /// Fits a layout-space bounding box cleanly centered inside the canvas with `padding`.
    pub fn fit(bounds: LayoutRect, width: f32, height: f32, padding: f32) -> Self {
        Self::fit_with_min_span(bounds, width, height, padding, 1)
    }

    /// Fits `bounds` centered inside `(width, height)` while clamping the minimum
    /// fitted span to `min_span_dbu` so point or narrow DRC markers keep surrounding context.
    pub fn fit_with_min_span(
        bounds: LayoutRect,
        width: f32,
        height: f32,
        padding: f32,
        min_span_dbu: i64,
    ) -> Self {
        let pad = f64::from(padding.max(0.0));
        let available_width = (f64::from(width) - 2.0 * pad).max(1.0);
        let available_height = (f64::from(height) - 2.0 * pad).max(1.0);
        let min_span = i128::from(min_span_dbu.max(1));
        let span_x = (i128::from(bounds.max_x) - i128::from(bounds.min_x)).max(min_span) as f64;
        let span_y = (i128::from(bounds.max_y) - i128::from(bounds.min_y)).max(min_span) as f64;
        let raw_scale = (available_width / span_x).min(available_height / span_y) as f32;
        let scale = if raw_scale.is_finite() && raw_scale > 0.0 {
            raw_scale
        } else {
            1.0
        };
        let center_x = (i128::from(bounds.min_x) + i128::from(bounds.max_x)) as f64 * 0.5;
        let center_y = (i128::from(bounds.min_y) + i128::from(bounds.max_y)) as f64 * 0.5;
        let scale_f64 = f64::from(scale);
        let offset_x = f64::from(width) * 0.5 - center_x * scale_f64;
        let offset_y = f64::from(height) * 0.5 + center_y * scale_f64;
        Viewport::new(width, height, scale, offset_x, offset_y)
    }

    /// The canvas rectangle.
    pub fn bounds(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width, self.height)
    }

    /// Maps exact layout coordinates to canvas coordinates.
    fn screen(&self, x: i128, y: i128) -> Point {
        Point::new(
            (x as f64 * f64::from(self.scale) + self.offset_x) as f32,
            (self.offset_y - y as f64 * f64::from(self.scale)) as f32,
        )
    }

    /// Maps a layout-space rectangle to canvas space, clipped to the canvas.
    ///
    /// Returns `None` when the rectangle lies entirely outside the viewport.
    /// Degenerate (zero-area) rectangles survive as zero-size canvas rects so
    /// callers can still draw a minimum-size marker.
    pub fn screen_rect(&self, rect: LayoutRect) -> Option<Rect> {
        let a = self.screen(i128::from(rect.min_x), i128::from(rect.min_y));
        let b = self.screen(i128::from(rect.max_x), i128::from(rect.max_y));
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        if max_x < 0.0 || max_y < 0.0 || min_x > self.width || min_y > self.height {
            return None;
        }
        let x = min_x.max(0.0);
        let y = min_y.max(0.0);
        let right = max_x.min(self.width);
        let bottom = max_y.min(self.height);
        Some(Rect::new(x, y, right - x, bottom - y))
    }
}

/// Screen-space geometry of one drawn shape.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneGeometry {
    /// Axis-aligned rectangle, already clipped to the viewport.
    Rect(Rect),
    /// Filled polygon, clipped to the viewport.
    Polygon {
        /// Clipped outline (closing point implied).
        points: Vec<Point>,
    },
    /// Open polyline, clipped segment-wise to the viewport.
    Polyline {
        /// Clipped points.
        points: Vec<Point>,
        /// Stroke width in canvas pixels.
        width: f32,
    },
}

impl SceneGeometry {
    /// Bounding box in canvas coordinates.
    pub fn bbox(&self) -> Rect {
        match self {
            SceneGeometry::Rect(rect) => *rect,
            SceneGeometry::Polygon { points } => Rect::from_points(points).unwrap_or(Rect::ZERO),
            SceneGeometry::Polyline { points, width } => {
                let mut rect = Rect::from_points(points).unwrap_or(Rect::ZERO);
                let half = width / 2.0;
                rect.x -= half;
                rect.y -= half;
                rect.width += width;
                rect.height += width;
                rect
            }
        }
    }

    /// Short kind name for labels.
    pub fn kind(&self) -> &'static str {
        match self {
            SceneGeometry::Rect(_) => "rectangle",
            SceneGeometry::Polygon { .. } => "polygon",
            SceneGeometry::Polyline { .. } => "polyline",
        }
    }

    /// Whether a canvas point is inside the shape.
    fn contains(&self, x: f32, y: f32) -> bool {
        match self {
            SceneGeometry::Rect(rect) => rect.contains(x, y),
            SceneGeometry::Polygon { points } => point_in_polygon(points, x, y),
            SceneGeometry::Polyline { points, width } => {
                let reach = (width / 2.0).max(HIT_TOLERANCE);
                points
                    .windows(2)
                    .any(|pair| distance_to_segment(Point::new(x, y), pair[0], pair[1]) <= reach)
            }
        }
    }
}

/// Stable identity of one drawn shape: the instance path and the index of the
/// shape inside the leaf cell.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapeKey {
    instance_path: Vec<String>,
    shape_index: usize,
}

impl ShapeKey {
    /// Creates a key.
    pub fn new(instance_path: Vec<String>, shape_index: usize) -> Self {
        ShapeKey {
            instance_path,
            shape_index,
        }
    }

    /// Instance names from the top cell to the leaf cell.
    pub fn instance_path(&self) -> &[String] {
        &self.instance_path
    }

    /// Shape index inside the leaf cell.
    pub fn shape_index(&self) -> usize {
        self.shape_index
    }
}

/// One flattened, clipped shape with its full provenance.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapeRef {
    cell_path: Vec<String>,
    instance_path: Vec<String>,
    shape_index: usize,
    layer: u16,
    datatype: u16,
    depth: usize,
    bbox: Rect,
    /// Unclipped bounding box in scene-root layout coordinates (database
    /// units, before the viewport mapping), so routing can use a shape's
    /// centre without depending on the current viewport or clipping.
    layout_bbox: LayoutRect,
    geometry: SceneGeometry,
}

impl ShapeRef {
    /// Cell names from the top cell to the leaf cell.
    pub fn cell_path(&self) -> &[String] {
        &self.cell_path
    }

    /// `TOP / MID / LEAF` form of the cell path.
    pub fn cell_path_text(&self) -> String {
        self.cell_path.join(" / ")
    }

    /// Instance names from the top cell to the leaf cell.
    pub fn instance_path(&self) -> &[String] {
        &self.instance_path
    }

    /// Shape index inside the leaf cell.
    pub fn shape_index(&self) -> usize {
        self.shape_index
    }

    /// GDS layer.
    pub fn layer(&self) -> u16 {
        self.layer
    }

    /// GDS datatype.
    pub fn datatype(&self) -> u16 {
        self.datatype
    }

    /// Cell nesting depth (top cell is 0).
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Canvas bounding box.
    pub fn bbox(&self) -> Rect {
        self.bbox
    }

    /// Unclipped bounding box in scene-root layout coordinates.
    pub fn layout_bbox(&self) -> LayoutRect {
        self.layout_bbox
    }

    /// Centre of [`Self::layout_bbox`] in scene-root layout coordinates
    /// (database units): the routing terminal of this shape. Unlike
    /// [`Self::center`] this is neither viewport-mapped nor clipped, so a
    /// shape hanging off the canvas still routes from its true centre.
    pub fn layout_center(&self) -> (i64, i64) {
        fn midpoint(min: i64, max: i64) -> i64 {
            let midpoint = i128::from(min) + (i128::from(max) - i128::from(min)).div_euclid(2);
            midpoint.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
        }
        (
            midpoint(self.layout_bbox.min_x, self.layout_bbox.max_x),
            midpoint(self.layout_bbox.min_y, self.layout_bbox.max_y),
        )
    }

    /// Centre of the canvas bounding box: the flight-line anchor of a shape.
    pub fn center(&self) -> Point {
        Point::new(
            self.bbox.x + self.bbox.width / 2.0,
            self.bbox.y + self.bbox.height / 2.0,
        )
    }

    /// Canvas geometry.
    pub fn geometry(&self) -> &SceneGeometry {
        &self.geometry
    }

    /// Selection key for this shape.
    pub fn key(&self) -> ShapeKey {
        ShapeKey::new(self.instance_path.clone(), self.shape_index)
    }

    /// Whether a canvas point is inside the shape.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.geometry.contains(x, y)
    }

    /// Human-readable geometry summary for the inspector.
    pub fn geometry_text(&self) -> String {
        match &self.geometry {
            SceneGeometry::Rect(rect) => format!(
                "rectangle x={:.1} y={:.1} w={:.1} h={:.1}",
                rect.x, rect.y, rect.width, rect.height
            ),
            SceneGeometry::Polygon { points } => format!("polygon {} points", points.len()),
            SceneGeometry::Polyline { points, width } => {
                format!("polyline {} points width {:.1}", points.len(), width)
            }
        }
    }

    /// Accessible label: cell path, shape index, layer/datatype and depth.
    pub fn describe(&self) -> String {
        format!(
            "{} shape {} layer {}/{} depth {}",
            self.cell_path_text(),
            self.shape_index,
            self.layer,
            self.datatype,
            self.depth
        )
    }
}

/// One cell occurrence row of the flattened cell tree.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceRow {
    depth: usize,
    path: Vec<String>,
    cell: String,
    shape_count: usize,
    layer_counts: BTreeMap<(u16, u16), usize>,
    origin: Point,
    transform: Option<Transform>,
}

impl InstanceRow {
    /// Cell nesting depth (top cell is 0).
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// `TOP` or `TOP/mid/inst0`: top cell name plus instance names.
    pub fn path(&self) -> &[String] {
        &self.path
    }

    /// Slash-joined path, also the row identity.
    pub fn path_text(&self) -> String {
        self.path.join("/")
    }

    /// Instance name that placed this cell; `None` for the top row.
    pub fn instance(&self) -> Option<&str> {
        if self.path.len() > 1 {
            self.path.last().map(String::as_str)
        } else {
            None
        }
    }

    /// Cell name.
    pub fn cell(&self) -> &str {
        &self.cell
    }

    /// Shapes defined directly in this cell.
    pub fn shape_count(&self) -> usize {
        self.shape_count
    }

    /// Direct shape count per `(layer, datatype)`.
    pub fn layer_counts(&self) -> &BTreeMap<(u16, u16), usize> {
        &self.layer_counts
    }

    /// Canvas position of this occurrence's composed origin: the cell-space
    /// point `(0, 0)` mapped through every enclosing instance transform and
    /// the viewport. The top row's origin is the layout origin. This is the
    /// flight-line anchor for an instance occurrence that carries the probed
    /// net's name but holds no associated shape.
    pub fn origin(&self) -> Point {
        self.origin
    }

    /// GDS `STRANS` transform of the instance that placed this occurrence;
    /// `None` for the top row, which no instance placed.
    pub fn transform(&self) -> Option<Transform> {
        self.transform
    }
}

/// Canvas length of one flight-line dash, in pixels.
pub const FLIGHT_DASH_LENGTH: f32 = 6.0;
/// Canvas length of the gap between two flight-line dashes, in pixels.
pub const FLIGHT_GAP_LENGTH: f32 = 4.0;

/// One XL connectivity flight line: a straight connection, in canvas
/// coordinates, between two anchors of the same net.
///
/// Anchors are the centres of the net's associated shapes (see
/// [`LayoutScene::flight_lines`] for the association and chain order), plus
/// the composed origin of a bare instance occurrence associated with the net
/// but holding no associated shape. The canvas and the draw list paint a
/// flight line dashed ([`FlightLine::dashes`]); the endpoints are already
/// viewport-mapped, so zoom and pan move them with the shapes.
#[derive(Debug, Clone, PartialEq)]
pub struct FlightLine {
    /// Canvas point where the line starts.
    pub from: Point,
    /// Canvas point where the line ends.
    pub to: Point,
    /// Net both endpoints belong to.
    pub net: String,
}

impl FlightLine {
    /// Splits the line into visible dash segments (`from`/`to` pairs of
    /// [`FLIGHT_DASH_LENGTH`], separated by [`FLIGHT_GAP_LENGTH`], starting
    /// with a dash at `from`).
    ///
    /// The final dash is truncated at `to` when the line length cuts it
    /// short; a zero-length line yields no dashes.
    pub fn dashes(&self) -> Vec<(Point, Point)> {
        let dx = self.to.x - self.from.x;
        let dy = self.to.y - self.from.y;
        let total = (dx * dx + dy * dy).sqrt();
        if !total.is_finite() || total == 0.0 {
            return Vec::new();
        }
        let unit_x = dx / total;
        let unit_y = dy / total;
        let at = |distance: f32| {
            if distance == total {
                self.to
            } else {
                Point::new(
                    self.from.x + unit_x * distance,
                    self.from.y + unit_y * distance,
                )
            }
        };
        let mut dashes = Vec::new();
        let mut start = 0.0f32;
        while start < total {
            let end = (start + FLIGHT_DASH_LENGTH).min(total);
            if end > start {
                dashes.push((at(start), at(end)));
            }
            let next = end + FLIGHT_GAP_LENGTH;
            if next <= start {
                break; // too long for `f32` to advance
            }
            start = next;
        }
        dashes
    }
}

/// One text label placed on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLabel {
    pub layer: u16,
    pub texttype: u16,
    pub text: String,
    pub position: Point,
}

/// A fully flattened and clipped layout canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutScene {
    top: String,
    viewport: Viewport,
    shapes: Vec<ShapeRef>,
    labels: Vec<SceneLabel>,
    rows: Vec<InstanceRow>,
    layers: Vec<(u16, u16)>,
    bounds: Rect,
    truncated: bool,
}

impl LayoutScene {
    /// Flattens `layout` from `top_cell` through the eight transforms, bounded
    /// by [`MAX_DEPTH`] and [`MAX_FLATTENED_SHAPES`], and clips every element
    /// to `viewport`. When either cap cuts the walk,
    /// [`LayoutScene::truncated`] reports it and the scene holds the
    /// deterministic prefix emitted before the cut.
    pub fn build(layout: &Layout, top_cell: &str, viewport: Viewport) -> Self {
        Self::build_from(
            layout,
            top_cell,
            vec![top_cell.to_string()],
            Vec::new(),
            viewport,
            MAX_FLATTENED_SHAPES,
        )
    }

    /// Builds the scene rooted at the cell reached from `top_cell` by
    /// following `instance_path` (descend / edit-in-place context).
    ///
    /// Only that cell's local subtree is drawn, in the cell's own
    /// coordinates (the enclosing instance transforms are *not* applied),
    /// but every shape and instance row keeps its full identity from
    /// `top_cell` — [`ShapeKey`]s and row paths stay absolute, so the
    /// existing revision-checked edit operations resolve exactly as they
    /// do from the flattened top view. The [`MAX_DEPTH`] and
    /// [`MAX_FLATTENED_SHAPES`] caps apply within the subtree exactly as
    /// in [`LayoutScene::build`]. An unresolvable path yields an empty
    /// scene rooted at `top_cell`.
    pub fn build_in_cell(
        layout: &Layout,
        top_cell: &str,
        instance_path: &[String],
        viewport: Viewport,
    ) -> Self {
        let mut cell_path = vec![top_cell.to_string()];
        let mut cell_name = top_cell.to_string();
        for step in instance_path {
            let Some(cell) = layout.cells.get(&cell_name) else {
                return LayoutScene {
                    top: top_cell.to_string(),
                    viewport,
                    shapes: Vec::new(),
                    labels: Vec::new(),
                    rows: Vec::new(),
                    layers: Vec::new(),
                    bounds: Rect::ZERO,
                    truncated: false,
                };
            };
            let Some(instance) = cell.instances.iter().find(|inst| &inst.name == step) else {
                return LayoutScene {
                    top: top_cell.to_string(),
                    viewport,
                    shapes: Vec::new(),
                    labels: Vec::new(),
                    rows: Vec::new(),
                    layers: Vec::new(),
                    bounds: Rect::ZERO,
                    truncated: false,
                };
            };
            cell_path.push(instance.cell.clone());
            cell_name = instance.cell.clone();
        }
        Self::build_from(
            layout,
            top_cell,
            cell_path,
            instance_path.to_vec(),
            viewport,
            MAX_FLATTENED_SHAPES,
        )
    }

    fn build_from(
        layout: &Layout,
        top_cell: &str,
        cell_path_seed: Vec<String>,
        instance_path_seed: Vec<String>,
        viewport: Viewport,
        max_flattened_shapes: usize,
    ) -> Self {
        let mut builder = Builder {
            layout,
            viewport,
            shapes: Vec::new(),
            labels: Vec::new(),
            considered_labels: 0,
            rows: Vec::new(),
            truncated: false,
            max_flattened_shapes,
            flattened_shapes: 0,
        };
        if layout.cells.contains_key(top_cell) {
            let mut path = cell_path_seed;
            let mut instance_path = instance_path_seed;
            let root_cell = path.last().cloned().unwrap_or_else(|| top_cell.to_string());
            builder.visit(
                &root_cell,
                &mut path,
                &mut instance_path,
                Affine::IDENTITY,
                0,
                None,
            );
        }

        let layers: Vec<(u16, u16)> = builder
            .shapes
            .iter()
            .map(|shape| (shape.layer, shape.datatype))
            .chain(
                builder
                    .labels
                    .iter()
                    .map(|label| (label.layer, label.texttype)),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let bounds = builder
            .shapes
            .iter()
            .map(ShapeRef::bbox)
            .reduce(|a, b| a.union(&b))
            .unwrap_or(Rect::ZERO);

        LayoutScene {
            top: top_cell.to_string(),
            viewport,
            shapes: builder.shapes,
            labels: builder.labels,
            rows: builder.rows,
            layers,
            bounds,
            truncated: builder.truncated,
        }
    }

    /// Top cell the scene was flattened from.
    pub fn top(&self) -> &str {
        &self.top
    }

    /// Layout-to-canvas mapping used for this scene.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// `true` when nothing was drawn.
    pub fn is_empty(&self) -> bool {
        self.shapes.is_empty()
    }

    /// Union of every drawn shape's canvas bounding box. Computed from the
    /// emitted shapes only, so a truncated scene bounds just that prefix.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// Drawn shapes in draw order (last is topmost).
    pub fn shapes(&self) -> &[ShapeRef] {
        &self.shapes
    }

    /// Labels inside the viewport, in walk order.
    pub fn labels(&self) -> &[SceneLabel] {
        &self.labels
    }

    /// Cell tree rows in walk order (top cell first).
    pub fn instances(&self) -> &[InstanceRow] {
        &self.rows
    }

    /// Sorted `(layer, datatype)` pairs present in the clipped scene.
    pub fn visible_layers(&self) -> &[(u16, u16)] {
        &self.layers
    }

    /// Whether the [`MAX_DEPTH`] cap cut off a cell subtree or the
    /// [`MAX_FLATTENED_SHAPES`] cap stopped the walk early. Either way the
    /// scene is the deterministic prefix emitted before the cut.
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Topmost drawn shape containing the canvas point.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&ShapeRef> {
        self.shapes.iter().rev().find(|shape| shape.contains(x, y))
    }

    /// One drawn shape by identity.
    pub fn shape(&self, key: &ShapeKey) -> Option<&ShapeRef> {
        self.shapes.iter().find(|shape| {
            shape.instance_path == key.instance_path && shape.shape_index == key.shape_index
        })
    }

    /// XL connectivity flight lines for `net`: a deterministic chain through
    /// every anchor associated with the net.
    ///
    /// Association is the cross-probe association of `crate::cross_probe`
    /// restricted to the single net label: a GDSII shape carries no net
    /// name, so a shape is associated with `net` exactly when `net` is one
    /// of its hierarchy labels (`cross_probe::shape_labels`) — a name on
    /// the shape's instance path, or the leaf cell name. Probing a schematic
    /// instance uses that instance's name plus *all* its terminal nets as
    /// labels; a flight line is always for one named net, so only the net
    /// label itself matches here.
    ///
    /// Anchors, in chain order, are:
    ///
    /// 1. the centre ([`ShapeRef::center`]) of each associated shape, sorted
    ///    by [`ShapeKey`] — instance path lexicographically, then shape
    ///    index — regardless of draw/source order;
    /// 2. the composed canvas origin ([`InstanceRow::origin`]) of each
    ///    instance occurrence named `net` that holds no associated shape
    ///    (a bare instance marker, since the occurrence itself is where the
    ///    association lives), sorted by instance path.
    ///
    /// Consecutive anchors form the chain, so `n` anchors yield `n - 1`
    /// lines. An absent net (no anchors) and a single-anchor net both yield
    /// no lines: a lone connection point has nothing to fly to, and no
    /// self-loop is drawn. An empty net name never matches. Because anchors
    /// are read from the already viewport-mapped scene, zoom and pan are
    /// respected through the existing viewport mapping.
    ///
    /// This predicate must stay in sync with `cross_probe::shape_labels`;
    /// a test in `cross_probe` pins the two together.
    pub fn flight_lines(&self, net: &str) -> Vec<FlightLine> {
        if net.is_empty() {
            return Vec::new();
        }
        let mut associated: Vec<&ShapeRef> = self
            .shapes
            .iter()
            .filter(|shape| {
                shape.instance_path.iter().any(|name| name == net)
                    || shape.cell_path.last().is_some_and(|cell| cell == net)
            })
            .collect();
        associated.sort_by_key(|shape| shape.key());
        let mut anchors: Vec<Point> = associated.iter().map(|shape| shape.center()).collect();

        let mut bare: Vec<&InstanceRow> = self
            .rows
            .iter()
            .filter(|row| row.instance() == Some(net))
            .filter(|row| {
                // `row.path` is `[top, inst…]`; shape instance paths are the
                // `inst…` suffix. An occurrence holding an associated shape
                // is already anchored by that shape's centre.
                let prefix = &row.path[1..];
                !associated
                    .iter()
                    .any(|shape| shape.instance_path.starts_with(prefix))
            })
            .collect();
        bare.sort_by(|a, b| a.path.cmp(&b.path));
        anchors.extend(bare.iter().map(|row| row.origin));

        // An anchor can lie far outside the canvas; dash only what shows.
        anchors
            .windows(2)
            .filter_map(|pair| clip_segment(pair[0], pair[1], self.viewport.bounds()))
            .map(|(from, to)| FlightLine {
                from,
                to,
                net: net.to_string(),
            })
            .collect()
    }
}

struct Builder<'a> {
    layout: &'a Layout,
    viewport: Viewport,
    shapes: Vec<ShapeRef>,
    labels: Vec<SceneLabel>,
    /// Label occurrences considered, capped like the shapes.
    considered_labels: usize,
    rows: Vec<InstanceRow>,
    truncated: bool,
    /// Flattened-shape budget (see [`MAX_FLATTENED_SHAPES`]); production
    /// builds pass the constant, tests pass a smaller override through
    /// `build_from` so an over-cap fixture stays tiny and fast.
    max_flattened_shapes: usize,
    /// Shape occurrences considered so far, counted before clipping.
    flattened_shapes: usize,
}

impl Builder<'_> {
    /// Whether either flattened-shape budget (considered occurrences or
    /// cell visits, i.e. rows) is exhausted.
    fn flattened_cap_reached(&self) -> bool {
        self.flattened_shapes >= self.max_flattened_shapes
            || self.rows.len() >= self.max_flattened_shapes
    }

    fn visit(
        &mut self,
        cell_name: &str,
        cell_path: &mut Vec<String>,
        instance_path: &mut Vec<String>,
        transform: Affine,
        depth: usize,
        own_transform: Option<Transform>,
    ) {
        let Some(cell) = self.layout.cells.get(cell_name) else {
            return;
        };
        if self.flattened_cap_reached() {
            self.truncated = true;
            return;
        }

        let mut layer_counts: BTreeMap<(u16, u16), usize> = BTreeMap::new();
        for shape in &cell.shapes {
            *layer_counts
                .entry((shape.layer, shape.datatype))
                .or_insert(0) += 1;
        }
        let mut path = vec![cell_path[0].clone()];
        path.extend(instance_path.iter().cloned());
        let (origin_x, origin_y) = transform.apply(0, 0);
        self.rows.push(InstanceRow {
            depth,
            path,
            cell: cell_name.to_string(),
            shape_count: cell.shapes.len(),
            layer_counts,
            origin: self.viewport.screen(origin_x, origin_y),
            transform: own_transform,
        });

        for (shape_index, shape) in cell.shapes.iter().enumerate() {
            if self.flattened_shapes >= self.max_flattened_shapes {
                self.truncated = true;
                return;
            }
            self.flattened_shapes += 1;
            if let Some((geometry, layout_bbox)) = self.project(shape, &transform) {
                let bbox = geometry.bbox();
                self.shapes.push(ShapeRef {
                    cell_path: cell_path.clone(),
                    instance_path: instance_path.clone(),
                    shape_index,
                    layer: shape.layer,
                    datatype: shape.datatype,
                    depth,
                    bbox,
                    layout_bbox,
                    geometry,
                });
            }
        }

        for label in &cell.labels {
            if self.considered_labels >= self.max_flattened_shapes {
                self.truncated = true;
                break;
            }
            self.considered_labels += 1;
            let (x, y) = transform.apply(label.position.0, label.position.1);
            let position = self.viewport.screen(x, y);
            if self.viewport.bounds().contains(position.x, position.y) {
                self.labels.push(SceneLabel {
                    layer: label.layer,
                    texttype: label.texttype,
                    text: label.text.clone(),
                    position,
                });
            }
        }

        if depth >= MAX_DEPTH {
            self.truncated |= !cell.instances.is_empty();
            return;
        }
        for instance in &cell.instances {
            if self.flattened_cap_reached() {
                self.truncated = true;
                return;
            }
            let child = transform.then(&Affine::from_instance(instance));
            cell_path.push(instance.cell.clone());
            instance_path.push(instance.name.clone());
            self.visit(
                &instance.cell,
                cell_path,
                instance_path,
                child,
                depth + 1,
                Some(instance.transform),
            );
            instance_path.pop();
            cell_path.pop();
        }
    }

    /// Projects one shape, returning its clipped canvas geometry together
    /// with its unclipped bounding box in scene-root layout coordinates
    /// (paths expanded by half their width, matching [`layout_bounds`]).
    fn project(
        &self,
        shape: &LayoutShape,
        transform: &Affine,
    ) -> Option<(SceneGeometry, LayoutRect)> {
        let viewport = self.viewport.bounds();
        match &shape.geometry {
            Geometry::Rectangle(rect) => {
                let corners = [
                    (rect.min_x, rect.min_y),
                    (rect.max_x, rect.min_y),
                    (rect.max_x, rect.max_y),
                    (rect.min_x, rect.max_y),
                ];
                let layout_points: Vec<(i128, i128)> = corners
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect();
                let layout_bbox = layout_rect_of_points(&layout_points, 0);
                let points = corners.map(|(x, y)| {
                    let (x, y) = transform.apply(x, y);
                    self.viewport.screen(x, y)
                });
                let bbox = Rect::from_points(&points)?;
                let clipped = bbox.intersect(&viewport)?;
                Some((SceneGeometry::Rect(clipped), layout_bbox))
            }
            Geometry::Polygon(points) => {
                let layout_points: Vec<(i128, i128)> = points
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect();
                let layout_bbox = layout_rect_of_points(&layout_points, 0);
                let mapped: Vec<Point> = points
                    .iter()
                    .map(|(x, y)| {
                        let (x, y) = transform.apply(*x, *y);
                        self.viewport.screen(x, y)
                    })
                    .collect();
                let clipped = clip_polygon(&mapped, viewport);
                if clipped.len() < 3 {
                    return None;
                }
                Some((SceneGeometry::Polygon { points: clipped }, layout_bbox))
            }
            Geometry::Path { points, width } => {
                let layout_points: Vec<(i128, i128)> = points
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect();
                let half = i128::from(*width).div_euclid(2) + i128::from(*width).rem_euclid(2);
                let layout_bbox = layout_rect_of_points(&layout_points, half);
                let mapped: Vec<Point> = points
                    .iter()
                    .map(|(x, y)| {
                        let (x, y) = transform.apply(*x, *y);
                        self.viewport.screen(x, y)
                    })
                    .collect();
                let clipped = clip_polyline(&mapped, viewport);
                if clipped.len() < 2 {
                    return None;
                }
                let width = (*width as f64 * f64::from(self.viewport.scale)).max(1.0) as f32;
                Some((
                    SceneGeometry::Polyline {
                        points: clipped,
                        width,
                    },
                    layout_bbox,
                ))
            }
        }
    }
}

/// Layout-space bounding box of every shape reachable from `top_cell`.
///
/// Uses the same depth cap, flattened-shape cap, and transform composition
/// as [`LayoutScene::build`], but no viewport, so callers can fit a
/// viewport to the content. When the flattened-shape cap cuts the walk
/// the result bounds only the prefix considered before the cut, in the
/// same walk order the scene builder emits; there is no flag on this
/// return value, so callers that need completeness use the scene's
/// [`LayoutScene::truncated`].
pub fn layout_bounds(layout: &Layout, top_cell: &str) -> Option<LayoutRect> {
    layout_bounds_with_cap(layout, top_cell, MAX_FLATTENED_SHAPES)
}

/// Flattened-shape budget counters for the `layout_bounds` walk, mirroring
/// the scene builder's counting (considered occurrences and visits).
struct FlattenedProgress {
    max_flattened_shapes: usize,
    flattened_shapes: usize,
    visits: usize,
    capped: bool,
    /// Label occurrences considered so far.
    labels: usize,
}

impl FlattenedProgress {
    fn reached(&self) -> bool {
        self.capped
            || self.flattened_shapes >= self.max_flattened_shapes
            || self.visits >= self.max_flattened_shapes
    }
}

fn layout_bounds_with_cap(
    layout: &Layout,
    top_cell: &str,
    max_flattened_shapes: usize,
) -> Option<LayoutRect> {
    fn walk(
        layout: &Layout,
        cell_name: &str,
        transform: Affine,
        depth: usize,
        bounds: &mut Option<(i128, i128, i128, i128)>,
        progress: &mut FlattenedProgress,
    ) {
        if progress.capped {
            return;
        }
        let Some(cell) = layout.cells.get(cell_name) else {
            return;
        };
        if progress.reached() {
            progress.capped = true;
            return;
        }
        progress.visits += 1;
        let mut include = |min_x: i128, min_y: i128, max_x: i128, max_y: i128| {
            *bounds = Some(match *bounds {
                Some((a, b, c, d)) => (a.min(min_x), b.min(min_y), c.max(max_x), d.max(max_y)),
                None => (min_x, min_y, max_x, max_y),
            });
        };
        for shape in &cell.shapes {
            if progress.flattened_shapes >= progress.max_flattened_shapes {
                progress.capped = true;
                return;
            }
            progress.flattened_shapes += 1;
            match &shape.geometry {
                Geometry::Rectangle(rect) => {
                    let corners = [
                        (rect.min_x, rect.min_y),
                        (rect.max_x, rect.min_y),
                        (rect.max_x, rect.max_y),
                        (rect.min_x, rect.max_y),
                    ];
                    for (x, y) in corners {
                        let (x, y) = transform.apply(x, y);
                        include(x, y, x, y);
                    }
                }
                Geometry::Polygon(points) => {
                    for (x, y) in points {
                        let (x, y) = transform.apply(*x, *y);
                        include(x, y, x, y);
                    }
                }
                Geometry::Path { points, width } => {
                    // A stroke extends half its width on each side.
                    let half = i128::from(*width).div_euclid(2) + i128::from(*width).rem_euclid(2);
                    for (x, y) in points {
                        let (x, y) = transform.apply(*x, *y);
                        include(x - half, y - half, x + half, y + half);
                    }
                }
            }
        }
        // Labels are drawn, so Fit must reach them.
        for label in &cell.labels {
            // A separate budget, so that shapes are still reached after it.
            if progress.labels >= progress.max_flattened_shapes {
                break;
            }
            progress.labels += 1;
            let (x, y) = transform.apply(label.position.0, label.position.1);
            include(x, y, x, y);
        }
        if depth >= MAX_DEPTH {
            return;
        }
        for instance in &cell.instances {
            if progress.reached() {
                progress.capped = true;
                return;
            }
            walk(
                layout,
                &instance.cell,
                transform.then(&Affine::from_instance(instance)),
                depth + 1,
                bounds,
                progress,
            );
        }
    }

    let mut bounds = None;
    let mut progress = FlattenedProgress {
        max_flattened_shapes,
        flattened_shapes: 0,
        visits: 0,
        capped: false,
        labels: 0,
    };
    walk(
        layout,
        top_cell,
        Affine::IDENTITY,
        0,
        &mut bounds,
        &mut progress,
    );
    bounds.map(|(min_x, min_y, max_x, max_y)| LayoutRect {
        min_x: saturate_i64(min_x),
        min_y: saturate_i64(min_y),
        max_x: saturate_i64(max_x),
        max_y: saturate_i64(max_y),
    })
}

fn saturate_i64(value: i128) -> i64 {
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// Bounding box of layout-space points, expanded by `expand` on every side
/// (saturating back into `i64`). An empty point list yields a zero box at
/// the origin; the callers only reach this with a non-empty shape.
fn layout_rect_of_points(points: &[(i128, i128)], expand: i128) -> LayoutRect {
    let first = points.first().copied().unwrap_or((0, 0));
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
    for (x, y) in &points[1..] {
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x);
        max_y = max_y.max(*y);
    }
    LayoutRect {
        min_x: saturate_i64(min_x - expand),
        min_y: saturate_i64(min_y - expand),
        max_x: saturate_i64(max_x + expand),
        max_y: saturate_i64(max_y + expand),
    }
}

/// Exact signed-permutation affine map: `x' = xx*x + xy*y + tx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Affine {
    xx: i8,
    xy: i8,
    yx: i8,
    yy: i8,
    tx: i128,
    ty: i128,
}

impl Affine {
    const IDENTITY: Affine = Affine {
        xx: 1,
        xy: 0,
        yx: 0,
        yy: 1,
        tx: 0,
        ty: 0,
    };

    /// GDS transform: optional X mirror, then counterclockwise rotation.
    fn from_instance(instance: &Instance) -> Affine {
        let (xx, xy, yx, yy) = match instance.transform {
            Transform::R0 => (1, 0, 0, 1),
            Transform::R90 => (0, -1, 1, 0),
            Transform::R180 => (-1, 0, 0, -1),
            Transform::R270 => (0, 1, -1, 0),
            Transform::MX => (1, 0, 0, -1),
            Transform::MY => (-1, 0, 0, 1),
            Transform::MXR90 => (0, 1, 1, 0),
            Transform::MYR90 => (0, -1, -1, 0),
        };
        Affine {
            xx,
            xy,
            yx,
            yy,
            tx: i128::from(instance.origin.0),
            ty: i128::from(instance.origin.1),
        }
    }

    /// `self(child(point))`: the parent transform applied after the child.
    fn then(&self, child: &Affine) -> Affine {
        let xx =
            i16::from(self.xx) * i16::from(child.xx) + i16::from(self.xy) * i16::from(child.yx);
        let xy =
            i16::from(self.xx) * i16::from(child.xy) + i16::from(self.xy) * i16::from(child.yy);
        let yx =
            i16::from(self.yx) * i16::from(child.xx) + i16::from(self.yy) * i16::from(child.yx);
        let yy =
            i16::from(self.yx) * i16::from(child.xy) + i16::from(self.yy) * i16::from(child.yy);
        Affine {
            xx: xx as i8,
            xy: xy as i8,
            yx: yx as i8,
            yy: yy as i8,
            tx: i128::from(self.xx) * child.tx + i128::from(self.xy) * child.ty + self.tx,
            ty: i128::from(self.yx) * child.tx + i128::from(self.yy) * child.ty + self.ty,
        }
    }

    fn apply(&self, x: i64, y: i64) -> (i128, i128) {
        let (x, y) = (i128::from(x), i128::from(y));
        (
            i128::from(self.xx) * x + i128::from(self.xy) * y + self.tx,
            i128::from(self.yx) * x + i128::from(self.yy) * y + self.ty,
        )
    }
}

/// Sutherland-Hodgman clipping of a filled outline against an axis-aligned box.
fn clip_polygon(points: &[Point], bounds: Rect) -> Vec<Point> {
    #[derive(Clone, Copy)]
    enum Edge {
        Left,
        Right,
        Top,
        Bottom,
    }
    fn inside(edge: Edge, point: Point, bounds: Rect) -> bool {
        match edge {
            Edge::Left => point.x >= bounds.x,
            Edge::Right => point.x <= bounds.right(),
            Edge::Top => point.y >= bounds.y,
            Edge::Bottom => point.y <= bounds.bottom(),
        }
    }
    fn intersection(edge: Edge, a: Point, b: Point, bounds: Rect) -> Point {
        match edge {
            Edge::Left | Edge::Right => {
                let x = if matches!(edge, Edge::Left) {
                    bounds.x
                } else {
                    bounds.right()
                };
                let t = (x - a.x) / (b.x - a.x);
                Point::new(x, a.y + t * (b.y - a.y))
            }
            Edge::Top | Edge::Bottom => {
                let y = if matches!(edge, Edge::Top) {
                    bounds.y
                } else {
                    bounds.bottom()
                };
                let t = (y - a.y) / (b.y - a.y);
                Point::new(a.x + t * (b.x - a.x), y)
            }
        }
    }

    let mut output = points.to_vec();
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        if output.is_empty() {
            break;
        }
        let input = std::mem::take(&mut output);
        let mut previous = *input.last().expect("non-empty");
        for current in input {
            let previous_inside = inside(edge, previous, bounds);
            let current_inside = inside(edge, current, bounds);
            if current_inside {
                if !previous_inside {
                    output.push(intersection(edge, previous, current, bounds));
                }
                output.push(current);
            } else if previous_inside {
                output.push(intersection(edge, previous, current, bounds));
            }
            previous = current;
        }
    }
    output
}

/// Liang-Barsky clipping of one segment against the canvas rectangle.
fn clip_segment(a: Point, b: Point, bounds: Rect) -> Option<(Point, Point)> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    let constraints = [
        (-dx, a.x - bounds.x),
        (dx, bounds.right() - a.x),
        (-dy, a.y - bounds.y),
        (dy, bounds.bottom() - a.y),
    ];
    for (p, q) in constraints {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some((
        Point::new(a.x + t0 * dx, a.y + t0 * dy),
        Point::new(a.x + t1 * dx, a.y + t1 * dy),
    ))
}

/// Clips a polyline segment-wise. Disjoint runs are joined in point order;
/// every returned point lies inside the canvas.
fn clip_polyline(points: &[Point], bounds: Rect) -> Vec<Point> {
    fn push_unique(points: &mut Vec<Point>, point: Point) {
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    let mut output = Vec::new();
    for pair in points.windows(2) {
        if let Some((a, b)) = clip_segment(pair[0], pair[1], bounds) {
            push_unique(&mut output, a);
            push_unique(&mut output, b);
        }
    }
    if points.len() == 1 && bounds.contains(points[0].x, points[0].y) {
        output.push(points[0]);
    }
    output
}

fn point_in_polygon(points: &[Point], x: f32, y: f32) -> bool {
    if points.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut previous = points[points.len() - 1];
    for current in points {
        let (xi, yi) = (current.x, current.y);
        let (xj, yj) = (previous.x, previous.y);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = *current;
    }
    inside
}

fn distance_to_segment(point: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return ((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt();
    }
    let t = (((point.x - a.x) * dx + (point.y - a.y) * dy) / length_squared).clamp(0.0, 1.0);
    let x = a.x + t * dx;
    let y = a.y + t * dy;
    ((point.x - x).powi(2) + (point.y - y).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_project::{LayoutCell, Transform};
    use std::collections::BTreeMap;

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
            geometry: Geometry::Rectangle(LayoutRect::new(min_x, min_y, max_x, max_y).unwrap()),
        }
    }

    fn cell(name: &str, shapes: Vec<LayoutShape>, instances: Vec<Instance>) -> LayoutCell {
        LayoutCell {
            labels: Vec::new(),
            name: name.to_string(),
            shapes,
            instances,
        }
    }

    fn instance(name: &str, cell: &str, origin: (i64, i64), transform: Transform) -> Instance {
        Instance {
            name: name.to_string(),
            cell: cell.to_string(),
            origin,
            transform,
        }
    }

    fn layout(top: &str, cells: Vec<LayoutCell>) -> Layout {
        let mut map = BTreeMap::new();
        for cell in cells {
            map.insert(cell.name.clone(), cell);
        }
        Layout {
            name: "TEST".to_string(),
            dbu_in_meters: 1e-9,
            top: top.to_string(),
            cells: map,
        }
    }

    /// Integer viewport: one DBU per pixel with a margin so negatives fit.
    fn centered() -> Viewport {
        Viewport::new(500.0, 500.0, 1.0, 250.0, 250.0)
    }

    fn assert_bbox(bbox: Rect, min_x: f32, min_y: f32, max_x: f32, max_y: f32) {
        let message = format!("{bbox:?}");
        assert!((bbox.x - min_x).abs() < 1e-3, "{message}");
        assert!((bbox.y - min_y).abs() < 1e-3, "{message}");
        assert!((bbox.right() - max_x).abs() < 1e-3, "{message}");
        assert!((bbox.bottom() - max_y).abs() < 1e-3, "{message}");
    }

    #[test]
    fn all_eight_transforms_map_a_known_rectangle() {
        let leaf = cell("LEAF", vec![rectangle(1, 0, 10, 20, 30, 50)], Vec::new());
        let transforms = [
            Transform::R0,
            Transform::R90,
            Transform::R180,
            Transform::R270,
            Transform::MX,
            Transform::MY,
            Transform::MXR90,
            Transform::MYR90,
        ];
        let top = cell(
            "TOP",
            Vec::new(),
            transforms
                .iter()
                .enumerate()
                .map(|(index, transform)| {
                    instance(&format!("inst{index}"), "LEAF", (0, 0), *transform)
                })
                .collect(),
        );
        let scene = LayoutScene::build(&layout("TOP", vec![leaf, top]), "TOP", centered());
        assert_eq!(scene.shapes().len(), 8);
        // Each occurrence row (after the top row) carries its own transform.
        assert_eq!(scene.instances().len(), 9);
        assert_eq!(scene.instances()[0].transform(), None);
        for (index, transform) in transforms.iter().enumerate() {
            assert_eq!(
                scene.instances()[index + 1].transform(),
                Some(*transform),
                "occurrence row for inst{index}"
            );
        }

        // Expected layout-space bboxes (before the +250 canvas offset).
        let expected = [
            (10.0, 20.0, 30.0, 50.0),     // R0
            (-50.0, 10.0, -20.0, 30.0),   // R90: (x, y) -> (-y, x)
            (-30.0, -50.0, -10.0, -20.0), // R180
            (20.0, -30.0, 50.0, -10.0),   // R270: (x, y) -> (y, -x)
            (10.0, -50.0, 30.0, -20.0),   // MX: (x, y) -> (x, -y)
            (-30.0, 20.0, -10.0, 50.0),   // MY: (x, y) -> (-x, y)
            (20.0, 10.0, 50.0, 30.0),     // MXR90: (x, y) -> (y, x)
            (-50.0, -30.0, -20.0, -10.0), // MYR90: (x, y) -> (-y, -x)
        ];
        for (index, (min_x, min_y, max_x, max_y)) in expected.into_iter().enumerate() {
            let shape = scene
                .shapes()
                .iter()
                .find(|shape| shape.instance_path() == [format!("inst{index}")].as_slice())
                .expect("shape for transform");
            assert_bbox(
                shape.bbox(),
                min_x + 250.0,
                250.0 - max_y,
                max_x + 250.0,
                250.0 - min_y,
            );
        }
    }

    #[test]
    fn nested_instance_transforms_compose() {
        let leaf = cell("LEAF", vec![rectangle(1, 0, 10, 20, 30, 50)], Vec::new());
        let mid = cell(
            "MID",
            Vec::new(),
            vec![instance("leaf", "LEAF", (5, 5), Transform::R0)],
        );
        let top = cell(
            "TOP",
            Vec::new(),
            vec![instance("mid", "MID", (100, 0), Transform::R90)],
        );
        let scene = LayoutScene::build(&layout("TOP", vec![leaf, mid, top]), "TOP", centered());
        let shape = &scene.shapes()[0];
        // LEAF (10,20)-(30,50) +5 -> (15,25)-(35,55); R90 -> (-25,15)-(-55,35);
        // +100 -> (75,15)-(45,35).
        assert_bbox(
            shape.bbox(),
            45.0 + 250.0,
            250.0 - 35.0,
            75.0 + 250.0,
            250.0 - 15.0,
        );
        assert_eq!(shape.cell_path_text(), "TOP / MID / LEAF");
        assert_eq!(shape.instance_path(), ["mid", "leaf"]);
        assert_eq!(shape.depth(), 2);
        // The unclipped layout-space centre follows the same composed
        // transform: bbox (45,15)-(75,35), centre (60,25) — this is the
        // routing terminal the workbench reads for an associated shape.
        assert_eq!(
            shape.layout_bbox(),
            LayoutRect::new(45, 15, 75, 35).unwrap()
        );
        assert_eq!(shape.layout_center(), (60, 25));
    }

    #[test]
    fn depth_cap_stops_recursion() {
        let mut cells = Vec::new();
        for depth in 0..=MAX_DEPTH + 3 {
            let instances = if depth < MAX_DEPTH + 3 {
                vec![instance(
                    "next",
                    &format!("C{}", depth + 1),
                    (10, 0),
                    Transform::R0,
                )]
            } else {
                Vec::new()
            };
            cells.push(cell(
                &format!("C{depth}"),
                vec![rectangle(1, 0, 0, 0, 5, 5)],
                instances,
            ));
        }
        let scene = LayoutScene::build(&layout("C0", cells), "C0", centered());
        assert_eq!(scene.shapes().len(), MAX_DEPTH + 1);
        assert_eq!(scene.shapes().last().unwrap().depth(), MAX_DEPTH);
        assert_eq!(scene.instances().len(), MAX_DEPTH + 1);
        assert!(scene.truncated());
    }

    #[test]
    fn depth_twelve_shapes_are_drawn() {
        // Deep XL hierarchies nest past the old bound of 8: a leaf at
        // depth 12 (below the current cap of 16) must flatten fully.
        assert_eq!(MAX_DEPTH, 16);
        let mut cells = Vec::new();
        for depth in 0..=12 {
            let instances = if depth < 12 {
                vec![instance(
                    "next",
                    &format!("C{}", depth + 1),
                    (10, 0),
                    Transform::R0,
                )]
            } else {
                Vec::new()
            };
            cells.push(cell(
                &format!("C{depth}"),
                vec![rectangle(1, 0, 0, 0, 5, 5)],
                instances,
            ));
        }
        let scene = LayoutScene::build(&layout("C0", cells), "C0", centered());
        assert_eq!(scene.shapes().len(), 13);
        assert!(
            scene.shapes().iter().any(|shape| shape.depth() == 12),
            "shape at depth 12 (past the old bound of 8) is drawn"
        );
        assert!(!scene.truncated());
    }

    /// Builds through the private `build_from` seam with a small
    /// flattened-shape budget (the builder's `max_flattened_shapes`
    /// field), so over-cap fixtures stay tiny instead of needing over a
    /// million shapes to exercise the production cap.
    fn build_with_cap(layout: &Layout, top: &str, viewport: Viewport, cap: usize) -> LayoutScene {
        LayoutScene::build_from(
            layout,
            top,
            vec![top.to_string()],
            Vec::new(),
            viewport,
            cap,
        )
    }

    /// Binary branching fixture: levels `L0..=levels`, `shapes_per_cell`
    /// copies of a 5x5 rectangle per cell, instances `a` (x+0) and `b`
    /// (x+100) to the next level. Uncapped it visits `2^(levels+1) - 1`
    /// cells, all inside a 2000px identity viewport.
    fn branching_layout(levels: usize, shapes_per_cell: usize) -> Layout {
        let mut cells = Vec::new();
        for level in 0..=levels {
            let shapes = (0..shapes_per_cell)
                .map(|_| rectangle(1, 0, 0, 0, 5, 5))
                .collect();
            let instances = if level < levels {
                vec![
                    instance("a", &format!("L{}", level + 1), (0, 0), Transform::R0),
                    instance("b", &format!("L{}", level + 1), (100, 0), Transform::R0),
                ]
            } else {
                Vec::new()
            };
            cells.push(cell(&format!("L{level}"), shapes, instances));
        }
        layout("L0", cells)
    }

    #[test]
    fn flattened_cap_stops_branching_walk_at_deterministic_prefix() {
        let source = branching_layout(6, 1);
        let viewport = Viewport::identity(2000.0, 2000.0);
        let uncapped = LayoutScene::build(&source, "L0", viewport);
        assert_eq!(uncapped.shapes().len(), 127);
        assert!(!uncapped.truncated());

        // Depth-first prefix of 10: down the `a` spine to the leaf, its
        // `b` sibling, then the `b` child of the depth-4 node and its `a`
        // leaf. The cap cuts the walk there, mid-tree.
        let scene = build_with_cap(&source, "L0", viewport, 10);
        assert_eq!(scene.shapes().len(), 10);
        assert!(scene.truncated());
        assert_eq!(scene.instances().len(), 10);
        assert_eq!(
            scene.shapes()[9].instance_path(),
            ["a", "a", "a", "a", "b", "a"]
        );
        // Bounds cover only the emitted prefix (at most one `b` offset),
        // not the x=200..600 shapes the uncapped walk would reach.
        assert_bbox(scene.bounds(), 0.0, 1995.0, 105.0, 2000.0);
    }

    #[test]
    fn flattened_cap_bounds_visits_of_an_empty_hierarchy() {
        // No shapes anywhere: the considered-shape count never moves, so
        // the visit/row guard is what bounds the walk.
        let source = branching_layout(6, 0);
        let viewport = Viewport::identity(2000.0, 2000.0);
        let uncapped = LayoutScene::build(&source, "L0", viewport);
        assert_eq!(uncapped.instances().len(), 127);
        assert!(!uncapped.truncated());

        let scene = build_with_cap(&source, "L0", viewport, 10);
        assert!(scene.shapes().is_empty());
        assert_eq!(scene.instances().len(), 10);
        assert!(scene.truncated());
    }

    #[test]
    fn flattened_cap_exact_fit_does_not_truncate() {
        let top = cell(
            "TOP",
            vec![
                rectangle(1, 0, 0, 0, 5, 5),
                rectangle(1, 0, 10, 0, 15, 5),
                rectangle(1, 0, 20, 0, 25, 5),
            ],
            Vec::new(),
        );
        let scene = build_with_cap(
            &layout("TOP", vec![top]),
            "TOP",
            Viewport::identity(100.0, 100.0),
            3,
        );
        assert_eq!(scene.shapes().len(), 3);
        assert!(!scene.truncated());
    }

    #[test]
    fn layout_bounds_cap_returns_the_considered_prefix() {
        let leaf_a = cell("LEAF_A", vec![rectangle(1, 0, 100, 0, 110, 10)], Vec::new());
        let leaf_b = cell("LEAF_B", vec![rectangle(1, 0, 200, 0, 210, 10)], Vec::new());
        let top = cell(
            "TOP",
            vec![rectangle(1, 0, 0, 0, 10, 10)],
            vec![
                instance("a", "LEAF_A", (0, 0), Transform::R0),
                instance("b", "LEAF_B", (0, 0), Transform::R0),
            ],
        );
        let source = layout("TOP", vec![leaf_a, leaf_b, top]);
        let uncapped = layout_bounds(&source, "TOP").unwrap();
        assert_eq!(uncapped.max_x, 210);
        // Cap 2 considers TOP's shape and LEAF_A's shape, then stops
        // before descending to LEAF_B.
        let capped = layout_bounds_with_cap(&source, "TOP", 2).unwrap();
        assert_eq!(
            capped,
            LayoutRect {
                min_x: 0,
                min_y: 0,
                max_x: 110,
                max_y: 10
            }
        );
    }

    #[test]
    fn shapes_are_clipped_to_the_viewport() {
        let shapes = vec![
            rectangle(1, 0, -10, -10, 50, 50),
            rectangle(2, 0, 200, 200, 300, 300),
            rectangle(3, 0, 90, 90, 110, 110),
        ];
        let top = cell("TOP", shapes, Vec::new());
        let scene = LayoutScene::build(
            &layout("TOP", vec![top]),
            "TOP",
            Viewport::identity(100.0, 100.0),
        );
        assert_eq!(scene.shapes().len(), 2);
        assert_bbox(scene.shapes()[0].bbox(), 0.0, 50.0, 50.0, 100.0);
        assert_bbox(scene.shapes()[1].bbox(), 90.0, 0.0, 100.0, 10.0);
        assert_eq!(scene.visible_layers().to_vec(), [(1, 0), (3, 0)]);
    }

    #[test]
    fn polygons_and_polylines_are_clipped_to_the_viewport() {
        let polygon = LayoutShape {
            layer: 4,
            datatype: 1,
            geometry: Geometry::Polygon(vec![(-50, 50), (50, -50), (150, 50)]),
        };
        let path = LayoutShape {
            layer: 5,
            datatype: 2,
            geometry: Geometry::Path {
                points: vec![(-20, 50), (50, 50), (120, 50)],
                width: 4,
            },
        };
        let top = cell("TOP", vec![polygon, path], Vec::new());
        let scene = LayoutScene::build(
            &layout("TOP", vec![top]),
            "TOP",
            Viewport::identity(100.0, 100.0),
        );
        assert_eq!(scene.shapes().len(), 2);
        for shape in scene.shapes() {
            match shape.geometry() {
                SceneGeometry::Polygon { points } => {
                    assert!(points.len() >= 3);
                    for point in points {
                        assert!((0.0..=100.0).contains(&point.x), "{point:?}");
                        assert!((0.0..=100.0).contains(&point.y), "{point:?}");
                    }
                }
                SceneGeometry::Polyline { points, .. } => {
                    assert!(points.len() >= 2);
                    for point in points {
                        assert!((0.0..=100.0).contains(&point.x), "{point:?}");
                        assert!((0.0..=100.0).contains(&point.y), "{point:?}");
                    }
                }
                other => panic!("unexpected geometry {other:?}"),
            }
        }
    }

    #[test]
    fn hit_test_returns_the_topmost_shape() {
        let top = cell(
            "TOP",
            vec![
                rectangle(1, 0, 0, 0, 100, 100),
                rectangle(2, 0, 20, 20, 60, 60),
            ],
            Vec::new(),
        );
        let scene = LayoutScene::build(
            &layout("TOP", vec![top]),
            "TOP",
            Viewport::identity(200.0, 200.0),
        );
        // Inside both: the later shape wins.
        assert_eq!(scene.hit_test(40.0, 160.0).unwrap().shape_index(), 1);
        assert_eq!(scene.hit_test(40.0, 160.0).unwrap().layer(), 2);
        // Inside the larger shape only.
        assert_eq!(scene.hit_test(10.0, 190.0).unwrap().shape_index(), 0);
        // Outside every shape.
        assert!(scene.hit_test(150.0, 50.0).is_none());
        // Selection by identity.
        let key = scene.shapes()[1].key();
        assert_eq!(scene.shape(&key).unwrap().layer(), 2);
        assert!(
            scene
                .shape(&ShapeKey::new(vec!["ghost".into()], 0))
                .is_none()
        );
    }

    #[test]
    fn instance_rows_report_the_cell_tree_and_layer_counts() {
        let mid = cell(
            "MID",
            vec![rectangle(1, 0, 0, 0, 10, 10), rectangle(2, 5, 0, 0, 10, 10)],
            Vec::new(),
        );
        let top = cell(
            "TOP",
            vec![rectangle(1, 0, 0, 0, 5, 5)],
            vec![instance("mid", "MID", (0, 0), Transform::R0)],
        );
        let scene = LayoutScene::build(&layout("TOP", vec![mid, top]), "TOP", centered());
        let rows = scene.instances();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path_text(), "TOP");
        assert_eq!(rows[0].cell(), "TOP");
        assert_eq!(rows[0].instance(), None);
        assert_eq!(rows[0].transform(), None, "the top row is placed by none");
        assert_eq!(rows[0].shape_count(), 1);
        assert_eq!(rows[1].path_text(), "TOP/mid");
        assert_eq!(rows[1].cell(), "MID");
        assert_eq!(rows[1].depth(), 1);
        assert_eq!(rows[1].instance(), Some("mid"));
        assert_eq!(rows[1].transform(), Some(Transform::R0));
        assert_eq!(rows[1].layer_counts().get(&(2, 5)), Some(&1));
        assert_eq!(scene.visible_layers().to_vec(), [(1, 0), (2, 5)]);
    }

    #[test]
    fn flattening_is_deterministic() {
        let leaf = cell("LEAF", vec![rectangle(1, 0, 0, 0, 10, 10)], Vec::new());
        let top = cell(
            "TOP",
            vec![rectangle(2, 0, 5, 5, 15, 15)],
            vec![
                instance("a", "LEAF", (0, 0), Transform::R90),
                instance("b", "LEAF", (30, 0), Transform::MY),
            ],
        );
        let source = layout("TOP", vec![leaf, top]);
        let first = LayoutScene::build(&source, "TOP", centered());
        let second = LayoutScene::build(&source, "TOP", centered());
        assert_eq!(first, second);
        let keys: Vec<ShapeKey> = first.shapes().iter().map(ShapeRef::key).collect();
        assert_eq!(
            keys,
            [
                ShapeKey::new(vec![], 0),
                ShapeKey::new(vec!["a".into()], 0),
                ShapeKey::new(vec!["b".into()], 0),
            ]
        );
    }

    #[test]
    fn build_in_cell_shows_only_the_local_subtree_with_absolute_keys() {
        let leaf = cell("LEAF", vec![rectangle(1, 0, 10, 20, 30, 50)], Vec::new());
        let mid = cell(
            "MID",
            vec![rectangle(2, 0, 0, 0, 5, 5)],
            vec![instance("leaf", "LEAF", (100, 0), Transform::R90)],
        );
        let top = cell(
            "TOP",
            vec![rectangle(3, 0, 0, 0, 7, 7)],
            vec![instance("mid", "MID", (500, 500), Transform::R0)],
        );
        let layout = layout("TOP", vec![leaf, mid, top]);
        // Descended into MID: TOP's own shape is gone, MID's shape sits at
        // its local coordinates, LEAF appears unflattened below it (still
        // transformed by its own instance inside MID), and every key keeps
        // its absolute instance path from TOP.
        let scene = LayoutScene::build_in_cell(&layout, "TOP", &["mid".to_string()], centered());
        assert_eq!(scene.shapes().len(), 2);
        assert_eq!(
            scene.shapes()[0].key(),
            ShapeKey::new(vec!["mid".into()], 0)
        );
        assert_eq!(scene.shapes()[0].cell_path_text(), "TOP / MID");
        assert_bbox(scene.shapes()[0].bbox(), 250.0, 245.0, 255.0, 250.0);
        assert_eq!(
            scene.shapes()[1].key(),
            ShapeKey::new(vec!["mid".into(), "leaf".into()], 0)
        );
        assert_eq!(scene.shapes()[1].cell_path_text(), "TOP / MID / LEAF");
        // LEAF local rect (10,20)-(30,50), R90 then +(100,0): (50,10)-(80,30).
        assert_bbox(
            scene.shapes()[1].bbox(),
            50.0 + 250.0,
            250.0 - 30.0,
            80.0 + 250.0,
            250.0 - 10.0,
        );
        assert_eq!(scene.instances()[0].path_text(), "TOP/mid");
        assert_eq!(scene.instances()[1].path_text(), "TOP/mid/leaf");
        // An unresolvable descend path yields an empty scene, not a panic.
        let ghost = LayoutScene::build_in_cell(&layout, "TOP", &["ghost".to_string()], centered());
        assert!(ghost.is_empty());
        assert!(ghost.instances().is_empty());
    }

    #[test]
    fn missing_top_cell_yields_an_empty_scene() {
        let scene = LayoutScene::build(&layout("TOP", Vec::new()), "GHOST", centered());
        assert!(scene.is_empty());
        assert!(scene.instances().is_empty());
        assert!(scene.visible_layers().is_empty());
        assert_eq!(scene.bounds(), Rect::ZERO);
        assert!(!scene.truncated());
    }

    #[test]
    fn fit_scale_does_not_depend_on_position() {
        let square = |x| LayoutRect::new(x, 0, x + 1000, 1000).unwrap();
        let near = Viewport::fit(square(0), 900.0, 700.0, 24.0);
        let far = Viewport::fit(square(1_000_000_000), 900.0, 700.0, 24.0);
        assert_eq!(near.scale, far.scale);
        let width = far.screen_rect(square(1_000_000_000)).unwrap().width;
        assert!((width - 652.0).abs() < 1.0, "{width}");
    }

    #[test]
    fn fitting_a_far_point_keeps_it_centred() {
        let (x, y) = (1_000_000_000, 2_000_000_000);
        let bounds = LayoutRect::new(x, y, x, y).unwrap();
        let position = Viewport::fit(bounds, 900.0, 700.0, 24.0).screen(x.into(), y.into());
        assert!((position.x - 450.0).abs() < 1.0, "{position:?}");
        assert!((position.y - 350.0).abs() < 1.0, "{position:?}");
    }

    #[test]
    fn layout_bounds_reach_a_cell_holding_only_labels() {
        let mut only = cell("TOP", Vec::new(), Vec::new());
        only.labels.push(icstudio_project::LayoutLabel {
            layer: 1,
            texttype: 5,
            position: (10_000, 20_000),
            text: "out".to_string(),
        });
        let bounds = layout_bounds(&layout("TOP", vec![only]), "TOP").unwrap();
        assert_eq!((bounds.min_x, bounds.max_y), (10_000, 20_000));
    }

    #[test]
    fn layout_bounds_cover_every_transformed_shape() {
        let leaf = cell("LEAF", vec![rectangle(1, 0, 10, 20, 30, 50)], Vec::new());
        let top = cell(
            "TOP",
            Vec::new(),
            vec![instance("leaf", "LEAF", (100, 0), Transform::R90)],
        );
        let bounds = layout_bounds(&layout("TOP", vec![leaf, top]), "TOP").unwrap();
        // R90 maps (10,20)-(30,50) to (-50,10)-(-20,30), then +100 on x.
        assert_eq!(
            bounds,
            LayoutRect {
                min_x: 50,
                min_y: 10,
                max_x: 80,
                max_y: 30
            }
        );
        assert!(layout_bounds(&layout("TOP", Vec::new()), "GHOST").is_none());
    }

    /// LEAF (three rectangles on the x axis) under an `out` instance inside
    /// MID; TOP places MID as `b_mid` (source first, y=+100) and `a_mid`
    /// (source second, at the origin), so draw order and sorted chain order
    /// differ on purpose.
    fn flight_fixture() -> Layout {
        let leaf = cell(
            "LEAF",
            vec![
                rectangle(1, 0, 0, 0, 10, 10),
                rectangle(1, 0, 20, 0, 30, 10),
                rectangle(1, 0, 40, 0, 50, 10),
            ],
            Vec::new(),
        );
        let mid = cell(
            "MID",
            Vec::new(),
            vec![instance("out", "LEAF", (100, 0), Transform::R0)],
        );
        let top = cell(
            "TOP",
            Vec::new(),
            vec![
                instance("b_mid", "MID", (0, 100), Transform::R0),
                instance("a_mid", "MID", (0, 0), Transform::R0),
            ],
        );
        layout("TOP", vec![leaf, mid, top])
    }

    fn endpoints(lines: &[FlightLine]) -> Vec<(Point, Point)> {
        lines.iter().map(|line| (line.from, line.to)).collect()
    }

    #[test]
    fn flight_lines_chain_associated_shape_centres_in_sorted_order() {
        let scene = LayoutScene::build(&flight_fixture(), "TOP", Viewport::identity(500.0, 500.0));
        let lines = scene.flight_lines("out");
        // Six associated shapes (instance path contains `out`), chained by
        // ShapeKey order: a_mid/out shapes 0,1,2, then b_mid/out shapes
        // 0,1,2 — the reverse of their draw order.
        let expected = vec![
            (Point::new(105.0, 495.0), Point::new(125.0, 495.0)),
            (Point::new(125.0, 495.0), Point::new(145.0, 495.0)),
            (Point::new(145.0, 495.0), Point::new(105.0, 395.0)),
            (Point::new(105.0, 395.0), Point::new(125.0, 395.0)),
            (Point::new(125.0, 395.0), Point::new(145.0, 395.0)),
        ];
        assert_eq!(endpoints(&lines), expected);
        assert!(lines.iter().all(|line| line.net == "out"));
    }

    #[test]
    fn flight_lines_are_empty_for_an_absent_net() {
        let scene = LayoutScene::build(&flight_fixture(), "TOP", Viewport::identity(500.0, 500.0));
        assert!(scene.flight_lines("missing").is_empty());
        assert!(scene.flight_lines("").is_empty());
    }

    #[test]
    fn flight_lines_are_empty_for_a_single_shape_net() {
        // One shape associated by instance name and (as the only LEAF
        // shape) by leaf cell name: a lone anchor yields no lines and no
        // self-loop.
        let leaf = cell("LEAF", vec![rectangle(1, 0, 0, 0, 10, 10)], Vec::new());
        let top = cell(
            "TOP",
            vec![rectangle(2, 0, 20, 20, 30, 30)],
            vec![instance("out", "LEAF", (100, 0), Transform::R0)],
        );
        let scene = LayoutScene::build(
            &layout("TOP", vec![leaf, top]),
            "TOP",
            Viewport::identity(500.0, 500.0),
        );
        assert!(scene.flight_lines("out").is_empty());
        assert!(scene.flight_lines("LEAF").is_empty());
    }

    #[test]
    fn flight_lines_use_the_instance_origin_for_a_bare_associated_instance() {
        // `out` under MID places an empty cell, so that occurrence has no
        // shape centre to anchor; its composed origin (30, 40) anchors the
        // chain after the one associated shape centre at (105, 5).
        let empty = cell("EMPTY", Vec::new(), Vec::new());
        let leaf = cell("LEAF", vec![rectangle(1, 0, 0, 0, 10, 10)], Vec::new());
        let mid = cell(
            "MID",
            Vec::new(),
            vec![instance("out", "EMPTY", (30, 40), Transform::R0)],
        );
        let top = cell(
            "TOP",
            Vec::new(),
            vec![
                instance("out", "LEAF", (100, 0), Transform::R0),
                instance("mid", "MID", (0, 0), Transform::R0),
            ],
        );
        let scene = LayoutScene::build(
            &layout("TOP", vec![empty, leaf, mid, top]),
            "TOP",
            Viewport::identity(500.0, 500.0),
        );
        let lines = scene.flight_lines("out");
        assert_eq!(
            endpoints(&lines),
            vec![(Point::new(105.0, 495.0), Point::new(30.0, 460.0))]
        );
    }

    #[test]
    fn flight_lines_follow_the_viewport_mapping() {
        // Same fixture through a scaled/translated viewport (the zoom/pan
        // path rebuilds the scene with a new viewport): layout centre
        // (105, 5) maps to (105*2+10, 980-5*2) = (220, 970).
        let scene = LayoutScene::build(
            &flight_fixture(),
            "TOP",
            Viewport::new(1000.0, 1000.0, 2.0, 10.0, 980.0),
        );
        let lines = scene.flight_lines("out");
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0].from, Point::new(220.0, 970.0));
        assert_eq!(lines[0].to, Point::new(260.0, 970.0));
    }

    #[test]
    fn flight_lines_are_clipped_to_the_canvas() {
        // The same fixture zoomed in on layout (100, 50): no shape shows, and
        // the two `out` instance origins are fifty million pixels above and
        // below the canvas.
        let viewport = Viewport::new(900.0, 700.0, 1.0e6, 450.0 - 100.0e6, 350.0 + 50.0e6);
        let scene = LayoutScene::build(&flight_fixture(), "TOP", viewport);
        let lines = scene.flight_lines("out");
        assert!(!lines.is_empty(), "a line must cross the canvas");
        for line in lines {
            for point in [line.from, line.to] {
                assert!((-1.0..=901.0).contains(&point.x), "{point:?}");
                assert!((-1.0..=701.0).contains(&point.y), "{point:?}");
            }
            assert!(line.dashes().len() < 200);
        }
    }

    #[test]
    fn flight_line_dashes_split_with_gaps() {
        // Horizontal: dashes of 6 separated by gaps of 4, the last dash
        // truncated at the endpoint.
        let line = FlightLine {
            from: Point::new(0.0, 0.0),
            to: Point::new(25.0, 0.0),
            net: "out".to_string(),
        };
        assert_eq!(
            line.dashes(),
            vec![
                (Point::new(0.0, 0.0), Point::new(6.0, 0.0)),
                (Point::new(10.0, 0.0), Point::new(16.0, 0.0)),
                (Point::new(20.0, 0.0), Point::new(25.0, 0.0)),
            ]
        );
        // Diagonal 3-4-5 direction: unit (0.6, 0.8), total length 25.
        let diagonal = FlightLine {
            from: Point::new(0.0, 0.0),
            to: Point::new(15.0, 20.0),
            net: "out".to_string(),
        };
        let dashes = diagonal.dashes();
        assert_eq!(dashes.len(), 3);
        assert_eq!(dashes[0].0, Point::new(0.0, 0.0));
        assert!((dashes[0].1.x - 3.6).abs() < 1e-4);
        assert!((dashes[0].1.y - 4.8).abs() < 1e-4);
        assert_eq!(dashes[2].1, Point::new(15.0, 20.0));
        // Shorter than one dash: a single dash; zero length: none.
        let short = FlightLine {
            from: Point::new(1.0, 1.0),
            to: Point::new(4.0, 1.0),
            net: "out".to_string(),
        };
        assert_eq!(
            short.dashes(),
            vec![(Point::new(1.0, 1.0), Point::new(4.0, 1.0))]
        );
        let degenerate = FlightLine {
            from: Point::new(2.0, 2.0),
            to: Point::new(2.0, 2.0),
            net: "out".to_string(),
        };
        assert!(degenerate.dashes().is_empty());
    }

    #[test]
    fn fit_keeps_content_inside_the_padded_viewport() {
        let bounds = LayoutRect::new(100, 100, 500, 300).unwrap();
        let viewport = Viewport::fit(bounds, 400.0, 300.0, 10.0);
        let min = viewport.screen(100, 100);
        let max = viewport.screen(500, 300);
        assert!(min.x >= 9.9 && min.y >= 9.9, "{min:?}");
        assert!(max.x <= 390.1 && max.y <= 290.1, "{max:?}");
    }

    #[test]
    fn fit_centers_layouts_and_fills_limiting_axis_in_900x700() {
        // Wide layout limited by X axis
        let wide = LayoutRect::new(-1200, 400, 2800, 1400).unwrap();
        let wide_vp = Viewport::fit(wide, 900.0, 700.0, 24.0);
        let w_min = wide_vp.screen(wide.min_x.into(), wide.min_y.into());
        let w_max = wide_vp.screen(wide.max_x.into(), wide.max_y.into());
        let w_cx = (w_min.x + w_max.x) * 0.5;
        let w_cy = (w_min.y + w_max.y) * 0.5;
        assert!((w_cx - 450.0).abs() < 0.05, "wide center x={w_cx}");
        assert!((w_cy - 350.0).abs() < 0.05, "wide center y={w_cy}");
        let w_span_x = w_max.x - w_min.x;
        assert!(
            (900.0 * 0.80..=900.0 - 47.9).contains(&w_span_x),
            "wide limiting X span {w_span_x} should fill >=80% of 900px"
        );

        // Tall layout limited by Y axis
        let tall = LayoutRect::new(500, -500, 1500, 4500).unwrap();
        let tall_vp = Viewport::fit(tall, 900.0, 700.0, 24.0);
        let t_min = tall_vp.screen(tall.min_x.into(), tall.min_y.into());
        let t_max = tall_vp.screen(tall.max_x.into(), tall.max_y.into());
        let t_cx = (t_min.x + t_max.x) * 0.5;
        let t_cy = (t_min.y + t_max.y) * 0.5;
        assert!((t_cx - 450.0).abs() < 0.05, "tall center x={t_cx}");
        assert!((t_cy - 350.0).abs() < 0.05, "tall center y={t_cy}");
        let t_span_y = t_min.y - t_max.y;
        assert!(
            (700.0 * 0.80..=700.0 - 47.9).contains(&t_span_y),
            "tall limiting Y span {t_span_y} should fill >=80% of 700px"
        );
    }

    #[test]
    fn fit_with_min_span_keeps_drc_marker_centered_with_context() {
        let marker = LayoutRect::new(1000, 2000, 1020, 2020).unwrap();
        let vp = Viewport::fit_with_min_span(marker, 900.0, 700.0, 24.0, 2000);
        let min = vp.screen(marker.min_x.into(), marker.min_y.into());
        let max = vp.screen(marker.max_x.into(), marker.max_y.into());
        let cx = (min.x + max.x) * 0.5;
        let cy = (min.y + max.y) * 0.5;
        assert!((cx - 450.0).abs() < 0.05, "marker center x={cx}");
        assert!((cy - 350.0).abs() < 0.05, "marker center y={cy}");
        // Marker is 20 dbu out of min_span 2000 dbu (~1% of fitted height), leaving generous context.
        assert!(
            max.x - min.x < 20.0,
            "marker span too large: {:?}",
            max.x - min.x
        );
        assert!(
            min.y - max.y < 20.0,
            "marker span too large: {:?}",
            min.y - max.y
        );
    }

    #[test]
    fn screen_rect_maps_and_clips_layout_rectangles() {
        let viewport = Viewport::identity(100.0, 100.0);
        assert_eq!(
            viewport.screen_rect(LayoutRect::new(10, 20, 30, 50).unwrap()),
            Some(Rect::new(10.0, 50.0, 20.0, 30.0))
        );
        // Partially outside: the shared interior is kept.
        assert_eq!(
            viewport.screen_rect(LayoutRect::new(-50, -50, 50, 50).unwrap()),
            Some(Rect::new(0.0, 50.0, 50.0, 50.0))
        );
        // Entirely outside: nothing to draw.
        assert_eq!(
            viewport.screen_rect(LayoutRect::new(200, 200, 300, 300).unwrap()),
            None
        );
        // A degenerate marker survives with zero size.
        assert_eq!(
            viewport.screen_rect(LayoutRect::new(10, 10, 10, 10).unwrap()),
            Some(Rect::new(10.0, 90.0, 0.0, 0.0))
        );
    }

    #[test]
    fn labels_follow_their_instance_transform() {
        let mut leaf = cell("LEAF", Vec::new(), Vec::new());
        leaf.labels.push(icstudio_project::LayoutLabel {
            layer: 67,
            texttype: 5,
            position: (10, 20),
            text: "A".to_string(),
        });
        let top = cell(
            "TOP",
            Vec::new(),
            vec![instance("leaf", "LEAF", (100, 0), Transform::MX)],
        );
        let scene = LayoutScene::build(&layout("TOP", vec![leaf, top]), "TOP", centered());
        // (10, 20) mirrored about X is (10, -20); +100 in x; +250 canvas.
        assert_eq!(
            scene.labels(),
            [SceneLabel {
                layer: 67,
                texttype: 5,
                text: "A".to_string(),
                position: centered().screen(110, -20),
            }]
        );
        assert_eq!(scene.visible_layers(), [(67, 5)]);
    }
}
