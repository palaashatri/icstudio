//! Flattening, net extraction, and device recognition.
//!
//! The hierarchy is walked from the top cell carrying the chain of instance
//! transforms, exactly like the DRC engine. Polygons keep their exact
//! vertices and paths keep their exact stroked footprint: connectivity
//! (including labels and contact bridging) is decided by exact shape
//! intersection/touching, so a shape that meets only a polygon's bounding
//! rectangle — for example one sitting in the notch of an L — does not
//! connect to that polygon's net. Rectangles stay on the exact rectangle
//! paths below whenever both shapes are rectangles. Boundaries are closed
//! sets: sharing an edge or a single corner counts as touching.
//!
//! Connectivity is a union-find over flattened shapes. Shapes on the same
//! layer/datatype merge when they touch or overlap. A contact merges every
//! shape it touches, so it bridges the layers it is drawn across. Diffusion is
//! cut by gate shapes before the union: the channel under a gate is not a
//! conductor, so the two sides of a MOSFET stay separate nets. When the
//! diffusion or a gate is a polygon, the cut is an exact y-slab decomposition
//! of diffusion-minus-gates into rational trapezoids; a path diffusion or
//! path gate falls back to cutting the path's bounding rectangle (bounded
//! case, documented in `build`). Resistor bodies and capacitor markers are
//! devices, not conductors, so they never merge the nets they touch.
//!
//! P-type (`pdiffusion`) and n-type (`ndiffusion`) diode material is cut by
//! the opposite material in exactly the same three ways (rectangle
//! subtraction, the polygon slab decomposition, or the bounded path
//! rectangle fallback), so the positive-area overlap of a p/n pair — the
//! junction — belongs to neither conducting piece, and the exclusive
//! remainder of each shape keeps that shape's own net. A gate never cuts
//! p/n material and a p/n shape is never MOSFET diffusion: the pairing is
//! strictly `pdiffusion` × `ndiffusion`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use icstudio_geometry::{Fraction, PathGeometry, Polygon, intersection_area};
use icstudio_netlist::DeviceKind;
use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::LvsError;
use crate::deck::{Role, RuleDeck};
use crate::report::{Mismatch, MismatchKind};

/// Length of one micrometre in metres, the unit of deck densities.
const MICRON_METERS: f64 = 1e-6;
/// One femtofarad in farads.
const FEMTOFARAD: f64 = 1e-15;

/// Terminal role of an extracted device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalRole {
    Drain,
    Gate,
    Source,
    Bulk,
    /// First terminal of a two-terminal device (SPICE `n+`, higher end).
    Plus,
    /// Second terminal of a two-terminal device (SPICE `n-`, lower end).
    Minus,
    /// Diode anode: the net of the p-type (`pdiffusion`) exclusive region.
    Anode,
    /// Diode cathode: the net of the n-type (`ndiffusion`) exclusive region.
    Cathode,
}

impl TerminalRole {
    /// Canonical spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TerminalRole::Drain => "drain",
            TerminalRole::Gate => "gate",
            TerminalRole::Source => "source",
            TerminalRole::Bulk => "bulk",
            TerminalRole::Plus => "plus",
            TerminalRole::Minus => "minus",
            TerminalRole::Anode => "anode",
            TerminalRole::Cathode => "cathode",
        }
    }
}

/// One extracted net: a connected group of shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedNet {
    /// Dense net index in extraction order.
    pub id: usize,
    /// Label name when a label touches the net, else `N$<id>`.
    pub name: String,
    /// Whether the name came from a label instead of being generated.
    pub labelled: bool,
    /// Number of flattened shapes in the net.
    pub shapes: usize,
}

impl ExtractedNet {
    /// One compact JSON object.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"name\":\"{}\",\"labelled\":{},\"shapes\":{}}}",
            crate::report::escape(&self.name),
            self.labelled,
            self.shapes
        )
    }
}

/// One recognised device.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedDevice {
    /// Deterministic id: `M0`, `M1`, ... for MOSFETs, `R0`, ... for resistors,
    /// `C0`, ... for capacitors, `D0`, ... for diodes, each in geometric order.
    pub id: String,
    /// Device class.
    pub kind: DeviceKind,
    /// Terminals in role order.
    pub terminals: Vec<(TerminalRole, usize)>,
    /// Channel width in database units (MOSFETs only).
    pub width_dbu: Option<i64>,
    /// Channel length in database units (MOSFETs only).
    pub length_dbu: Option<i64>,
    /// Model name: the deck binding name for R/C, `None` for MOSFETs and
    /// diodes (no single deck binding is the SPICE model name).
    pub model: Option<String>,
    /// Device value in SI units: ohms for resistors, farads for capacitors,
    /// `None` for MOSFETs and diodes. A diode's junction area is never
    /// reported here: it is not an ohms/farads value, and the netlist
    /// `area=` parameter it might be compared against is a dimensionless
    /// saturation-current scaler, not an area in m² (see the `netlist`
    /// module).
    pub value: Option<f64>,
}

impl ExtractedDevice {
    /// The net of a terminal, when it is present.
    pub fn terminal(&self, role: TerminalRole) -> Option<usize> {
        self.terminals
            .iter()
            .find(|(candidate, _)| *candidate == role)
            .map(|(_, net)| *net)
    }

    /// One compact JSON object; net ids are rendered through `nets`.
    pub fn to_json(&self, nets: &[ExtractedNet]) -> String {
        let terminals = self
            .terminals
            .iter()
            .map(|(role, net)| {
                format!(
                    "\"{}\":\"{}\"",
                    role.as_str(),
                    crate::report::escape(&nets[*net].name)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"id\":\"{}\",\"kind\":\"{}\",\"model\":{},\"w\":{},\"l\":{},\"value\":{},\"terminals\":{{{terminals}}}}}",
            crate::report::escape(&self.id),
            self.kind.canonical_name(),
            optional_text(&self.model),
            optional_number(self.width_dbu.map(|value| value as f64)),
            optional_number(self.length_dbu.map(|value| value as f64)),
            optional_number(self.value),
        )
    }
}

fn optional_text(value: &Option<String>) -> String {
    match value {
        Some(text) => format!("\"{}\"", crate::report::escape(text)),
        None => "null".to_string(),
    }
}

fn optional_number(value: Option<f64>) -> String {
    match value {
        Some(number) => format!("{number}"),
        None => "null".to_string(),
    }
}

/// Everything the extractor produced from one layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Extraction {
    /// Nets in deterministic order.
    pub nets: Vec<ExtractedNet>,
    /// Devices in deterministic order.
    pub devices: Vec<ExtractedDevice>,
    /// Label conflicts that make the extraction ambiguous.
    pub conflicts: Vec<Mismatch>,
}

/// Exact flattened geometry of one shape or connectivity node.
///
/// Rectangles and polygons use the integer kernels in `icstudio-geometry`;
/// paths keep their stroked footprint. Diffusion pieces cut from a polygon
/// gate/diffusion pair are rational trapezoids from the y-slab decomposition
/// in [`slab_diff_minus_gates`]. Every variant also carries its bounding
/// rectangle separately (on [`FlatShape`] / [`Node`]) for ordering, messages,
/// and the bounded rectangle fallbacks.
#[derive(Debug, Clone)]
enum ExactGeom {
    Rect(Rect),
    Polygon(Polygon),
    Path(PathGeometry),
    Rational(Vec<(Fraction, Fraction)>),
}

impl ExactGeom {
    /// This geometry as an integer polygon, when it is a rectangle or a
    /// polygon with positive area. Degenerate rectangles (zero extent) have
    /// no polygon form and return `None`.
    fn as_polygon(&self) -> Option<Polygon> {
        match self {
            ExactGeom::Rect(rect) => {
                let points = [
                    (rect.min_x, rect.min_y),
                    (rect.max_x, rect.min_y),
                    (rect.max_x, rect.max_y),
                    (rect.min_x, rect.max_y),
                ];
                Polygon::new(points.to_vec()).ok()
            }
            ExactGeom::Polygon(polygon) => Some(polygon.clone()),
            ExactGeom::Path(_) | ExactGeom::Rational(_) => None,
        }
    }

    /// Vertices as exact rationals (rectangles and polygons only).
    fn rational_points(&self) -> Option<Vec<(Fraction, Fraction)>> {
        match self {
            ExactGeom::Rect(rect) => Some(
                [
                    (rect.min_x, rect.min_y),
                    (rect.max_x, rect.min_y),
                    (rect.max_x, rect.max_y),
                    (rect.min_x, rect.max_y),
                ]
                .iter()
                .map(|&(x, y)| (Fraction::from_integer(x), Fraction::from_integer(y)))
                .collect(),
            ),
            ExactGeom::Polygon(polygon) => Some(
                polygon
                    .points()
                    .iter()
                    .map(|&(x, y)| (Fraction::from_integer(x), Fraction::from_integer(y)))
                    .collect(),
            ),
            ExactGeom::Path(_) | ExactGeom::Rational(_) => None,
        }
    }
}

/// One flattened shape with its deck binding.
struct FlatShape {
    spec: usize,
    geom: ExactGeom,
    /// Bounding rectangle in flattened coordinates (ordering, messages, and
    /// the bounded fallbacks only; connectivity never uses it alone).
    rect: Rect,
    cell: String,
    path: String,
}

/// Extracts nets and devices from `layout` under `deck`.
///
/// The layout is validated first (hierarchy DAG, geometry, names).
pub fn extract(layout: &Layout, deck: &RuleDeck) -> Result<Extraction, LvsError> {
    layout.validate()?;
    let shapes = flatten(layout, deck)?;
    build(shapes, deck, layout.dbu_in_meters)
}

fn flatten(layout: &Layout, deck: &RuleDeck) -> Result<Vec<FlatShape>, LvsError> {
    let mut shapes = Vec::new();
    let mut chain = Vec::new();
    let mut path = Vec::new();
    visit(
        layout,
        deck,
        &layout.top,
        &mut chain,
        &mut path,
        &mut shapes,
    )?;
    Ok(shapes)
}

fn visit(
    layout: &Layout,
    deck: &RuleDeck,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    path: &mut Vec<String>,
    out: &mut Vec<FlatShape>,
) -> Result<(), LvsError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        LvsError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        let Some(spec) = deck.spec_index(shape.layer, shape.datatype) else {
            continue;
        };
        let rect = map_rect(bounding_rect(&shape.geometry), chain)?;
        let geom = flatten_geometry(&shape.geometry, chain)?;
        out.push(FlatShape {
            spec,
            geom,
            rect,
            cell: cell.name.clone(),
            path: path.join("/"),
        });
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        path.push(instance.name.clone());
        visit(layout, deck, &instance.cell, chain, path, out)?;
        path.pop();
        chain.pop();
    }
    Ok(())
}

/// Bounding rectangle of the drawn geometry in cell coordinates.
fn bounding_rect(geometry: &Geometry) -> Rect {
    match geometry {
        Geometry::Rectangle(rect) => *rect,
        Geometry::Path { points, width } => {
            let (min_x, min_y, max_x, max_y) = bounds(points);
            let low = width / 2;
            let high = width - low;
            Rect {
                min_x: min_x.saturating_sub(low),
                min_y: min_y.saturating_sub(low),
                max_x: max_x.saturating_add(high),
                max_y: max_y.saturating_add(high),
            }
        }
        Geometry::Polygon(points) => {
            let (min_x, min_y, max_x, max_y) = bounds(points);
            Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            }
        }
    }
}

fn bounds(points: &[(i64, i64)]) -> (i64, i64, i64, i64) {
    let mut iter = points.iter();
    let Some(&(x, y)) = iter.next() else {
        return (0, 0, 0, 0);
    };
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (x, x, y, y);
    for &(x, y) in iter {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    (min_x, min_y, max_x, max_y)
}

/// Exact flattened geometry of one drawn shape (no bounding reduction).
///
/// Consecutive duplicate polygon vertices (accepted by the project model,
/// rejected by `Polygon::new`) are dropped; a polygon that degenerates below
/// three distinct consecutive vertices keeps its bounding rectangle, the
/// only form left for it.
fn flatten_geometry(
    geometry: &Geometry,
    chain: &[(Transform, (i64, i64))],
) -> Result<ExactGeom, LvsError> {
    match geometry {
        Geometry::Rectangle(rect) => Ok(ExactGeom::Rect(map_rect(*rect, chain)?)),
        Geometry::Path { points, width } => {
            let mapped = points
                .iter()
                .map(|&(x, y)| map_point(x, y, chain))
                .collect::<Result<Vec<_>, _>>()?;
            let path = PathGeometry::new(mapped, *width)
                .map_err(|e| LvsError(format!("invalid flattened path geometry: {e}")))?;
            Ok(ExactGeom::Path(path))
        }
        Geometry::Polygon(points) => {
            let mut mapped: Vec<(i64, i64)> = Vec::with_capacity(points.len());
            for &(x, y) in points {
                let point = map_point(x, y, chain)?;
                if mapped.last() != Some(&point) {
                    mapped.push(point);
                }
            }
            if mapped.first() == mapped.last() && mapped.len() > 1 {
                mapped.pop();
            }
            match Polygon::new(mapped) {
                Ok(polygon) => Ok(ExactGeom::Polygon(polygon)),
                Err(_) => Ok(ExactGeom::Rect(map_rect(bounding_rect(geometry), chain)?)),
            }
        }
    }
}

/// Maps one cell-coordinate point through the instance chain.
fn map_point(x: i64, y: i64, chain: &[(Transform, (i64, i64))]) -> Result<(i64, i64), LvsError> {
    let (mut x, mut y) = (i128::from(x), i128::from(y));
    for (transform, origin) in chain.iter().rev() {
        (x, y) = apply_transform(*transform, x, y);
        x += i128::from(origin.0);
        y += i128::from(origin.1);
    }
    Ok((to_i64(x, "X")?, to_i64(y, "Y")?))
}

/// Maps a cell-coordinate rectangle through the instance chain.
fn map_rect(rect: Rect, chain: &[(Transform, (i64, i64))]) -> Result<Rect, LvsError> {
    let corners = [
        (rect.min_x, rect.min_y),
        (rect.max_x, rect.min_y),
        (rect.max_x, rect.max_y),
        (rect.min_x, rect.max_y),
    ];
    let (mut min_x, mut min_y) = (i128::MAX, i128::MAX);
    let (mut max_x, mut max_y) = (i128::MIN, i128::MIN);
    for (x, y) in corners {
        let (x, y) = map_point(x, y, chain)?;
        min_x = min_x.min(i128::from(x));
        min_y = min_y.min(i128::from(y));
        max_x = max_x.max(i128::from(x));
        max_y = max_y.max(i128::from(y));
    }
    Ok(Rect {
        min_x: to_i64(min_x, "X")?,
        min_y: to_i64(min_y, "Y")?,
        max_x: to_i64(max_x, "X")?,
        max_y: to_i64(max_y, "Y")?,
    })
}

/// The GDS transform: reflect about the X axis (when mirrored), rotate
/// counterclockwise, in exact quarter turns.
fn apply_transform(transform: Transform, x: i128, y: i128) -> (i128, i128) {
    let (x, y) = match transform {
        Transform::MX | Transform::MY | Transform::MXR90 | Transform::MYR90 => (x, -y),
        Transform::R0 | Transform::R90 | Transform::R180 | Transform::R270 => (x, y),
    };
    match transform {
        Transform::R90 | Transform::MXR90 => (-y, x),
        Transform::R180 | Transform::MY => (-x, -y),
        Transform::R270 | Transform::MYR90 => (y, -x),
        Transform::R0 | Transform::MX => (x, y),
    }
}

fn to_i64(value: i128, axis: &str) -> Result<i64, LvsError> {
    i64::try_from(value).map_err(|_| {
        LvsError(format!(
            "flattened {axis} coordinate {value} does not fit signed 64-bit database units"
        ))
    })
}

/// Closed-rectangle intersection: edge contact counts as touching.
fn touches(a: Rect, b: Rect) -> bool {
    a.min_x <= b.max_x && b.min_x <= a.max_x && a.min_y <= b.max_y && b.min_y <= a.max_y
}

/// Positive-area intersection.
fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let rect = Rect {
        min_x: a.min_x.max(b.min_x),
        min_y: a.min_y.max(b.min_y),
        max_x: a.max_x.min(b.max_x),
        max_y: a.max_y.min(b.max_y),
    };
    if rect.min_x < rect.max_x && rect.min_y < rect.max_y {
        Some(rect)
    } else {
        None
    }
}

/// `rect` minus `cut`: the up-to-four remaining axis-aligned rectangles.
fn subtract(rect: Rect, cut: Rect) -> Vec<Rect> {
    let Some(inter) = overlap(rect, cut) else {
        return vec![rect];
    };
    let mut out = Vec::with_capacity(4);
    if rect.min_x < inter.min_x {
        out.push(Rect {
            min_x: rect.min_x,
            max_x: inter.min_x,
            ..rect
        });
    }
    if inter.max_x < rect.max_x {
        out.push(Rect {
            min_x: inter.max_x,
            max_x: rect.max_x,
            ..rect
        });
    }
    if rect.min_y < inter.min_y {
        out.push(Rect {
            min_y: rect.min_y,
            max_y: inter.min_y,
            ..inter
        });
    }
    if inter.max_y < rect.max_y {
        out.push(Rect {
            min_y: inter.max_y,
            max_y: rect.max_y,
            ..inter
        });
    }
    out
}

fn geom_err(error: icstudio_geometry::GeometryError) -> LvsError {
    LvsError(format!("exact polygon geometry: {error}"))
}

fn project_rect(rect: Rect) -> Result<icstudio_geometry::Rect, LvsError> {
    icstudio_geometry::Rect::new(rect.min_x, rect.min_y, rect.max_x, rect.max_y).map_err(geom_err)
}

/// Exact closed-set touching between two flattened geometries: sharing any
/// point, edge, or area counts. Rectangles use the rectangle predicate,
/// polygons the integer polygon kernel, paths their exact footprint, and
/// rational diffusion pieces exact rational predicates.
fn touches_exact(a: &ExactGeom, b: &ExactGeom) -> Result<bool, LvsError> {
    match (a, b) {
        (ExactGeom::Rect(x), ExactGeom::Rect(y)) => Ok(touches(*x, *y)),
        (ExactGeom::Polygon(p), ExactGeom::Rect(r))
        | (ExactGeom::Rect(r), ExactGeom::Polygon(p)) => {
            p.intersects_rect(&project_rect(*r)?).map_err(geom_err)
        }
        (ExactGeom::Polygon(p), ExactGeom::Polygon(q)) => p.intersects(q).map_err(geom_err),
        (ExactGeom::Path(p), ExactGeom::Rect(r)) | (ExactGeom::Rect(r), ExactGeom::Path(p)) => {
            p.intersects_rect(&project_rect(*r)?).map_err(geom_err)
        }
        (ExactGeom::Path(p), ExactGeom::Polygon(q))
        | (ExactGeom::Polygon(q), ExactGeom::Path(p)) => p.intersects_polygon(q).map_err(geom_err),
        (ExactGeom::Path(p), ExactGeom::Path(q)) => p.intersects_path(q).map_err(geom_err),
        (ExactGeom::Rational(p), ExactGeom::Rational(q)) => rational_polygons_intersect(p, q),
        (ExactGeom::Rational(p), ExactGeom::Path(q))
        | (ExactGeom::Path(q), ExactGeom::Rational(p)) => rational_touches_path(p, q),
        (ExactGeom::Rational(p), other) | (other, ExactGeom::Rational(p)) => {
            let Some(q) = other.rational_points() else {
                return Ok(false);
            };
            rational_polygons_intersect(p, &q)
        }
    }
}

/// Whether a rational diffusion piece touches a path footprint. Rational
/// path pieces are tested exactly; a segment body whose offset is irrational
/// has no rational vertices, so that combination falls back to the path
/// against the piece's integer bounding rectangle (bounded case).
fn rational_touches_path(
    piece: &[(Fraction, Fraction)],
    path: &PathGeometry,
) -> Result<bool, LvsError> {
    let mut pieces = Vec::new();
    for part in path.pieces() {
        match part.rational_vertices() {
            Some(vertices) => pieces.push(vertices),
            None => {
                return path
                    .intersects_rect(&project_rect(rational_bounds_rect(piece))?)
                    .map_err(geom_err);
            }
        }
    }
    for vertices in &pieces {
        if rational_polygons_intersect(piece, vertices)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Integer bounding rectangle enclosing a rational polygon (floor/ceil).
fn rational_bounds_rect(points: &[(Fraction, Fraction)]) -> Rect {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for point in points {
        min_x = min_x.min(point.0.floor());
        min_y = min_y.min(point.1.floor());
        max_x = max_x.max(point.0.ceil());
        max_y = max_y.max(point.1.ceil());
    }
    Rect {
        min_x,
        min_y,
        max_x,
        max_y,
    }
}

fn rational_polygons_intersect(
    a: &[(Fraction, Fraction)],
    b: &[(Fraction, Fraction)],
) -> Result<bool, LvsError> {
    if a.is_empty() || b.is_empty() {
        return Ok(false);
    }
    for point in a {
        if rational_contains(b, *point)? {
            return Ok(true);
        }
    }
    for point in b {
        if rational_contains(a, *point)? {
            return Ok(true);
        }
    }
    for (p, q) in rational_edges(a) {
        for (r, s) in rational_edges(b) {
            if rational_segments_intersect(p, q, r, s)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn rational_edges(
    points: &[(Fraction, Fraction)],
) -> Vec<((Fraction, Fraction), (Fraction, Fraction))> {
    match points.len() {
        0 => Vec::new(),
        1 => vec![(points[0], points[0])],
        2 => vec![(points[0], points[1])],
        count => (0..count)
            .map(|i| (points[i], points[(i + 1) % count]))
            .collect(),
    }
}

/// Even-odd containment of a rational point, boundary included, mirroring
/// `Polygon::contains_point` in exact rational arithmetic.
fn rational_contains(
    polygon: &[(Fraction, Fraction)],
    point: (Fraction, Fraction),
) -> Result<bool, LvsError> {
    let py = point.1;
    match polygon.len() {
        0 => return Ok(false),
        1 => return Ok(polygon[0] == point),
        2 => {
            return Ok(rational_point_on_segment(
                polygon[0],
                polygon[1],
                point,
                rational_orientation(polygon[0], polygon[1], point)?,
            ));
        }
        _ => {}
    }
    let mut inside = false;
    for (a, b) in rational_edges(polygon) {
        let cross = rational_cross(a, b, point)?;
        if cross == Fraction::ZERO && rational_between(a, b, point) {
            return Ok(true);
        }
        if (a.1.cmp(&py) == Ordering::Greater) != (b.1.cmp(&py) == Ordering::Greater)
            && (cross.cmp(&Fraction::ZERO) == Ordering::Greater)
                == (b.1.cmp(&a.1) == Ordering::Greater)
        {
            inside = !inside;
        }
    }
    Ok(inside)
}

fn rational_between(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    point: (Fraction, Fraction),
) -> bool {
    let (lo_x, hi_x) = if a.0.cmp(&b.0) == Ordering::Greater {
        (b.0, a.0)
    } else {
        (a.0, b.0)
    };
    let (lo_y, hi_y) = if a.1.cmp(&b.1) == Ordering::Greater {
        (b.1, a.1)
    } else {
        (a.1, b.1)
    };
    point.0.cmp(&lo_x) != Ordering::Less
        && point.0.cmp(&hi_x) != Ordering::Greater
        && point.1.cmp(&lo_y) != Ordering::Less
        && point.1.cmp(&hi_y) != Ordering::Greater
}

fn rational_point_on_segment(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    point: (Fraction, Fraction),
    orientation: Ordering,
) -> bool {
    orientation == Ordering::Equal && rational_between(a, b, point)
}

/// `(b - a) x (point - a)` as an exact rational.
fn rational_cross(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    point: (Fraction, Fraction),
) -> Result<Fraction, LvsError> {
    b.0.sub(a.0)
        .map_err(geom_err)?
        .mul(point.1.sub(a.1).map_err(geom_err)?)
        .map_err(geom_err)?
        .sub(
            b.1.sub(a.1)
                .map_err(geom_err)?
                .mul(point.0.sub(a.0).map_err(geom_err)?)
                .map_err(geom_err)?,
        )
        .map_err(geom_err)
}

fn rational_orientation(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    point: (Fraction, Fraction),
) -> Result<Ordering, LvsError> {
    Ok(rational_cross(a, b, point)?.cmp(&Fraction::ZERO))
}

fn rational_segments_intersect(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    c: (Fraction, Fraction),
    d: (Fraction, Fraction),
) -> Result<bool, LvsError> {
    let o1 = rational_orientation(a, b, c)?;
    let o2 = rational_orientation(a, b, d)?;
    let o3 = rational_orientation(c, d, a)?;
    let o4 = rational_orientation(c, d, b)?;
    let proper = ((o1 == Ordering::Greater && o2 == Ordering::Less)
        || (o1 == Ordering::Less && o2 == Ordering::Greater))
        && ((o3 == Ordering::Greater && o4 == Ordering::Less)
            || (o3 == Ordering::Less && o4 == Ordering::Greater));
    if proper {
        return Ok(true);
    }
    Ok(rational_point_on_segment(a, b, c, o1)
        || rational_point_on_segment(a, b, d, o2)
        || rational_point_on_segment(c, d, a, o3)
        || rational_point_on_segment(c, d, b, o4))
}

/// Intersection point of two segments in exact rational arithmetic, when
/// they meet in a single point. Parallel and collinear-overlap pairs return
/// `None`: their meeting points are original vertices.
fn segment_intersection_point(
    a: (Fraction, Fraction),
    b: (Fraction, Fraction),
    c: (Fraction, Fraction),
    d: (Fraction, Fraction),
) -> Result<Option<(Fraction, Fraction)>, LvsError> {
    let rx = b.0.sub(a.0).map_err(geom_err)?;
    let ry = b.1.sub(a.1).map_err(geom_err)?;
    let sx = d.0.sub(c.0).map_err(geom_err)?;
    let sy = d.1.sub(c.1).map_err(geom_err)?;
    let denom = rx
        .mul(sy)
        .map_err(geom_err)?
        .sub(ry.mul(sx).map_err(geom_err)?)
        .map_err(geom_err)?;
    if denom == Fraction::ZERO {
        return Ok(None);
    }
    let qpx = c.0.sub(a.0).map_err(geom_err)?;
    let qpy = c.1.sub(a.1).map_err(geom_err)?;
    let t = qpx
        .mul(sy)
        .map_err(geom_err)?
        .sub(qpy.mul(sx).map_err(geom_err)?)
        .map_err(geom_err)?
        .div(denom)
        .map_err(geom_err)?;
    let u = qpx
        .mul(ry)
        .map_err(geom_err)?
        .sub(qpy.mul(rx).map_err(geom_err)?)
        .map_err(geom_err)?
        .div(denom)
        .map_err(geom_err)?;
    let in_unit = |v: Fraction| {
        v.cmp(&Fraction::ZERO) != Ordering::Less && v.cmp(&Fraction::ONE) != Ordering::Greater
    };
    if !in_unit(t) || !in_unit(u) {
        return Ok(None);
    }
    Ok(Some((
        a.0.add(t.mul(rx).map_err(geom_err)?).map_err(geom_err)?,
        a.1.add(t.mul(ry).map_err(geom_err)?).map_err(geom_err)?,
    )))
}

fn rational_point(point: (i64, i64)) -> (Fraction, Fraction) {
    (
        Fraction::from_integer(point.0),
        Fraction::from_integer(point.1),
    )
}

/// Exact bounding box `(min_x, max_x, min_y, max_y)` of the filled
/// intersection of two polygons. The vertices of the intersection region
/// are original vertices inside the other polygon, edge–edge meeting
/// points between the polygons, and self-meeting points of one polygon
/// inside the other, so extrema over those candidates are exact.
fn intersection_bounds(
    a: &Polygon,
    b: &Polygon,
) -> Result<(Fraction, Fraction, Fraction, Fraction), LvsError> {
    let mut candidates: Vec<(Fraction, Fraction)> = Vec::new();
    for point in a.points() {
        if b.contains_point(*point).map_err(geom_err)? {
            candidates.push(rational_point(*point));
        }
    }
    for point in b.points() {
        if a.contains_point(*point).map_err(geom_err)? {
            candidates.push(rational_point(*point));
        }
    }
    for (p, q) in a.edges() {
        for (r, s) in b.edges() {
            if let Some(point) = segment_intersection_point(
                rational_point(p),
                rational_point(q),
                rational_point(r),
                rational_point(s),
            )? {
                candidates.push(point);
            }
        }
    }
    // Self-meeting points of either polygon lying in the other polygon are
    // also vertices of the (even-odd) intersection region.
    for (polygon, other) in [(a, b), (b, a)] {
        let other_points: Vec<(Fraction, Fraction)> =
            other.points().iter().map(|&p| rational_point(p)).collect();
        let edges: Vec<Edge> = polygon.edges().collect();
        for (index, &(p, q)) in edges.iter().enumerate() {
            for &(r, s) in &edges[index + 1..] {
                if let Some(point) = segment_intersection_point(
                    rational_point(p),
                    rational_point(q),
                    rational_point(r),
                    rational_point(s),
                )? && rational_contains(&other_points, point)?
                {
                    candidates.push(point);
                }
            }
        }
    }
    if candidates.is_empty() {
        // Positive-area intersections always produce candidates above; this
        // is only a defensive fallback for degenerate inputs.
        let ab = a.bounds();
        let bb = b.bounds();
        return Ok((
            Fraction::from_integer(ab.min_x.max(bb.min_x)),
            Fraction::from_integer(ab.max_x.min(bb.max_x)),
            Fraction::from_integer(ab.min_y.max(bb.min_y)),
            Fraction::from_integer(ab.max_y.min(bb.max_y)),
        ));
    }
    let mut min_x = candidates[0].0;
    let mut max_x = candidates[0].0;
    let mut min_y = candidates[0].1;
    let mut max_y = candidates[0].1;
    for point in &candidates[1..] {
        min_x = min_x.min(point.0);
        max_x = max_x.max(point.0);
        min_y = min_y.min(point.1);
        max_y = max_y.max(point.1);
    }
    Ok((min_x, max_x, min_y, max_y))
}

/// One boundary edge as its two endpoints.
type Edge = ((i64, i64), (i64, i64));

/// One cross-section interval of a polygon inside a y-slab, bounded by the
/// two non-horizontal edges that define its ends throughout the slab.
#[derive(Clone, Copy)]
struct LineInterval {
    left: Edge,
    right: Edge,
}

impl LineInterval {
    fn x_left_at(&self, y: &Fraction) -> Result<Fraction, LvsError> {
        edge_x_at(self.left, y)
    }

    fn x_right_at(&self, y: &Fraction) -> Result<Fraction, LvsError> {
        edge_x_at(self.right, y)
    }
}

/// X-coordinate of the line through `edge` at height `y`, exact.
fn edge_x_at(edge: Edge, y: &Fraction) -> Result<Fraction, LvsError> {
    let ((ax, ay), (bx, by)) = edge;
    let slope = Fraction::new(
        i128::from(bx) - i128::from(ax),
        i128::from(by) - i128::from(ay),
    )
    .map_err(geom_err)?;
    Fraction::from_integer(ax)
        .add(
            slope
                .mul(y.sub(Fraction::from_integer(ay)).map_err(geom_err)?)
                .map_err(geom_err)?,
        )
        .map_err(geom_err)
}

/// Slab boundaries: every vertex height and every edge–edge meeting height
/// among `polygons`, so inside each open slab every crossing keeps its
/// horizontal order and every interval identity is fixed.
fn critical_ys(polygons: &[&Polygon]) -> Result<BTreeSet<Fraction>, LvsError> {
    let mut ys = BTreeSet::new();
    let mut edges: Vec<Edge> = Vec::new();
    for polygon in polygons {
        for point in polygon.points() {
            ys.insert(Fraction::from_integer(point.1));
        }
        edges.extend(polygon.edges());
    }
    for (index, &(p, q)) in edges.iter().enumerate() {
        for &(r, s) in &edges[index + 1..] {
            if let Some(point) = segment_intersection_point(
                rational_point(p),
                rational_point(q),
                rational_point(r),
                rational_point(s),
            )? {
                ys.insert(point.1);
            }
        }
    }
    Ok(ys)
}

/// Even-odd cross-section intervals of `polygon` inside the slab
/// `(y0, y1)`, evaluated at the interior height `ym`.
fn slab_intervals(
    polygon: &Polygon,
    y0: &Fraction,
    y1: &Fraction,
    ym: &Fraction,
) -> Result<Vec<LineInterval>, LvsError> {
    let mut crossings: Vec<(Fraction, Edge)> = Vec::new();
    for edge in polygon.edges() {
        let ((_, ay), (_, by)) = edge;
        if ay == by {
            continue;
        }
        let low = Fraction::from_integer(ay.min(by));
        let high = Fraction::from_integer(ay.max(by));
        if low.cmp(y0) != Ordering::Greater && high.cmp(y1) != Ordering::Less {
            crossings.push((edge_x_at(edge, ym)?, edge));
        }
    }
    crossings.sort_by_key(|a| a.0);
    let mut intervals = Vec::new();
    for pair in crossings.as_chunks::<2>().0 {
        let width = pair[1].0.sub(pair[0].0).map_err(geom_err)?;
        if width.cmp(&Fraction::ZERO) == Ordering::Greater {
            intervals.push(LineInterval {
                left: pair[0].1,
                right: pair[1].1,
            });
        }
    }
    Ok(intervals)
}

/// Exact trapezoids of `diff` minus every cutter polygon (gates for MOSFET
/// diffusion, opposite-material diffusion for a diode), by a y-slab sweep.
///
/// Slab boundaries are all vertex heights and edge–edge meeting heights of
/// the diffusion and gates, so within a slab the diffusion and gate
/// cross-sections keep a fixed interval structure and each remaining
/// interval sweeps a trapezoid (possibly a triangle) of positive area.
fn slab_diff_minus_gates(
    diff: &Polygon,
    gates: &[Polygon],
) -> Result<Vec<Vec<(Fraction, Fraction)>>, LvsError> {
    let mut polygons: Vec<&Polygon> = vec![diff];
    polygons.extend(gates.iter());
    let ys: Vec<Fraction> = critical_ys(&polygons)?.into_iter().collect();
    let mut pieces = Vec::new();
    for slab in ys.windows(2) {
        let (y0, y1) = (&slab[0], &slab[1]);
        if y0.cmp(y1) != Ordering::Less {
            continue;
        }
        let ym = y0
            .add(*y1)
            .map_err(geom_err)?
            .div(Fraction::TWO)
            .map_err(geom_err)?;
        let diff_intervals = slab_intervals(diff, y0, y1, &ym)?;
        if diff_intervals.is_empty() {
            continue;
        }
        // Gate intervals merged into a sorted union at the slab midpoint.
        let mut gate_cached: Vec<(Fraction, Fraction, LineInterval)> = Vec::new();
        for gate in gates {
            for interval in slab_intervals(gate, y0, y1, &ym)? {
                gate_cached.push((
                    interval.x_left_at(&ym)?,
                    interval.x_right_at(&ym)?,
                    interval,
                ));
            }
        }
        gate_cached.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut gate_union: Vec<(Fraction, Fraction, LineInterval)> = Vec::new();
        for (left_x, right_x, interval) in gate_cached {
            match gate_union.last_mut() {
                Some(last) if left_x.cmp(&last.1) != Ordering::Greater => {
                    if right_x.cmp(&last.1) == Ordering::Greater {
                        last.1 = right_x;
                        last.2.right = interval.right;
                    }
                }
                _ => gate_union.push((left_x, right_x, interval)),
            }
        }
        let gate_intervals: Vec<LineInterval> = gate_union
            .into_iter()
            .map(|(_, _, interval)| interval)
            .collect();

        for diff_interval in diff_intervals {
            let mut current = vec![diff_interval];
            for gate in &gate_intervals {
                let (gate_left, gate_right) = (gate.x_left_at(&ym)?, gate.x_right_at(&ym)?);
                let mut next = Vec::new();
                for piece in current {
                    let (left, right) = (piece.x_left_at(&ym)?, piece.x_right_at(&ym)?);
                    if gate_right.cmp(&left) != Ordering::Greater
                        || gate_left.cmp(&right) != Ordering::Less
                    {
                        next.push(piece);
                        continue;
                    }
                    if gate_left.cmp(&left) == Ordering::Greater {
                        next.push(LineInterval {
                            left: piece.left,
                            right: gate.left,
                        });
                    }
                    if right.cmp(&gate_right) == Ordering::Greater {
                        next.push(LineInterval {
                            left: gate.right,
                            right: piece.right,
                        });
                    }
                }
                current = next;
                if current.is_empty() {
                    break;
                }
            }
            for piece in current {
                let bl = (piece.x_left_at(y0)?, *y0);
                let br = (piece.x_right_at(y0)?, *y0);
                let tr = (piece.x_right_at(y1)?, *y1);
                let tl = (piece.x_left_at(y1)?, *y1);
                let mut quad = vec![bl, br, tr, tl];
                quad.dedup();
                if quad.len() > 1 && quad.first() == quad.last() {
                    quad.pop();
                }
                if quad.len() >= 3 {
                    pieces.push(quad);
                }
            }
        }
    }
    Ok(pieces)
}

/// Exact area of the common intersection of several polygons, by the same
/// slab sweep (used for capacitor plate triples; two-polygon areas use
/// `icstudio_geometry::intersection_area`).
fn common_intersection_area(polygons: &[&Polygon]) -> Result<Fraction, LvsError> {
    if polygons.is_empty() {
        return Ok(Fraction::ZERO);
    }
    let ys: Vec<Fraction> = critical_ys(polygons)?.into_iter().collect();
    let mut total = Fraction::ZERO;
    for slab in ys.windows(2) {
        let (y0, y1) = (&slab[0], &slab[1]);
        if y0.cmp(y1) != Ordering::Less {
            continue;
        }
        let ym = y0
            .add(*y1)
            .map_err(geom_err)?
            .div(Fraction::TWO)
            .map_err(geom_err)?;
        let mut per_polygon: Vec<Vec<LineInterval>> = Vec::new();
        for polygon in polygons {
            per_polygon.push(slab_intervals(polygon, y0, y1, &ym)?);
        }
        let width0 = common_width_at(&per_polygon, y0)?;
        let width1 = common_width_at(&per_polygon, y1)?;
        let height = y1.sub(*y0).map_err(geom_err)?;
        let summed = width0.add(width1).map_err(geom_err)?;
        total = total
            .add(
                height
                    .mul(summed)
                    .map_err(geom_err)?
                    .div(Fraction::TWO)
                    .map_err(geom_err)?,
            )
            .map_err(geom_err)?;
    }
    Ok(total)
}

/// Total length of the common intersection of interval unions at height `y`.
fn common_width_at(per_polygon: &[Vec<LineInterval>], y: &Fraction) -> Result<Fraction, LvsError> {
    let mut current: Vec<(Fraction, Fraction)> = Vec::new();
    for (index, intervals) in per_polygon.iter().enumerate() {
        let mut evaluated: Vec<(Fraction, Fraction)> = Vec::new();
        for interval in intervals {
            let (left, right) = (interval.x_left_at(y)?, interval.x_right_at(y)?);
            if right.cmp(&left) == Ordering::Greater {
                evaluated.push((left, right));
            }
        }
        if index == 0 {
            current = evaluated;
        } else {
            let mut next = Vec::new();
            for &(cl, cr) in &current {
                for &(el, er) in &evaluated {
                    let low = cl.max(el);
                    let high = cr.min(er);
                    if high.cmp(&low) == Ordering::Greater {
                        next.push((low, high));
                    }
                }
            }
            current = next;
        }
        if current.is_empty() {
            break;
        }
    }
    let mut total = Fraction::ZERO;
    for (left, right) in current {
        total = total
            .add(right.sub(left).map_err(geom_err)?)
            .map_err(geom_err)?;
    }
    Ok(total)
}

/// Nearest integer to a non-negative exact rational, ties rounding up,
/// saturating at the `i64` range (database-unit quantization of an exact
/// fractional extent).
fn fraction_round_to_i64(value: &Fraction) -> i64 {
    match value.add(Fraction::new(1, 2).expect("non-zero denominator")) {
        Ok(shifted) => shifted.floor(),
        Err(_) => value.floor(),
    }
}

/// Exact rational bounds `(min_x, max_x, min_y, max_y)` of a node geometry.
fn geom_bounds_fraction(
    geom: &ExactGeom,
    bounds: Rect,
) -> (Fraction, Fraction, Fraction, Fraction) {
    match geom {
        ExactGeom::Rational(points) => {
            let rect = rational_bounds_rect(points);
            // Tighten to the exact rational extrema of the piece itself.
            let first = points.first().copied().unwrap_or((
                Fraction::from_integer(rect.min_x),
                Fraction::from_integer(rect.min_y),
            ));
            let (mut min_x, mut max_x, mut min_y, mut max_y) = (first.0, first.0, first.1, first.1);
            for point in &points[1..] {
                min_x = min_x.min(point.0);
                max_x = max_x.max(point.0);
                min_y = min_y.min(point.1);
                max_y = max_y.max(point.1);
            }
            (min_x, max_x, min_y, max_y)
        }
        _ => (
            Fraction::from_integer(bounds.min_x),
            Fraction::from_integer(bounds.max_x),
            Fraction::from_integer(bounds.min_y),
            Fraction::from_integer(bounds.max_y),
        ),
    }
}

/// Disjoint-set forest with path compression and union by rank.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(count: usize) -> Self {
        UnionFind {
            parent: (0..count).collect(),
            rank: vec![0; count],
        }
    }

    fn find(&mut self, mut value: usize) -> usize {
        while self.parent[value] != value {
            self.parent[value] = self.parent[self.parent[value]];
            value = self.parent[value];
        }
        value
    }

    fn union(&mut self, a: usize, b: usize) {
        let (mut a, mut b) = (self.find(a), self.find(b));
        if a == b {
            return;
        }
        if self.rank[a] < self.rank[b] {
            std::mem::swap(&mut a, &mut b);
        }
        self.parent[b] = a;
        if self.rank[a] == self.rank[b] {
            self.rank[a] += 1;
        }
    }
}

/// One connectivity node: a whole shape, or one diffusion piece.
struct Node {
    spec: usize,
    geom: ExactGeom,
    /// Bounding rectangle (exact-touch prefilter, ordering, fallbacks).
    rect: Rect,
}

/// One recognised MOSFET before ids are assigned.
struct DeviceSeed {
    channel: Rect,
    gate: usize,
    diff: usize,
    first: usize,
    second: usize,
    gate_net: usize,
    width: i64,
    length: i64,
}

/// One recognised diode before ids are assigned.
struct DiodeSeed {
    /// Bounding rectangle of the junction overlap (ordering only).
    junction: Rect,
    pdiff: usize,
    ndiff: usize,
    anode: usize,
    cathode: usize,
}

/// One recognised two-terminal device before ids are assigned.
struct TwoTerminalSeed {
    body: Rect,
    first: usize,
    second: usize,
    value: f64,
    model: String,
    shape: usize,
    plates: (usize, usize),
}

fn build(
    shapes: Vec<FlatShape>,
    deck: &RuleDeck,
    dbu_in_meters: f64,
) -> Result<Extraction, LvsError> {
    let role_of = |index: usize| deck.layers()[shapes[index].spec].role;
    let gates: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Gate)
        .collect();
    let diffs: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Diff)
        .collect();
    let pdiffs: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::PDiffusion)
        .collect();
    let ndiffs: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::NDiffusion)
        .collect();
    let labels: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Label)
        .collect();

    // One node per conducting shape; diffusion contributes one node per piece
    // left after every cutter is cut out (gates for MOSFET diffusion, the
    // opposite material for diode diffusion). Labels, resistor bodies, and
    // capacitor markers are not connectivity nodes: a resistor is a device
    // between its end nets, not a short, and a capacitor marker is dielectric.
    //
    // Cutting keeps the rectangle path when the cut shape and every cutter
    // are rectangles. When either is a polygon (and none is a path), the cut
    // is the exact slab decomposition of shape-minus-cutters. A path cut
    // shape or path cutter falls back to cutting bounding rectangles — the
    // bounded case for paths, whose footprint exactness is used for
    // connectivity but not device splitting.
    let mut nodes: Vec<Node> = Vec::new();
    let mut diff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut pdiff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut ndiff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut shape_node: Vec<Option<usize>> = vec![None; shapes.len()];
    let gates_are_rect = gates
        .iter()
        .all(|&gate| matches!(shapes[gate].geom, ExactGeom::Rect(_)));
    let gates_are_rect_or_polygon = gates.iter().all(|&gate| {
        matches!(
            shapes[gate].geom,
            ExactGeom::Rect(_) | ExactGeom::Polygon(_)
        )
    });
    let pdiffs_are_rect = pdiffs
        .iter()
        .all(|&shape| matches!(shapes[shape].geom, ExactGeom::Rect(_)));
    let pdiffs_are_rect_or_polygon = pdiffs.iter().all(|&shape| {
        matches!(
            shapes[shape].geom,
            ExactGeom::Rect(_) | ExactGeom::Polygon(_)
        )
    });
    let ndiffs_are_rect = ndiffs
        .iter()
        .all(|&shape| matches!(shapes[shape].geom, ExactGeom::Rect(_)));
    let ndiffs_are_rect_or_polygon = ndiffs.iter().all(|&shape| {
        matches!(
            shapes[shape].geom,
            ExactGeom::Rect(_) | ExactGeom::Polygon(_)
        )
    });
    for (index, shape) in shapes.iter().enumerate() {
        match role_of(index) {
            Role::Label | Role::Resistor | Role::Capacitor => {}
            Role::Diff | Role::PDiffusion | Role::NDiffusion => {
                // MOSFET diffusion is cut by gates; diode material is cut by
                // the opposite material, leaving only its exclusive region
                // as conducting pieces. The junction overlap is removed
                // from both materials, so it can join neither net.
                let (cutters, cutters_are_rect, cutters_are_rect_or_polygon, out_pieces) =
                    match role_of(index) {
                        Role::PDiffusion => (
                            ndiffs.as_slice(),
                            ndiffs_are_rect,
                            ndiffs_are_rect_or_polygon,
                            &mut pdiff_pieces[index],
                        ),
                        Role::NDiffusion => (
                            pdiffs.as_slice(),
                            pdiffs_are_rect,
                            pdiffs_are_rect_or_polygon,
                            &mut ndiff_pieces[index],
                        ),
                        _ => (
                            gates.as_slice(),
                            gates_are_rect,
                            gates_are_rect_or_polygon,
                            &mut diff_pieces[index],
                        ),
                    };
                let diff_is_rect_or_polygon =
                    matches!(shape.geom, ExactGeom::Rect(_) | ExactGeom::Polygon(_));
                if matches!(shape.geom, ExactGeom::Rect(_)) && cutters_are_rect {
                    let mut pieces = vec![shape.rect];
                    for cutter in cutters {
                        pieces = pieces
                            .into_iter()
                            .flat_map(|piece| subtract(piece, shapes[*cutter].rect))
                            .collect();
                    }
                    for piece in pieces {
                        let node = nodes.len();
                        nodes.push(Node {
                            spec: shape.spec,
                            geom: ExactGeom::Rect(piece),
                            rect: piece,
                        });
                        out_pieces.push(node);
                    }
                } else if diff_is_rect_or_polygon && cutters_are_rect_or_polygon {
                    let (Some(diff_polygon), Some(mut cutter_polygons)) = (
                        shape.geom.as_polygon(),
                        cutters
                            .iter()
                            .map(|&cutter| shapes[cutter].geom.as_polygon())
                            .collect::<Option<Vec<_>>>(),
                    ) else {
                        // Degenerate (zero-area) cut shape or cutter
                        // rectangle: no polygon form, and no device (channel
                        // or junction) can form either.
                        continue;
                    };
                    // Only cutters whose bounding box overlaps the cut
                    // shape's bounding box with positive area can cut it;
                    // keeping the rest out of the sweep is a pure prefilter.
                    let diff_bounds = diff_polygon.bounds();
                    cutter_polygons.retain(|cutter| {
                        let cutter_bounds = cutter.bounds();
                        cutter_bounds.min_x.max(diff_bounds.min_x)
                            < cutter_bounds.max_x.min(diff_bounds.max_x)
                            && cutter_bounds.min_y.max(diff_bounds.min_y)
                                < cutter_bounds.max_y.min(diff_bounds.max_y)
                    });
                    for piece in slab_diff_minus_gates(&diff_polygon, &cutter_polygons)? {
                        let node = nodes.len();
                        nodes.push(Node {
                            spec: shape.spec,
                            rect: rational_bounds_rect(&piece),
                            geom: ExactGeom::Rational(piece),
                        });
                        out_pieces.push(node);
                    }
                } else {
                    // Bounded path case: cut the bounding rectangle by the
                    // cutter bounding rectangles, as before exact paths.
                    let mut pieces = vec![shape.rect];
                    for cutter in cutters {
                        pieces = pieces
                            .into_iter()
                            .flat_map(|piece| subtract(piece, shapes[*cutter].rect))
                            .collect();
                    }
                    for piece in pieces {
                        let node = nodes.len();
                        nodes.push(Node {
                            spec: shape.spec,
                            geom: ExactGeom::Rect(piece),
                            rect: piece,
                        });
                        out_pieces.push(node);
                    }
                }
            }
            _ => {
                shape_node[index] = Some(nodes.len());
                nodes.push(Node {
                    spec: shape.spec,
                    geom: shape.geom.clone(),
                    rect: shape.rect,
                });
            }
        }
    }

    let mut union_find = UnionFind::new(nodes.len());
    // Same layer/datatype shapes that touch connect. The bounding-rectangle
    // test is only a prefilter: disjoint bounds cannot touch exactly.
    for first in 0..nodes.len() {
        for second in first + 1..nodes.len() {
            if nodes[first].spec == nodes[second].spec
                && touches(nodes[first].rect, nodes[second].rect)
                && touches_exact(&nodes[first].geom, &nodes[second].geom)?
            {
                union_find.union(first, second);
            }
        }
    }
    // A contact connects everything it touches.
    for first in 0..nodes.len() {
        if deck.layers()[nodes[first].spec].role != Role::Contact {
            continue;
        }
        for second in 0..nodes.len() {
            if first != second
                && touches(nodes[first].rect, nodes[second].rect)
                && touches_exact(&nodes[first].geom, &nodes[second].geom)?
            {
                union_find.union(first, second);
            }
        }
    }

    // Nets in first-node order.
    let mut root_to_net: BTreeMap<usize, usize> = BTreeMap::new();
    let mut net_of_node: Vec<usize> = Vec::with_capacity(nodes.len());
    let mut net_shapes: Vec<usize> = Vec::new();
    for node in 0..nodes.len() {
        let root = union_find.find(node);
        let next = root_to_net.len();
        let net = *root_to_net.entry(root).or_insert(next);
        if net == net_shapes.len() {
            net_shapes.push(0);
        }
        net_shapes[net] += 1;
        net_of_node.push(net);
    }

    // Attach labels to the nets they touch.
    let mut conflicts = Vec::new();
    let mut net_labels: Vec<BTreeSet<String>> = vec![BTreeSet::new(); net_shapes.len()];
    for index in &labels {
        let shape = &shapes[*index];
        let label = &deck.layers()[shape.spec];
        let mut roots: BTreeSet<usize> = BTreeSet::new();
        for (node, entry) in nodes.iter().enumerate() {
            if touches(shape.rect, entry.rect) && touches_exact(&shape.geom, &entry.geom)? {
                roots.insert(union_find.find(node));
            }
        }
        let label_json = format!(
            "{{\"label\":\"{}\",\"cell\":\"{}\",\"path\":\"{}\",\"rect\":{}}}",
            crate::report::escape(&label.name),
            crate::report::escape(&shape.cell),
            crate::report::escape(&shape.path),
            rect_json(&shape.rect)
        );
        if roots.is_empty() {
            conflicts.push(Mismatch::new(
                MismatchKind::LabelConflict,
                format!(
                    "label '{}' touches no extracted shape at {} in cell '{}'",
                    label.name,
                    rect_text(&shape.rect),
                    shape.cell
                ),
                None,
                Some(label_json),
            ));
            continue;
        }
        if roots.len() > 1 {
            conflicts.push(Mismatch::new(
                MismatchKind::LabelConflict,
                format!(
                    "label '{}' spans {} disconnected nets at {} in cell '{}'",
                    label.name,
                    roots.len(),
                    rect_text(&shape.rect),
                    shape.cell
                ),
                None,
                Some(label_json),
            ));
        }
        let net = *root_to_net
            .get(roots.first().expect("non-empty roots"))
            .expect("net");
        net_labels[net].insert(label.name.clone());
    }

    let mut nets = Vec::with_capacity(net_shapes.len());
    for (id, labels) in net_labels.iter().enumerate() {
        let (name, labelled) = match labels.len() {
            0 => (format!("N${id}"), false),
            1 => (labels.iter().next().expect("one label").clone(), true),
            _ => {
                let names: Vec<&str> = labels.iter().map(String::as_str).collect();
                conflicts.push(Mismatch::new(
                    MismatchKind::LabelConflict,
                    format!("net N${id} carries conflicting labels {}", names.join(", ")),
                    Some(format!("{{\"net\":\"N${id}\"}}")),
                    Some(format!(
                        "{{\"labels\":[{}]}}",
                        names
                            .iter()
                            .map(|name| format!("\"{}\"", crate::report::escape(name)))
                            .collect::<Vec<_>>()
                            .join(",")
                    )),
                ));
                (names[0].to_string(), true)
            }
        };
        nets.push(ExtractedNet {
            id,
            name,
            labelled,
            shapes: net_shapes[id],
        });
    }

    let mut devices: Vec<ExtractedDevice> = Vec::new();

    // MOSFET recognition: a gate crossing a diffusion shape.
    //
    // Rectangle pairs keep the exact rectangle overlap. When either shape
    // is a polygon (and neither is a path), the channel is the exact
    // gate∩diffusion region: `W` is its exact extent along the wide axis
    // and `L` is its exact intersection area divided by `W` (the mean
    // channel length along the thin axis), both quantized to the nearest
    // database unit. For a rectangular overlap this reduces to the
    // rectangle extents. A path gate or diffusion falls back to the
    // bounding-rectangle overlap (bounded case, as in diffusion cutting).
    let mut seeds: Vec<DeviceSeed> = Vec::new();
    for &gate in &gates {
        for &diff in &diffs {
            let gate_shape = &shapes[gate];
            let diff_shape = &shapes[diff];
            let both_rect = matches!(gate_shape.geom, ExactGeom::Rect(_))
                && matches!(diff_shape.geom, ExactGeom::Rect(_));
            let rect_or_polygon =
                |geom: &ExactGeom| matches!(geom, ExactGeom::Rect(_) | ExactGeom::Polygon(_));
            if both_rect {
                let Some(channel) = overlap(gate_shape.rect, diff_shape.rect) else {
                    continue;
                };
                let extent_x = channel.max_x - channel.min_x;
                let extent_y = channel.max_y - channel.min_y;
                let split_x = extent_x <= extent_y;
                let (length, width) = if split_x {
                    (extent_x, extent_y)
                } else {
                    (extent_y, extent_x)
                };
                let Some(first) = side_net(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    channel,
                    split_x,
                    0,
                ) else {
                    continue;
                };
                let Some(second) = side_net(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    channel,
                    split_x,
                    1,
                ) else {
                    continue;
                };
                if first == second {
                    continue;
                }
                let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                seeds.push(DeviceSeed {
                    channel,
                    gate,
                    diff,
                    first,
                    second,
                    gate_net,
                    width,
                    length,
                });
            } else if rect_or_polygon(&gate_shape.geom) && rect_or_polygon(&diff_shape.geom) {
                // Prefilter: a positive-area intersection needs a
                // positive-area bounding-box overlap.
                if overlap(gate_shape.rect, diff_shape.rect).is_none() {
                    continue;
                }
                let (Some(gate_polygon), Some(diff_polygon)) =
                    (gate_shape.geom.as_polygon(), diff_shape.geom.as_polygon())
                else {
                    continue;
                };
                let area = intersection_area(&gate_polygon, &diff_polygon).map_err(geom_err)?;
                if area.is_zero() {
                    continue;
                }
                let area_fraction =
                    Fraction::new(area.numerator(), area.denominator()).map_err(geom_err)?;
                let (min_x, max_x, min_y, max_y) =
                    intersection_bounds(&gate_polygon, &diff_polygon)?;
                let extent_x = max_x.sub(min_x).map_err(geom_err)?;
                let extent_y = max_y.sub(min_y).map_err(geom_err)?;
                if extent_x.cmp(&Fraction::ZERO) != Ordering::Greater
                    || extent_y.cmp(&Fraction::ZERO) != Ordering::Greater
                {
                    continue;
                }
                let split_x = extent_x.cmp(&extent_y) != Ordering::Greater;
                let thick = if split_x { extent_y } else { extent_x };
                let length_fraction = area_fraction.div(thick).map_err(geom_err)?;
                let width = fraction_round_to_i64(&thick).max(1);
                let length = fraction_round_to_i64(&length_fraction).max(1);
                let channel = Rect {
                    min_x: min_x.floor(),
                    min_y: min_y.floor(),
                    max_x: max_x.ceil(),
                    max_y: max_y.ceil(),
                };
                let bounds = (min_x, max_x, min_y, max_y);
                let Some(first) = side_net_exact(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    &bounds,
                    split_x,
                    0,
                )?
                else {
                    continue;
                };
                let Some(second) = side_net_exact(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    &bounds,
                    split_x,
                    1,
                )?
                else {
                    continue;
                };
                if first == second {
                    continue;
                }
                let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                seeds.push(DeviceSeed {
                    channel,
                    gate,
                    diff,
                    first,
                    second,
                    gate_net,
                    width,
                    length,
                });
            } else {
                // Bounded path case: bounding-rectangle overlap, as before.
                let Some(channel) = overlap(gate_shape.rect, diff_shape.rect) else {
                    continue;
                };
                let extent_x = channel.max_x - channel.min_x;
                let extent_y = channel.max_y - channel.min_y;
                let split_x = extent_x <= extent_y;
                let (length, width) = if split_x {
                    (extent_x, extent_y)
                } else {
                    (extent_y, extent_x)
                };
                let Some(first) = side_net(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    channel,
                    split_x,
                    0,
                ) else {
                    continue;
                };
                let Some(second) = side_net(
                    &diff_pieces[diff],
                    &nodes,
                    &net_of_node,
                    channel,
                    split_x,
                    1,
                ) else {
                    continue;
                };
                if first == second {
                    continue;
                }
                let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                seeds.push(DeviceSeed {
                    channel,
                    gate,
                    diff,
                    first,
                    second,
                    gate_net,
                    width,
                    length,
                });
            }
        }
    }
    seeds.sort_by(|a, b| {
        (a.channel.min_x, a.channel.min_y, a.gate, a.diff).cmp(&(
            b.channel.min_x,
            b.channel.min_y,
            b.gate,
            b.diff,
        ))
    });
    for (index, seed) in seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("M{index}"),
            kind: DeviceKind::Mosfet,
            // The lower-coordinate diffusion side is reported as drain and the
            // higher as source; matching accepts the symmetric swap.
            terminals: vec![
                (TerminalRole::Drain, seed.first),
                (TerminalRole::Gate, seed.gate_net),
                (TerminalRole::Source, seed.second),
            ],
            width_dbu: Some(seed.width),
            length_dbu: Some(seed.length),
            model: None,
            value: None,
        });
    }

    // Resistor recognition: a body shape connects the nets at its two short
    // ends. The long axis is X on ties.
    let mut resistor_seeds: Vec<TwoTerminalSeed> = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        if role_of(index) != Role::Resistor {
            continue;
        }
        let spec = &deck.layers()[shape.spec];
        let sheet = spec
            .density
            .expect("resistor bindings carry a sheet resistance");
        let body = shape.rect;
        let extent_x = body.max_x - body.min_x;
        let extent_y = body.max_y - body.min_y;
        if extent_x <= 0 || extent_y <= 0 {
            continue;
        }
        let horizontal = extent_x >= extent_y;
        let (length, width) = if horizontal {
            (extent_x, extent_y)
        } else {
            (extent_y, extent_x)
        };
        let Some(first) = end_net(&nodes, &net_of_node, &shape.geom, body, horizontal, 0)? else {
            continue;
        };
        let Some(second) = end_net(&nodes, &net_of_node, &shape.geom, body, horizontal, 1)? else {
            continue;
        };
        if first == second {
            continue;
        }
        let length_um = length as f64 * dbu_in_meters / MICRON_METERS;
        let width_um = width as f64 * dbu_in_meters / MICRON_METERS;
        resistor_seeds.push(TwoTerminalSeed {
            body,
            first,
            second,
            value: sheet * length_um / width_um,
            model: spec.name.clone(),
            shape: index,
            plates: (first, second),
        });
    }
    resistor_seeds.sort_by_key(|seed| (seed.body.min_x, seed.body.min_y, seed.shape, seed.plates));
    for (index, seed) in resistor_seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("R{index}"),
            kind: DeviceKind::Resistor,
            terminals: vec![
                (TerminalRole::Plus, seed.first),
                (TerminalRole::Minus, seed.second),
            ],
            width_dbu: None,
            length_dbu: None,
            model: Some(seed.model),
            value: Some(seed.value),
        });
    }

    // Capacitor recognition: a marker shape on the capacitor layer. Plate
    // pairs that overlap under the marker contribute their overlap area;
    // a marker without overlapping plates but overlapping exactly two nets
    // contributes its own area.
    let scale = dbu_in_meters / MICRON_METERS;
    let mut capacitor_seeds: Vec<TwoTerminalSeed> = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        if role_of(index) != Role::Capacitor {
            continue;
        }
        let spec = &deck.layers()[shape.spec];
        let density = spec
            .density
            .expect("capacitor bindings carry an areal capacitance");
        let marker = shape.rect;
        let marker_area = shape_area_fraction(&shape.geom, marker)?;
        if marker_area == Fraction::ZERO {
            continue;
        }
        // Plates are nodes with a positive exact overlap area under the
        // marker. Rectangle/polygon pairs use the exact kernels; rational
        // diffusion pieces and paths fall back to bounding-rectangle
        // overlap (bounded case).
        let mut plates: Vec<usize> = Vec::new();
        for (node, entry) in nodes.iter().enumerate() {
            if touches(entry.rect, marker)
                && exact_overlap_area(&entry.geom, &shape.geom, entry.rect, marker)?.is_some()
            {
                plates.push(node);
            }
        }
        let mut areas: BTreeMap<(usize, usize), Fraction> = BTreeMap::new();
        for first in 0..plates.len() {
            for second in first + 1..plates.len() {
                let (a, b) = (plates[first], plates[second]);
                let (net_a, net_b) = (net_of_node[a], net_of_node[b]);
                if net_a == net_b {
                    continue;
                }
                let area = triple_overlap_area(
                    &nodes[a].geom,
                    &nodes[b].geom,
                    &shape.geom,
                    nodes[a].rect,
                    nodes[b].rect,
                    marker,
                )?;
                let Some(area) = area else {
                    continue;
                };
                let key = (net_a.min(net_b), net_a.max(net_b));
                let entry = areas.entry(key).or_insert(Fraction::ZERO);
                *entry = entry.add(area).map_err(geom_err)?;
            }
        }
        if !areas.is_empty() {
            for ((first, second), area_dbu2) in areas {
                let area_um2 = area_dbu2.to_f64() * scale * scale;
                capacitor_seeds.push(TwoTerminalSeed {
                    body: marker,
                    first,
                    second,
                    value: density * area_um2 * FEMTOFARAD,
                    model: spec.name.clone(),
                    shape: index,
                    plates: (first, second),
                });
            }
            continue;
        }
        let net_set: BTreeSet<usize> = plates.iter().map(|node| net_of_node[*node]).collect();
        if net_set.len() != 2 {
            continue;
        }
        let mut iter = net_set.iter();
        let first = *iter.next().expect("two nets");
        let second = *iter.next().expect("two nets");
        let area_um2 = marker_area.to_f64() * scale * scale;
        capacitor_seeds.push(TwoTerminalSeed {
            body: marker,
            first,
            second,
            value: density * area_um2 * FEMTOFARAD,
            model: spec.name.clone(),
            shape: index,
            plates: (first, second),
        });
    }
    capacitor_seeds.sort_by_key(|seed| (seed.body.min_x, seed.body.min_y, seed.shape, seed.plates));
    for (index, seed) in capacitor_seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("C{index}"),
            kind: DeviceKind::Capacitor,
            terminals: vec![
                (TerminalRole::Plus, seed.first),
                (TerminalRole::Minus, seed.second),
            ],
            width_dbu: None,
            length_dbu: None,
            model: Some(seed.model),
            value: Some(seed.value),
        });
    }

    // Diode recognition: a positive-area overlap of one p-type and one
    // n-type diffusion shape is a junction. Polarity comes from the deck
    // material role of each shape — never from coordinates — so a rotated
    // or mirrored instance keeps the same anode/cathode assignment (the
    // MOSFET drain/source coordinate rule is deliberately not repeated
    // here). Each shape was already cut by the opposite material above, so
    // its remaining pieces are its exclusive region(s); the anode net is
    // the net of the pieces participating in this junction — the
    // exclusive pieces touching the junction rectangle — when they all
    // resolve to one and the same net, and likewise for the cathode. A
    // pair is not recognised (exactly as an unrecognised
    // resistor/capacitor/MOSFET shape produces no device) when either
    // side has no participating exclusive piece, when a side's
    // participating pieces resolve to more than one net (no honest
    // single terminal), or when both sides' participating pieces
    // already sit on the same net (shorted junction). Recognition is
    // per junction pair, mirroring MOSFET gate×diffusion pairing: a
    // shape overlapping several opposite shapes yields one diode per
    // overlapping pair, and an exclusive remainder piece participating
    // only in another junction does not veto this one.
    let mut diode_seeds: Vec<DiodeSeed> = Vec::new();
    for &pdiff in &pdiffs {
        for &ndiff in &ndiffs {
            let p_shape = &shapes[pdiff];
            let n_shape = &shapes[ndiff];
            let Some(junction) = overlap(p_shape.rect, n_shape.rect) else {
                continue;
            };
            // Exact for rectangle/polygon pairs; bounding-rectangle
            // fallback when a path is involved (bounded case, as above).
            if exact_overlap_area(&p_shape.geom, &n_shape.geom, p_shape.rect, n_shape.rect)?
                .is_none()
            {
                continue;
            }
            let (Some(anode), Some(cathode)) = (
                exclusive_net(&pdiff_pieces[pdiff], &nodes, &net_of_node, junction),
                exclusive_net(&ndiff_pieces[ndiff], &nodes, &net_of_node, junction),
            ) else {
                continue;
            };
            if anode == cathode {
                continue;
            }
            diode_seeds.push(DiodeSeed {
                junction,
                pdiff,
                ndiff,
                anode,
                cathode,
            });
        }
    }
    diode_seeds.sort_by_key(|seed| {
        (
            seed.junction.min_x,
            seed.junction.min_y,
            seed.pdiff,
            seed.ndiff,
        )
    });
    for (index, seed) in diode_seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("D{index}"),
            kind: DeviceKind::Diode,
            terminals: vec![
                (TerminalRole::Anode, seed.anode),
                (TerminalRole::Cathode, seed.cathode),
            ],
            width_dbu: None,
            length_dbu: None,
            model: None,
            value: None,
        });
    }

    Ok(Extraction {
        nets,
        devices,
        conflicts,
    })
}

/// Net attached to one short end of a device body.
///
/// `horizontal` means the long axis is X. A node is a candidate when it
/// touches the body and its centre lies at or beyond the end edge; the
/// candidate with the largest overlap along the short axis wins, then the one
/// nearest the end, then the first in node order.
fn end_net(
    nodes: &[Node],
    net_of_node: &[usize],
    body_geom: &ExactGeom,
    body: Rect,
    horizontal: bool,
    side: usize,
) -> Result<Option<usize>, LvsError> {
    let mut best: Option<(i64, i128, usize)> = None;
    for (node, entry) in nodes.iter().enumerate() {
        let rect = entry.rect;
        if !touches(body, rect) || !touches_exact(body_geom, &entry.geom)? {
            continue;
        }
        let (overlap, reach) = if horizontal {
            let overlap = axis_overlap(rect.min_y, rect.max_y, body.min_y, body.max_y);
            let centre2 = i128::from(rect.min_x) + i128::from(rect.max_x);
            if side == 0 {
                if centre2 > i128::from(body.min_x) * 2 {
                    continue;
                }
                (overlap, i128::from(rect.max_x))
            } else {
                if centre2 < i128::from(body.max_x) * 2 {
                    continue;
                }
                (overlap, -i128::from(rect.min_x))
            }
        } else {
            let overlap = axis_overlap(rect.min_x, rect.max_x, body.min_x, body.max_x);
            let centre2 = i128::from(rect.min_y) + i128::from(rect.max_y);
            if side == 0 {
                if centre2 > i128::from(body.min_y) * 2 {
                    continue;
                }
                (overlap, i128::from(rect.max_y))
            } else {
                if centre2 < i128::from(body.max_y) * 2 {
                    continue;
                }
                (overlap, -i128::from(rect.min_y))
            }
        };
        if overlap <= 0 {
            continue;
        }
        if best.is_none_or(|(best_overlap, best_reach, _)| {
            (overlap, reach) > (best_overlap, best_reach)
        }) {
            best = Some((overlap, reach, net_of_node[node]));
        }
    }
    Ok(best.map(|(_, _, net)| net))
}

/// Positive exact overlap area of two geometries, when both are rectangles
/// or polygons. Otherwise the bounded fallback is the positive-area
/// bounding-rectangle overlap.
fn exact_overlap_area(
    a: &ExactGeom,
    b: &ExactGeom,
    a_rect: Rect,
    b_rect: Rect,
) -> Result<Option<Fraction>, LvsError> {
    if let (Some(pa), Some(pb)) = (a.as_polygon(), b.as_polygon()) {
        let area = intersection_area(&pa, &pb).map_err(geom_err)?;
        if area.is_zero() {
            return Ok(None);
        }
        return Ok(Some(
            Fraction::new(area.numerator(), area.denominator()).map_err(geom_err)?,
        ));
    }
    Ok(overlap(a_rect, b_rect).map(|rect| Fraction::from_i128(rect_area(rect))))
}

/// Exact area common to two plates and a marker, when all three are
/// rectangles or polygons; otherwise the bounding-rectangle triple overlap.
fn triple_overlap_area(
    a: &ExactGeom,
    b: &ExactGeom,
    marker: &ExactGeom,
    a_rect: Rect,
    b_rect: Rect,
    marker_rect: Rect,
) -> Result<Option<Fraction>, LvsError> {
    if let (Some(pa), Some(pb), Some(pm)) = (a.as_polygon(), b.as_polygon(), marker.as_polygon()) {
        let area = common_intersection_area(&[&pa, &pb, &pm])?;
        return Ok((area.cmp(&Fraction::ZERO) == Ordering::Greater).then_some(area));
    }
    let Some(plate_overlap) = overlap(a_rect, b_rect) else {
        return Ok(None);
    };
    let Some(area_rect) = overlap(plate_overlap, marker_rect) else {
        return Ok(None);
    };
    Ok(Some(Fraction::from_i128(rect_area(area_rect))))
}

/// Exact filled area of a shape: rectangle area, polygon shoelace area, or
/// (bounded path case) its bounding-rectangle area.
fn shape_area_fraction(geom: &ExactGeom, bounds: Rect) -> Result<Fraction, LvsError> {
    match geom {
        ExactGeom::Polygon(polygon) => {
            Fraction::new(polygon.abs_area2().map_err(geom_err)?, 2).map_err(geom_err)
        }
        _ => Ok(Fraction::from_i128(rect_area(bounds))),
    }
}

/// Length of the closed-interval intersection of two 1-D extents.
fn axis_overlap(a_min: i64, a_max: i64, b_min: i64, b_max: i64) -> i64 {
    (a_max.min(b_max) - a_min.max(b_min)).max(0)
}

/// Exact area of a rectangle in square database units.
fn rect_area(rect: Rect) -> i128 {
    (i128::from(rect.max_x) - i128::from(rect.min_x))
        * (i128::from(rect.max_y) - i128::from(rect.min_y))
}

/// The single net of a cut shape's exclusive pieces participating in one
/// junction, when they all resolve to one net. Participating pieces are
/// those touching the junction rectangle (the positive-area overlap of
/// the two shapes' bounding rectangles): every piece genuinely adjacent
/// to the junction touches that rectangle, so the slice is a superset of
/// the true participants and a multi-net slice vetoes fail-safe. `None`
/// when no piece participates or the participating pieces sit on
/// several distinct nets (ambiguous terminal; see diode recognition in
/// `build`).
fn exclusive_net(
    pieces: &[usize],
    nodes: &[Node],
    net_of_node: &[usize],
    junction: Rect,
) -> Option<usize> {
    let mut nets = BTreeSet::new();
    for &piece in pieces {
        if touches(nodes[piece].rect, junction) {
            nets.insert(net_of_node[piece]);
        }
    }
    (nets.len() == 1).then(|| *nets.iter().next().expect("one net"))
}

fn side_net(
    pieces: &[usize],
    nodes: &[Node],
    net_of_node: &[usize],
    channel: Rect,
    split_x: bool,
    side: usize,
) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for &piece in pieces {
        let rect = nodes[piece].rect;
        let (eligible, key) = if split_x {
            if side == 0 {
                (rect.max_x <= channel.min_x, rect.max_x)
            } else {
                (rect.min_x >= channel.max_x, -rect.min_x)
            }
        } else if side == 0 {
            (rect.max_y <= channel.min_y, rect.max_y)
        } else {
            (rect.min_y >= channel.max_y, -rect.min_y)
        };
        if !eligible {
            continue;
        }
        if best.is_none_or(|(best_key, _)| key > best_key) {
            best = Some((key, net_of_node[piece]));
        }
    }
    best.map(|(_, net)| net)
}

/// Net of the diffusion piece nearest the channel on one side of it, for a
/// polygon channel given by exact rational bounds `(min_x, max_x, min_y,
/// max_y)`. A piece is on the low (high) side when the centre of its exact
/// bounds along the split axis lies below (above) the channel centre; the
/// piece closest to the channel on that side wins. This agrees with the
/// rectangle rule on rectangle pieces and also selects the trapezoid piece
/// adjacent to a slanted or stepped gate edge.
#[allow(clippy::too_many_arguments)]
fn side_net_exact(
    pieces: &[usize],
    nodes: &[Node],
    net_of_node: &[usize],
    channel_bounds: &(Fraction, Fraction, Fraction, Fraction),
    split_x: bool,
    side: usize,
) -> Result<Option<usize>, LvsError> {
    let (chan_min, chan_max) = if split_x {
        (channel_bounds.0, channel_bounds.1)
    } else {
        (channel_bounds.2, channel_bounds.3)
    };
    let chan_centre2 = chan_min.add(chan_max).map_err(geom_err)?;
    let mut best: Option<(Fraction, usize)> = None;
    for &piece in pieces {
        let entry = &nodes[piece];
        let (min_a, max_a) = {
            let b = geom_bounds_fraction(&entry.geom, entry.rect);
            if split_x { (b.0, b.1) } else { (b.2, b.3) }
        };
        // Compare doubled centres to stay exact without division.
        let centre2 = min_a.add(max_a).map_err(geom_err)?;
        let eligible = if side == 0 {
            centre2.cmp(&chan_centre2) == Ordering::Less
        } else {
            centre2.cmp(&chan_centre2) == Ordering::Greater
        };
        // Nearer is the larger centre2 on the low side and the smaller on
        // the high side; the comparison below branches on `side`.
        let nearer = centre2;
        if !eligible {
            continue;
        }
        let replace = match &best {
            None => true,
            Some((best_centre2, _)) => {
                if side == 0 {
                    nearer.cmp(best_centre2) == Ordering::Greater
                } else {
                    nearer.cmp(best_centre2) == Ordering::Less
                }
            }
        };
        if replace {
            best = Some((nearer, net_of_node[piece]));
        }
    }
    Ok(best.map(|(_, net)| net))
}

fn rect_text(rect: &Rect) -> String {
    format!(
        "[{},{}..{},{}]",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}

fn rect_json(rect: &Rect) -> String {
    format!(
        "{{\"minX\":{},\"minY\":{},\"maxX\":{},\"maxY\":{}}}",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}
