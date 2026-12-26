//! Flattening, net extraction, and device recognition.
//!
//! The hierarchy is walked from the top cell carrying the chain of instance
//! transforms, exactly like the DRC engine. Polygons keep their exact
//! vertices and paths keep their exact stroked footprint: connectivity
//! (including labels and contact bridging) is decided by exact shape
//! intersection/touching, so a shape that meets only a polygon's bounding
//! rectangle — for example one sitting in the notch of a U or an L — does not
//! connect to that polygon's net. Rectangles stay on the exact rectangle
//! paths below whenever both shapes are rectangles. Boundaries are closed
//! sets: sharing an edge or a single corner counts as touching.
//!
//! Connectivity is a union-find over flattened shapes. Shapes on the same
//! layer/datatype merge when they touch or overlap. A contact merges every
//! shape it touches, so it bridges the layers it is drawn across. Diffusion is
//! cut by gate shapes before the union: the channel under a gate is not a
//! conductor, so the two sides of a MOSFET stay separate nets. When the
//! diffusion or a gate is a polygon or rational-offset path (including all
//! Manhattan paths), the cut is an exact y-slab decomposition into rational
//! trapezoids. Resistor bodies and capacitor markers are devices, not
//! conductors, so they never merge the nets they touch.
//!
//! P-type (`pdiffusion`) and n-type (`ndiffusion`) diode material is cut by
//! the opposite material in the same exact way (rectangle subtraction or
//! rational y-slab decomposition), so the positive-area overlap of a p/n pair
//! — the junction — belongs to neither conducting piece, and the exclusive
//! remainder of each shape keeps that shape's own net. A gate never cuts
//! p/n material and a p/n shape is never MOSFET diffusion: the pairing is
//! strictly `pdiffusion` × `ndiffusion`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use icstudio_geometry::{Fraction, PathGeometry, PathSegment, Polygon, intersection_area};
use icstudio_netlist::DeviceKind;
use icstudio_project::{Geometry, Layout, LayoutLabel, Rect, Transform};

use crate::LvsError;
use crate::deck::{Polarity, Role, RuleDeck};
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
/// or path gate/diffusion pair are rational trapezoids from the y-slab
/// decomposition in [`slab_union_minus_cutters`]. Every variant also carries
/// its integer enclosure rectangle separately (on [`FlatShape`] / [`Node`])
/// solely as a sound spatial prefilter, for ordering, and for error messages;
/// connectivity and geometry decisions never rely on bounding boxes alone.
#[derive(Debug, Clone)]
enum ExactGeom {
    Rect(Rect),
    Polygon(Polygon),
    Path(PathGeometry),
    Rational(Vec<(Fraction, Fraction)>),
}

impl ExactGeom {
    /// Tight integer enclosure of this geometry, for spatial prefiltering and
    /// deterministic ordering.
    fn bounds(&self) -> Result<Rect, LvsError> {
        match self {
            ExactGeom::Rect(rect) => Ok(*rect),
            ExactGeom::Polygon(polygon) => {
                let bounds = polygon.bounds();
                Ok(Rect {
                    min_x: bounds.min_x,
                    min_y: bounds.min_y,
                    max_x: bounds.max_x,
                    max_y: bounds.max_y,
                })
            }
            ExactGeom::Path(path) => {
                let bounds = path.bounds().map_err(geom_err)?;
                Ok(Rect {
                    min_x: bounds.min_x,
                    min_y: bounds.min_y,
                    max_x: bounds.max_x,
                    max_y: bounds.max_y,
                })
            }
            ExactGeom::Rational(points) => Ok(rational_bounds_rect(points)),
        }
    }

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

    /// Exact rational polygon piece(s) representing this geometry, when every
    /// piece has exact rational vertices (rectangles, polygons, rational pieces,
    /// and all Manhattan / Pythagorean-diagonal paths). Returns `None` only
    /// for degenerate zero-area shapes or paths containing an irrational
    /// diagonal segment.
    fn as_rational_pieces(&self) -> Option<Vec<Vec<(Fraction, Fraction)>>> {
        match self {
            ExactGeom::Rect(rect) => {
                if rect.min_x >= rect.max_x || rect.min_y >= rect.max_y {
                    return None;
                }
                Some(vec![vec![
                    (
                        Fraction::from_integer(rect.min_x),
                        Fraction::from_integer(rect.min_y),
                    ),
                    (
                        Fraction::from_integer(rect.max_x),
                        Fraction::from_integer(rect.min_y),
                    ),
                    (
                        Fraction::from_integer(rect.max_x),
                        Fraction::from_integer(rect.max_y),
                    ),
                    (
                        Fraction::from_integer(rect.min_x),
                        Fraction::from_integer(rect.max_y),
                    ),
                ]])
            }
            ExactGeom::Polygon(polygon) => Some(vec![
                polygon
                    .points()
                    .iter()
                    .map(|&(x, y)| (Fraction::from_integer(x), Fraction::from_integer(y)))
                    .collect(),
            ]),
            ExactGeom::Path(path) => {
                let pieces: Option<Vec<Vec<(Fraction, Fraction)>>> = path
                    .pieces()
                    .iter()
                    .map(|piece| piece.rational_vertices())
                    .collect();
                pieces.filter(|list| !list.is_empty())
            }
            ExactGeom::Rational(points) => (points.len() >= 3).then(|| vec![points.clone()]),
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
    stop_if_cancelled()?;
    let top_labels = layout
        .cells
        .get(&layout.top)
        .map_or(&[][..], |cell| &cell.labels[..]);
    build(shapes, top_labels, deck, layout.dbu_in_meters)
}

fn stop_if_cancelled() -> Result<(), LvsError> {
    if icstudio_geometry::cancel::requested() {
        return Err(LvsError(icstudio_geometry::cancel::CANCELLED.to_string()));
    }
    Ok(())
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
        let geom = flatten_geometry(&shape.geometry, chain)?;
        let rect = geom.bounds()?;
        out.push(FlatShape {
            spec,
            geom,
            rect,
            cell: cell.name.clone(),
            path: path.join("/"),
        });
    }
    for instance in &cell.instances {
        stop_if_cancelled()?;
        chain.push((instance.transform, instance.origin));
        path.push(instance.name.clone());
        visit(layout, deck, &instance.cell, chain, path, out)?;
        path.pop();
        chain.pop();
    }
    Ok(())
}

/// Exact flattened geometry of one drawn shape (no bounding reduction).
///
/// Consecutive duplicate polygon vertices (accepted by the project model,
/// rejected by `Polygon::new`) are dropped; a polygon that degenerates below
/// three distinct consecutive vertices stays an exact rational vertex list
/// (never inflated to a bounding box).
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
            match Polygon::new(mapped.clone()) {
                Ok(polygon) => Ok(ExactGeom::Polygon(polygon)),
                Err(_) => Ok(ExactGeom::Rational(
                    mapped
                        .into_iter()
                        .map(|(x, y)| (Fraction::from_integer(x), Fraction::from_integer(y)))
                        .collect(),
                )),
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

/// Exact closed-set intersection between a rational diffusion piece and a
/// path footprint, with zero bounding-box fallback (even for diagonal segments
/// with irrational half-width offsets).
fn rational_touches_path(
    piece: &[(Fraction, Fraction)],
    path: &PathGeometry,
) -> Result<bool, LvsError> {
    for part in path.pieces() {
        match part.rational_vertices() {
            Some(vertices) => {
                if rational_polygons_intersect(piece, &vertices)? {
                    return Ok(true);
                }
            }
            None => {
                if let icstudio_geometry::PathPiece::Body(segment) = part
                    && rational_polygon_touches_segment(piece, segment)?
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Exact representation of `r + q * sqrt(radicand)` with `radicand >= 1`,
/// used to test rational polygon intersection with a diagonal path segment.
#[derive(Clone, Copy)]
struct LinearSurd {
    r: Fraction,
    q: Fraction,
}

impl LinearSurd {
    fn cmp_zero(self, radicand: i128) -> Result<Ordering, LvsError> {
        let r_zero = self.r == Fraction::ZERO;
        let q_zero = self.q == Fraction::ZERO;
        if r_zero && q_zero {
            return Ok(Ordering::Equal);
        }
        let r_neg = self.r.is_negative();
        let q_neg = self.q.is_negative();
        if (r_zero || !r_neg) && (q_zero || !q_neg) {
            return Ok(Ordering::Greater);
        }
        if (r_zero || r_neg) && (q_zero || q_neg) {
            return Ok(Ordering::Less);
        }
        // Opposite signs: compare r^2 against q^2 * radicand.
        let r2 = self.r.mul(self.r).map_err(geom_err)?;
        let q2_d = self
            .q
            .mul(self.q)
            .map_err(geom_err)?
            .mul(Fraction::from_i128(radicand))
            .map_err(geom_err)?;
        let mag = r2.cmp(&q2_d);
        Ok(if r_neg { mag.reverse() } else { mag })
    }

    fn cmp(self, other: Self, radicand: i128) -> Result<Ordering, LvsError> {
        let diff = LinearSurd {
            r: self.r.sub(other.r).map_err(geom_err)?,
            q: self.q.sub(other.q).map_err(geom_err)?,
        };
        diff.cmp_zero(radicand)
    }
}

fn surd_interval_for_linear_inequality(
    v0: Fraction,
    v1: Fraction,
    lo_surd: LinearSurd,
    hi_surd: LinearSurd,
    radicand: i128,
) -> Result<Option<(LinearSurd, LinearSurd)>, LvsError> {
    let dv = v1.sub(v0).map_err(geom_err)?;
    if dv == Fraction::ZERO {
        let p = LinearSurd {
            r: v0,
            q: Fraction::ZERO,
        };
        if p.cmp(lo_surd, radicand)? != Ordering::Less
            && p.cmp(hi_surd, radicand)? != Ordering::Greater
        {
            return Ok(Some((
                LinearSurd {
                    r: Fraction::ZERO,
                    q: Fraction::ZERO,
                },
                LinearSurd {
                    r: Fraction::ONE,
                    q: Fraction::ZERO,
                },
            )));
        }
        return Ok(None);
    }
    let scale = |bound: LinearSurd| -> Result<LinearSurd, LvsError> {
        Ok(LinearSurd {
            r: bound
                .r
                .sub(v0)
                .map_err(geom_err)?
                .div(dv)
                .map_err(geom_err)?,
            q: bound.q.div(dv).map_err(geom_err)?,
        })
    };
    let t_a = scale(lo_surd)?;
    let t_b = scale(hi_surd)?;
    if dv.is_negative() {
        Ok(Some((t_b, t_a)))
    } else {
        Ok(Some((t_a, t_b)))
    }
}

/// Exact closed-set intersection between a rational polygon `piece` and a
/// stroked path segment body quad `{|cross| <= w/2 * |d|, -w/2*|d| <= dot <= |d|^2 + w/2*|d|}`.
fn rational_polygon_touches_segment(
    piece: &[(Fraction, Fraction)],
    segment: PathSegment,
) -> Result<bool, LvsError> {
    if piece.is_empty() {
        return Ok(false);
    }
    let a = segment.start();
    let b = segment.end();
    let ra = rational_point(a);
    let rb = rational_point(b);
    if rational_contains(piece, ra)? || rational_contains(piece, rb)? {
        return Ok(true);
    }
    for (p, q) in rational_edges(piece) {
        if rational_segments_intersect(ra, rb, p, q)? {
            return Ok(true);
        }
    }
    let dx = Fraction::from_i128(i128::from(b.0) - i128::from(a.0));
    let dy = Fraction::from_i128(i128::from(b.1) - i128::from(a.1));
    let len_sq = i128::try_from(segment.length_squared().map_err(geom_err)?)
        .map_err(|_| geom_err(icstudio_geometry::GeometryError::PolygonCoordinateOverflow))?;
    let len_sq_frac = Fraction::from_i128(len_sq);
    let half_w = Fraction::new(i128::from(segment.width()), 2).map_err(geom_err)?;
    let cross_lo = LinearSurd {
        r: Fraction::ZERO,
        q: half_w.negate().map_err(geom_err)?,
    };
    let cross_hi = LinearSurd {
        r: Fraction::ZERO,
        q: half_w,
    };
    let dot_lo = cross_lo;
    let dot_hi = LinearSurd {
        r: len_sq_frac,
        q: half_w,
    };

    let dot_cross = |pt: (Fraction, Fraction)| -> Result<(Fraction, Fraction), LvsError> {
        let qx = pt.0.sub(ra.0).map_err(geom_err)?;
        let qy = pt.1.sub(ra.1).map_err(geom_err)?;
        let dot = dx
            .mul(qx)
            .map_err(geom_err)?
            .add(dy.mul(qy).map_err(geom_err)?)
            .map_err(geom_err)?;
        let cross = dx
            .mul(qy)
            .map_err(geom_err)?
            .sub(dy.mul(qx).map_err(geom_err)?)
            .map_err(geom_err)?;
        Ok((dot, cross))
    };

    for (p0, p1) in rational_edges(piece) {
        let (d0, c0) = dot_cross(p0)?;
        let (d1, c1) = dot_cross(p1)?;
        let Some((tc_lo, tc_hi)) =
            surd_interval_for_linear_inequality(c0, c1, cross_lo, cross_hi, len_sq)?
        else {
            continue;
        };
        let Some((td_lo, td_hi)) =
            surd_interval_for_linear_inequality(d0, d1, dot_lo, dot_hi, len_sq)?
        else {
            continue;
        };
        let mut lo = LinearSurd {
            r: Fraction::ZERO,
            q: Fraction::ZERO,
        };
        let mut hi = LinearSurd {
            r: Fraction::ONE,
            q: Fraction::ZERO,
        };
        if tc_lo.cmp(lo, len_sq)? == Ordering::Greater {
            lo = tc_lo;
        }
        if td_lo.cmp(lo, len_sq)? == Ordering::Greater {
            lo = td_lo;
        }
        if tc_hi.cmp(hi, len_sq)? == Ordering::Less {
            hi = tc_hi;
        }
        if td_hi.cmp(hi, len_sq)? == Ordering::Less {
            hi = td_hi;
        }
        if lo.cmp(hi, len_sq)? != Ordering::Greater {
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

/// One closed-polygon boundary edge in exact rational coordinates.
type RationalEdge = ((Fraction, Fraction), (Fraction, Fraction));

/// One horizontal cross-section interval of a polygon union inside a y-slab,
/// bounded by the two non-horizontal edges that define its ends throughout
/// the slab.
#[derive(Clone, Copy)]
struct RationalInterval {
    left: RationalEdge,
    right: RationalEdge,
}

impl RationalInterval {
    fn x_left_at(&self, y: &Fraction) -> Result<Fraction, LvsError> {
        edge_x_at_rational(self.left, y)
    }

    fn x_right_at(&self, y: &Fraction) -> Result<Fraction, LvsError> {
        edge_x_at_rational(self.right, y)
    }
}

/// X-coordinate of the line through `edge` at height `y`, exact.
fn edge_x_at_rational(edge: RationalEdge, y: &Fraction) -> Result<Fraction, LvsError> {
    let ((ax, ay), (bx, by)) = edge;
    let dy = by.sub(ay).map_err(geom_err)?;
    let dx = bx.sub(ax).map_err(geom_err)?;
    let slope = dx.div(dy).map_err(geom_err)?;
    ax.add(slope.mul(y.sub(ay).map_err(geom_err)?).map_err(geom_err)?)
        .map_err(geom_err)
}

fn rational_piece_edges(points: &[(Fraction, Fraction)]) -> Vec<RationalEdge> {
    if points.len() < 3 {
        return Vec::new();
    }
    (0..points.len())
        .map(|i| (points[i], points[(i + 1) % points.len()]))
        .collect()
}

/// Slab boundaries across multiple rational shapes (each represented as a
/// union of rational polygon pieces): every vertex height and every
/// edge-edge intersection height, so inside each open slab every crossing
/// keeps its horizontal order and every interval identity is fixed.
fn critical_ys_pieces(
    shapes: &[&[Vec<(Fraction, Fraction)>]],
) -> Result<BTreeSet<Fraction>, LvsError> {
    let mut ys = BTreeSet::new();
    let mut edges: Vec<RationalEdge> = Vec::new();
    for shape in shapes {
        for piece in *shape {
            if piece.len() < 3 {
                continue;
            }
            for point in piece {
                ys.insert(point.1);
            }
            edges.extend(rational_piece_edges(piece));
        }
    }
    for (index, &(p, q)) in edges.iter().enumerate() {
        for &(r, s) in &edges[index + 1..] {
            if let Some(point) = segment_intersection_point(p, q, r, s)? {
                ys.insert(point.1);
            }
        }
    }
    Ok(ys)
}

/// Even-odd cross-section intervals of one rational polygon piece inside
/// the open slab `(y0, y1)`, evaluated at interior height `ym`.
fn slab_intervals_piece(
    piece: &[(Fraction, Fraction)],
    y0: &Fraction,
    y1: &Fraction,
    ym: &Fraction,
) -> Result<Vec<RationalInterval>, LvsError> {
    let mut crossings: Vec<(Fraction, RationalEdge)> = Vec::new();
    for edge in rational_piece_edges(piece) {
        let ((_, ay), (_, by)) = edge;
        if ay == by {
            continue;
        }
        let low = ay.min(by);
        let high = ay.max(by);
        if low.cmp(y0) != Ordering::Greater && high.cmp(y1) != Ordering::Less {
            crossings.push((edge_x_at_rational(edge, ym)?, edge));
        }
    }
    crossings.sort_by_key(|a| a.0);
    let mut intervals = Vec::new();
    for pair in crossings.as_chunks::<2>().0 {
        let width = pair[1].0.sub(pair[0].0).map_err(geom_err)?;
        if width.cmp(&Fraction::ZERO) == Ordering::Greater {
            intervals.push(RationalInterval {
                left: pair[0].1,
                right: pair[1].1,
            });
        }
    }
    Ok(intervals)
}

/// Merges overlapping or abutting cross-section intervals within a single
/// critical-y slab (ordered by midpoint `x`) into a sorted disjoint union.
fn merge_slab_intervals(
    mut cached: Vec<(Fraction, Fraction, RationalInterval)>,
) -> Vec<RationalInterval> {
    cached.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut union: Vec<(Fraction, Fraction, RationalInterval)> = Vec::new();
    for (left_x, right_x, interval) in cached {
        match union.last_mut() {
            Some(last) if left_x.cmp(&last.1) != Ordering::Greater => {
                if right_x.cmp(&last.1) == Ordering::Greater {
                    last.1 = right_x;
                    last.2.right = interval.right;
                }
            }
            _ => union.push((left_x, right_x, interval)),
        }
    }
    union.into_iter().map(|(_, _, iv)| iv).collect()
}

/// Merged horizontal cross-section intervals of a shape (possibly composed of
/// multiple rational pieces such as a path's segments and corner squares) inside
/// the open slab `(y0, y1)`.
fn slab_shape_intervals(
    pieces: &[Vec<(Fraction, Fraction)>],
    y0: &Fraction,
    y1: &Fraction,
    ym: &Fraction,
) -> Result<Vec<RationalInterval>, LvsError> {
    let mut cached: Vec<(Fraction, Fraction, RationalInterval)> = Vec::new();
    for piece in pieces {
        for interval in slab_intervals_piece(piece, y0, y1, ym)? {
            cached.push((interval.x_left_at(ym)?, interval.x_right_at(ym)?, interval));
        }
    }
    Ok(merge_slab_intervals(cached))
}

/// Exact trapezoids of `diff_pieces` (one shape's union of rational polygon
/// pieces) minus every cutter shape union (`cutters`), by an exact rational
/// y-slab sweep.
fn slab_union_minus_cutters(
    diff_pieces: &[Vec<(Fraction, Fraction)>],
    cutters: &[Vec<Vec<(Fraction, Fraction)>>],
) -> Result<Vec<Vec<(Fraction, Fraction)>>, LvsError> {
    let mut all_shapes: Vec<&[Vec<(Fraction, Fraction)>]> = Vec::with_capacity(1 + cutters.len());
    all_shapes.push(diff_pieces);
    for cutter in cutters {
        all_shapes.push(cutter.as_slice());
    }
    let ys: Vec<Fraction> = critical_ys_pieces(&all_shapes)?.into_iter().collect();
    let mut out = Vec::new();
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
        let diff_intervals = slab_shape_intervals(diff_pieces, y0, y1, &ym)?;
        if diff_intervals.is_empty() {
            continue;
        }
        let mut cutter_cached: Vec<(Fraction, Fraction, RationalInterval)> = Vec::new();
        for cutter in cutters {
            for interval in slab_shape_intervals(cutter, y0, y1, &ym)? {
                cutter_cached.push((
                    interval.x_left_at(&ym)?,
                    interval.x_right_at(&ym)?,
                    interval,
                ));
            }
        }
        let cutter_intervals = merge_slab_intervals(cutter_cached);

        for diff_interval in diff_intervals {
            let mut current = vec![diff_interval];
            for cutter in &cutter_intervals {
                let (cut_left, cut_right) = (cutter.x_left_at(&ym)?, cutter.x_right_at(&ym)?);
                let mut next = Vec::new();
                for piece in current {
                    let (left, right) = (piece.x_left_at(&ym)?, piece.x_right_at(&ym)?);
                    if cut_right.cmp(&left) != Ordering::Greater
                        || cut_left.cmp(&right) != Ordering::Less
                    {
                        next.push(piece);
                        continue;
                    }
                    if cut_left.cmp(&left) == Ordering::Greater {
                        next.push(RationalInterval {
                            left: piece.left,
                            right: cutter.left,
                        });
                    }
                    if right.cmp(&cut_right) == Ordering::Greater {
                        next.push(RationalInterval {
                            left: cutter.right,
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
                    out.push(quad);
                }
            }
        }
    }
    Ok(out)
}

/// Exact rational bounding box `(min_x, max_x, min_y, max_y)`.
type FractionBounds = (Fraction, Fraction, Fraction, Fraction);

/// One trapezoid of an intersection: the slab `y0..y1` and its x extent at
/// each of those two heights.
struct Part {
    y0: Fraction,
    y1: Fraction,
    bottom: (Fraction, Fraction),
    top: (Fraction, Fraction),
    area: Fraction,
}

/// The common intersection of `shapes` as disjoint trapezoids, where each
/// shape is a union of rational polygon pieces (rectangles, polygons,
/// rational trapezoids, or Manhattan/Pythagorean paths).
fn intersection_parts(shapes: &[&[Vec<(Fraction, Fraction)>]]) -> Result<Vec<Part>, LvsError> {
    if shapes.is_empty() {
        return Ok(Vec::new());
    }
    let ys: Vec<Fraction> = critical_ys_pieces(shapes)?.into_iter().collect();
    let mut parts = Vec::new();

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

        let mut common: Option<Vec<(Fraction, Fraction, RationalInterval)>> = None;
        for shape in shapes {
            let intervals = slab_shape_intervals(shape, y0, y1, &ym)?;
            let mut next: Vec<(Fraction, Fraction, RationalInterval)> = Vec::new();
            match common {
                None => {
                    for iv in intervals {
                        next.push((iv.x_left_at(&ym)?, iv.x_right_at(&ym)?, iv));
                    }
                }
                Some(prev) => {
                    for (pl, pr, piv) in prev {
                        for iv in &intervals {
                            let (ql, qr) = (iv.x_left_at(&ym)?, iv.x_right_at(&ym)?);
                            let (low_x, low_edge) = if pl.cmp(&ql) != Ordering::Less {
                                (pl, piv.left)
                            } else {
                                (ql, iv.left)
                            };
                            let (high_x, high_edge) = if pr.cmp(&qr) != Ordering::Greater {
                                (pr, piv.right)
                            } else {
                                (qr, iv.right)
                            };
                            if high_x.cmp(&low_x) == Ordering::Greater {
                                next.push((
                                    low_x,
                                    high_x,
                                    RationalInterval {
                                        left: low_edge,
                                        right: high_edge,
                                    },
                                ));
                            }
                        }
                    }
                }
            }
            if next.is_empty() {
                common = Some(Vec::new());
                break;
            }
            common = Some(next);
        }

        let Some(intervals) = common else {
            continue;
        };
        if intervals.is_empty() {
            continue;
        }
        let height = y1.sub(*y0).map_err(geom_err)?;
        for (_, _, iv) in intervals {
            let bottom = (iv.x_left_at(y0)?, iv.x_right_at(y0)?);
            let top = (iv.x_left_at(y1)?, iv.x_right_at(y1)?);
            let w0 = bottom.1.sub(bottom.0).map_err(geom_err)?;
            let w1 = top.1.sub(top.0).map_err(geom_err)?;
            let area = height
                .mul(w0.add(w1).map_err(geom_err)?)
                .map_err(geom_err)?
                .div(Fraction::TWO)
                .map_err(geom_err)?;
            if area.cmp(&Fraction::ZERO) != Ordering::Greater {
                continue;
            }
            parts.push(Part {
                y0: *y0,
                y1: *y1,
                bottom,
                top,
                area,
            });
        }
    }
    Ok(parts)
}

/// Total area and bounding box of some trapezoids, `None` when there are none.
fn parts_area_and_bounds<'a>(
    parts: impl IntoIterator<Item = &'a Part>,
) -> Result<Option<(Fraction, FractionBounds)>, LvsError> {
    let mut total: Option<(Fraction, FractionBounds)> = None;
    for part in parts {
        let min_x = part.bottom.0.min(part.top.0);
        let max_x = part.bottom.1.max(part.top.1);
        total = Some(match total {
            None => (part.area, (min_x, max_x, part.y0, part.y1)),
            Some((area, b)) => (
                area.add(part.area).map_err(geom_err)?,
                (
                    b.0.min(min_x),
                    b.1.max(max_x),
                    b.2.min(part.y0),
                    b.3.max(part.y1),
                ),
            ),
        });
    }
    Ok(total)
}

/// Exact positive intersection area and exact rational bounding box of the
/// common intersection of `shapes`, `None` when it has zero area.
fn union_intersection_area_and_bounds(
    shapes: &[&[Vec<(Fraction, Fraction)>]],
) -> Result<Option<(Fraction, FractionBounds)>, LvsError> {
    parts_area_and_bounds(&intersection_parts(shapes)?)
}

/// The area and bounds of each separate region of the common intersection:
/// trapezoids that share a stretch of edge are one region. A U-shaped gate
/// crossing a diffusion twice gives two channels.
fn intersection_regions(
    shapes: &[&[Vec<(Fraction, Fraction)>]],
) -> Result<Vec<(Fraction, FractionBounds)>, LvsError> {
    let parts = intersection_parts(shapes)?;
    let mut regions = UnionFind::new(parts.len());
    for (first, a) in parts.iter().enumerate() {
        for (second, b) in parts.iter().enumerate() {
            if a.y1 == b.y0
                && a.top.0.max(b.bottom.0).cmp(&a.top.1.min(b.bottom.1)) == Ordering::Less
            {
                regions.union(first, second);
            }
        }
    }
    let mut grouped: BTreeMap<usize, Vec<&Part>> = BTreeMap::new();
    for (index, part) in parts.iter().enumerate() {
        grouped.entry(regions.find(index)).or_default().push(part);
    }
    let mut out = Vec::with_capacity(grouped.len());
    for group in grouped.into_values() {
        out.extend(parts_area_and_bounds(group)?);
    }
    Ok(out)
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
        ExactGeom::Rational(points) => points_bounds_fraction(points, bounds),
        ExactGeom::Path(_) => {
            if let Some(pieces) = geom.as_rational_pieces() {
                let mut extrema: Option<(Fraction, Fraction, Fraction, Fraction)> = None;
                for piece in &pieces {
                    for &(x, y) in piece {
                        extrema = Some(match extrema {
                            None => (x, x, y, y),
                            Some((min_x, max_x, min_y, max_y)) => {
                                (min_x.min(x), max_x.max(x), min_y.min(y), max_y.max(y))
                            }
                        });
                    }
                }
                if let Some(b) = extrema {
                    return b;
                }
            }
            (
                Fraction::from_integer(bounds.min_x),
                Fraction::from_integer(bounds.max_x),
                Fraction::from_integer(bounds.min_y),
                Fraction::from_integer(bounds.max_y),
            )
        }
        _ => (
            Fraction::from_integer(bounds.min_x),
            Fraction::from_integer(bounds.max_x),
            Fraction::from_integer(bounds.min_y),
            Fraction::from_integer(bounds.max_y),
        ),
    }
}

fn points_bounds_fraction(
    points: &[(Fraction, Fraction)],
    fallback: Rect,
) -> (Fraction, Fraction, Fraction, Fraction) {
    let first = points.first().copied().unwrap_or((
        Fraction::from_integer(fallback.min_x),
        Fraction::from_integer(fallback.min_y),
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

/// The gate pieces and the diffusion pieces whose overlap is a channel.
type ChannelRegion = [Vec<Vec<(Fraction, Fraction)>>; 2];

/// One recognised MOSFET before ids are assigned.
struct DeviceSeed {
    channel: Rect,
    /// Gate and diffusion pieces whose overlap inside `channel` is the
    /// channel itself; `None` when they cannot be measured exactly.
    region: Option<ChannelRegion>,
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
    top_labels: &[LayoutLabel],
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
    // Cutting keeps the rectangle path when the cut shape and its active
    // cutters are rectangles. Any shape and cutters representable by exact
    // rational polygon pieces (polygons, rectangles, Manhattan and Pythagorean
    // paths) are split via the exact rational y-slab decomposition
    // `slab_union_minus_cutters` after prefiltering cutters to those that
    // actually touch and overlap the shape's bounds. Only an uncut path stays
    // its intact `ExactGeom::Path` (preserving exact segment geometry even for
    // irrational diagonals), and only an irrational diagonal path or cutter
    // with positive bbox overlap & exact touching falls back to bounding-box
    // cutting against active touching cutters.
    let mut nodes: Vec<Node> = Vec::new();
    let mut diff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut pdiff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut ndiff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut shape_node: Vec<Option<usize>> = vec![None; shapes.len()];
    for (index, shape) in shapes.iter().enumerate() {
        match role_of(index) {
            Role::Label | Role::Resistor | Role::Capacitor | Role::Nwell => {}
            Role::Diff | Role::PDiffusion | Role::NDiffusion => {
                // MOSFET diffusion is cut by gates; diode material is cut by
                // the opposite material, leaving only its exclusive region
                // as conducting pieces. The junction overlap is removed
                // from both materials, so it can join neither net.
                let (cutters, out_pieces) = match role_of(index) {
                    Role::PDiffusion => (ndiffs.as_slice(), &mut pdiff_pieces[index]),
                    Role::NDiffusion => (pdiffs.as_slice(), &mut ndiff_pieces[index]),
                    _ => (gates.as_slice(), &mut diff_pieces[index]),
                };
                let mut active_cutters = Vec::new();
                for &cutter in cutters {
                    if overlap(shape.rect, shapes[cutter].rect).is_some()
                        && touches_exact(&shape.geom, &shapes[cutter].geom)?
                    {
                        active_cutters.push(cutter);
                    }
                }
                let active_are_rect = active_cutters
                    .iter()
                    .all(|&cutter| matches!(shapes[cutter].geom, ExactGeom::Rect(_)));
                if matches!(shape.geom, ExactGeom::Rect(_)) && active_are_rect {
                    let mut pieces = vec![shape.rect];
                    for cutter in active_cutters {
                        pieces = pieces
                            .into_iter()
                            .flat_map(|piece| subtract(piece, shapes[cutter].rect))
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
                } else if active_cutters.is_empty()
                    && matches!(
                        shape.geom,
                        ExactGeom::Rect(_) | ExactGeom::Polygon(_) | ExactGeom::Path(_)
                    )
                {
                    let node = nodes.len();
                    nodes.push(Node {
                        spec: shape.spec,
                        geom: shape.geom.clone(),
                        rect: shape.rect,
                    });
                    out_pieces.push(node);
                } else if let (Some(diff_rat), Some(cutter_rats)) = (
                    shape.geom.as_rational_pieces(),
                    active_cutters
                        .iter()
                        .map(|&cutter| shapes[cutter].geom.as_rational_pieces())
                        .collect::<Option<Vec<_>>>(),
                ) {
                    for piece in slab_union_minus_cutters(&diff_rat, &cutter_rats)? {
                        let node = nodes.len();
                        nodes.push(Node {
                            spec: shape.spec,
                            rect: rational_bounds_rect(&piece),
                            geom: ExactGeom::Rational(piece),
                        });
                        out_pieces.push(node);
                    }
                } else if matches!(shape.geom, ExactGeom::Rational(_))
                    || shape.rect.min_x >= shape.rect.max_x
                    || shape.rect.min_y >= shape.rect.max_y
                {
                    // Degenerate zero-area shape: produces no conducting piece.
                    continue;
                } else {
                    // Irrational non-Pythagorean diagonal path with at least
                    // one intersecting cutter: cut bounding rectangle only by
                    // cutters that passed `touches_exact`.
                    let mut pieces = vec![shape.rect];
                    for cutter in active_cutters {
                        pieces = pieces
                            .into_iter()
                            .flat_map(|piece| subtract(piece, shapes[cutter].rect))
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
        stop_if_cancelled()?;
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
        stop_if_cancelled()?;
        if deck.layers()[nodes[first].spec].role != Role::Contact {
            continue;
        }
        for second in 0..nodes.len() {
            if first != second
                && deck.contact_joins(nodes[first].spec, nodes[second].spec)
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

    // GDSII text labels of the top cell (sub-cell pin names would repeat in
    // every placement). Each names the nets of its conductor under it.
    for text in deck.texts() {
        for label in top_labels
            .iter()
            .filter(|label| (label.layer, label.texttype) == (text.layer, text.texttype))
        {
            let (x, y) = label.position;
            let point = Rect {
                min_x: x,
                min_y: y,
                max_x: x,
                max_y: y,
            };
            let mut roots: BTreeSet<usize> = BTreeSet::new();
            for (node, entry) in nodes.iter().enumerate() {
                if entry.spec == text.conductor
                    && touches(point, entry.rect)
                    && touches_exact(&ExactGeom::Rect(point), &entry.geom)?
                {
                    roots.insert(union_find.find(node));
                }
            }
            if roots.len() != 1 {
                conflicts.push(Mismatch::new(
                    MismatchKind::LabelConflict,
                    format!(
                        "text '{}' at ({x}, {y}) is on {} {} nets; expected 1",
                        label.text,
                        roots.len(),
                        deck.layers()[text.conductor].name
                    ),
                    None,
                    Some(format!(
                        "{{\"label\":\"{}\"}}",
                        crate::report::escape(&label.text)
                    )),
                ));
                continue;
            }
            let net = *root_to_net
                .get(roots.first().expect("one root"))
                .expect("net");
            net_labels[net].insert(label.text.clone());
        }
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
    // Rectangle pairs keep the exact rectangle overlap. Pairs of rectangles,
    // polygons, or Manhattan/Pythagorean paths compute the exact channel
    // `gate ∩ diffusion` region via the rational slab sweep: `W` is its exact
    // extent along the wide axis and `L` is its exact intersection area
    // divided by `W`, quantized to the nearest database unit. Only an
    // irrational diagonal path pair uses bounding-box channel extent, and even
    // then only after `touches_exact` confirms true contact.
    let mut seeds: Vec<DeviceSeed> = Vec::new();
    let gate_groups = merged_shapes(&gates, &shapes)?;
    let diff_groups = merged_shapes(&diffs, &shapes)?;
    for gate_group in &gate_groups {
        for diff_group in &diff_groups {
            // Members of a group share a layer and a net.
            let (gate, diff) = (gate_group[0], diff_group[0]);
            let gate_shape = &shapes[gate];
            let diff_shape = &shapes[diff];
            let pieces: Vec<usize> = diff_group
                .iter()
                .flat_map(|&member| diff_pieces[member].iter().copied())
                .collect();
            let single = gate_group.len() == 1 && diff_group.len() == 1;
            let both_rect = single
                && matches!(gate_shape.geom, ExactGeom::Rect(_))
                && matches!(diff_shape.geom, ExactGeom::Rect(_));
            if both_rect {
                let Some(channel) = overlap(gate_shape.rect, diff_shape.rect) else {
                    continue;
                };
                let extent_x = channel.max_x - channel.min_x;
                let extent_y = channel.max_y - channel.min_y;
                let ends = channel_ends(extent_x <= extent_y, |split_x, side| {
                    Ok(side_net(&pieces, &nodes, channel, split_x, side))
                })?;
                let Some((split_x, first, second)) = ends else {
                    continue;
                };
                let (length, width) = if split_x {
                    (extent_x, extent_y)
                } else {
                    (extent_y, extent_x)
                };
                if joined_by_diffusion(&pieces, &nodes, first, second)? {
                    continue;
                }
                let (first, second) = (net_of_node[first], net_of_node[second]);
                let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                seeds.push(DeviceSeed {
                    channel,
                    region: None,
                    gate,
                    diff,
                    first,
                    second,
                    gate_net,
                    width,
                    length,
                });
            } else if let (Some(gate_pieces), Some(diff_rat_pieces)) = (
                union_pieces(gate_group, &shapes),
                union_pieces(diff_group, &shapes),
            ) {
                // Prefilter: a positive-area intersection requires overlapping
                // bounds and exact geometric contact.
                let mut contact = false;
                for &g in gate_group {
                    for &d in diff_group {
                        contact = contact
                            || (overlap(shapes[g].rect, shapes[d].rect).is_some()
                                && touches_exact(&shapes[g].geom, &shapes[d].geom)?);
                    }
                }
                if !contact {
                    continue;
                }
                for (area_fraction, bounds) in
                    intersection_regions(&[&gate_pieces, &diff_rat_pieces])?
                {
                    let (min_x, max_x, min_y, max_y) = bounds;
                    let extent_x = max_x.sub(min_x).map_err(geom_err)?;
                    let extent_y = max_y.sub(min_y).map_err(geom_err)?;
                    if extent_x.cmp(&Fraction::ZERO) != Ordering::Greater
                        || extent_y.cmp(&Fraction::ZERO) != Ordering::Greater
                    {
                        continue;
                    }
                    let preferred = extent_x.cmp(&extent_y) != Ordering::Greater;
                    let ends = channel_ends(preferred, |split_x, side| {
                        side_net_exact(&pieces, &nodes, &bounds, split_x, side)
                    })?;
                    let Some((split_x, first, second)) = ends else {
                        continue;
                    };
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
                    if joined_by_diffusion(&pieces, &nodes, first, second)? {
                        continue;
                    }
                    let (first, second) = (net_of_node[first], net_of_node[second]);
                    let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                    seeds.push(DeviceSeed {
                        channel,
                        region: Some([
                            pieces_over(channel, &gate_pieces),
                            pieces_over(channel, &diff_rat_pieces),
                        ]),
                        gate,
                        diff,
                        first,
                        second,
                        gate_net,
                        width,
                        length,
                    });
                }
            } else {
                // Irrational non-Pythagorean diagonal path pair: require exact
                // geometric touching before forming a channel from bounds.
                let Some(channel) = overlap(gate_shape.rect, diff_shape.rect) else {
                    continue;
                };
                if !touches_exact(&gate_shape.geom, &diff_shape.geom)? {
                    continue;
                }
                let extent_x = channel.max_x - channel.min_x;
                let extent_y = channel.max_y - channel.min_y;
                let ends = channel_ends(extent_x <= extent_y, |split_x, side| {
                    Ok(side_net(&pieces, &nodes, channel, split_x, side))
                })?;
                let Some((split_x, first, second)) = ends else {
                    continue;
                };
                let (length, width) = if split_x {
                    (extent_x, extent_y)
                } else {
                    (extent_y, extent_x)
                };
                if joined_by_diffusion(&pieces, &nodes, first, second)? {
                    continue;
                }
                let (first, second) = (net_of_node[first], net_of_node[second]);
                let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
                seeds.push(DeviceSeed {
                    channel,
                    region: None,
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
    let wells: Vec<&ExactGeom> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Nwell)
        .map(|index| &shapes[index].geom)
        .collect();
    let checks_polarity = !deck.indices(Role::Nwell).is_empty();
    for (index, seed) in seeds.into_iter().enumerate() {
        let polarity = if checks_polarity {
            let polarity = channel_polarity(seed.channel, seed.region.as_ref(), &wells)?;
            if polarity.is_none() {
                conflicts.push(Mismatch::new(
                    MismatchKind::ParameterMismatch,
                    format!(
                        "transistor M{index} at {} lies across the n-well edge",
                        rect_text(&seed.channel)
                    ),
                    Some(format!("{{\"channel\":{}}}", rect_json(&seed.channel))),
                    None,
                ));
            }
            polarity
        } else {
            None
        };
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
            model: polarity.map(|polarity| polarity.as_str().to_string()),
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
            if exact_overlap_area(&p_shape.geom, &n_shape.geom, p_shape.rect, n_shape.rect)?
                .is_none()
            {
                continue;
            }
            let (Some(anode), Some(cathode)) = (
                exclusive_net(
                    &pdiff_pieces[pdiff],
                    &nodes,
                    &net_of_node,
                    junction,
                    &n_shape.geom,
                )?,
                exclusive_net(
                    &ndiff_pieces[ndiff],
                    &nodes,
                    &net_of_node,
                    junction,
                    &p_shape.geom,
                )?,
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

/// Positive exact overlap area of two geometries when both decompose into
/// rational polygon pieces (rectangles, polygons, rational trapezoids, and
/// Manhattan/Pythagorean paths). When an irrational diagonal path is involved,
/// requires exact geometric touching first before taking the bounded rectangle
/// overlap.
fn exact_overlap_area(
    a: &ExactGeom,
    b: &ExactGeom,
    a_rect: Rect,
    b_rect: Rect,
) -> Result<Option<Fraction>, LvsError> {
    if !touches_exact(a, b)? {
        return Ok(None);
    }
    if let (Some(pa), Some(pb)) = (a.as_polygon(), b.as_polygon()) {
        let area = intersection_area(&pa, &pb).map_err(geom_err)?;
        if area.is_zero() {
            return Ok(None);
        }
        return Ok(Some(
            Fraction::new(area.numerator(), area.denominator()).map_err(geom_err)?,
        ));
    }
    if let (Some(pa), Some(pb)) = (a.as_rational_pieces(), b.as_rational_pieces()) {
        return Ok(union_intersection_area_and_bounds(&[&pa, &pb])?.map(|(area, _)| area));
    }
    Ok(overlap(a_rect, b_rect).map(|rect| Fraction::from_i128(rect_area(rect))))
}

/// Exact area common to two plates and a marker when all three decompose into
/// rational polygon pieces; otherwise gated on exact pairwise touching before
/// the bounded rectangle triple overlap.
fn triple_overlap_area(
    a: &ExactGeom,
    b: &ExactGeom,
    marker: &ExactGeom,
    a_rect: Rect,
    b_rect: Rect,
    marker_rect: Rect,
) -> Result<Option<Fraction>, LvsError> {
    if !touches_exact(a, marker)? || !touches_exact(b, marker)? || !touches_exact(a, b)? {
        return Ok(None);
    }
    if let (Some(pa), Some(pb), Some(pm)) = (
        a.as_rational_pieces(),
        b.as_rational_pieces(),
        marker.as_rational_pieces(),
    ) {
        return Ok(union_intersection_area_and_bounds(&[&pa, &pb, &pm])?.map(|(area, _)| area));
    }
    let Some(plate_overlap) = overlap(a_rect, b_rect) else {
        return Ok(None);
    };
    let Some(area_rect) = overlap(plate_overlap, marker_rect) else {
        return Ok(None);
    };
    Ok(Some(Fraction::from_i128(rect_area(area_rect))))
}

/// Exact filled area of a shape: rectangle area, polygon shoelace area,
/// rational shoelace area, or path exact union area (falling back to bounds
/// only for irrational non-Pythagorean diagonal paths).
fn shape_area_fraction(geom: &ExactGeom, bounds: Rect) -> Result<Fraction, LvsError> {
    match geom {
        ExactGeom::Rect(rect) => Ok(Fraction::from_i128(rect_area(*rect))),
        ExactGeom::Polygon(polygon) => {
            Fraction::new(polygon.abs_area2().map_err(geom_err)?, 2).map_err(geom_err)
        }
        ExactGeom::Path(path) => {
            if let Some(area) = path.area().map_err(geom_err)?.as_fraction() {
                Ok(area)
            } else {
                Ok(Fraction::from_i128(rect_area(bounds)))
            }
        }
        ExactGeom::Rational(points) => {
            if points.len() < 3 {
                return Ok(Fraction::ZERO);
            }
            let mut doubled = Fraction::ZERO;
            for i in 0..points.len() {
                let (x0, y0) = points[i];
                let (x1, y1) = points[(i + 1) % points.len()];
                let term = x0
                    .mul(y1)
                    .map_err(geom_err)?
                    .sub(x1.mul(y0).map_err(geom_err)?)
                    .map_err(geom_err)?;
                doubled = doubled.add(term).map_err(geom_err)?;
            }
            let abs_doubled = if doubled.is_negative() {
                Fraction::ZERO.sub(doubled).map_err(geom_err)?
            } else {
                doubled
            };
            abs_doubled.div(Fraction::TWO).map_err(geom_err)
        }
    }
}

/// The pieces whose bounds touch `channel`; no other can add to its area.
fn pieces_over(
    channel: Rect,
    pieces: &[Vec<(Fraction, Fraction)>],
) -> Vec<Vec<(Fraction, Fraction)>> {
    let at = |value: i64| Fraction::from_i128(value.into());
    let (min_x, min_y) = (at(channel.min_x), at(channel.min_y));
    let (max_x, max_y) = (at(channel.max_x), at(channel.max_y));
    pieces
        .iter()
        .filter(|piece| {
            !(piece.iter().all(|point| point.0 < min_x)
                || piece.iter().all(|point| point.0 > max_x)
                || piece.iter().all(|point| point.1 < min_y)
                || piece.iter().all(|point| point.1 > max_y))
        })
        .cloned()
        .collect()
}

/// PMOS when the n-wells cover the whole channel, NMOS when they cover none
/// of it, `None` when they cover part.
fn channel_polarity(
    channel: Rect,
    region: Option<&ChannelRegion>,
    wells: &[&ExactGeom],
) -> Result<Option<Polarity>, LvsError> {
    let pieces = |geom: &ExactGeom| {
        geom.as_rational_pieces().ok_or_else(|| {
            LvsError("an n-well drawn as a slanted path cannot be measured".to_string())
        })
    };
    let mut well_pieces = Vec::new();
    for well in wells {
        well_pieces.extend(pieces(well)?);
    }
    if well_pieces.is_empty() {
        return Ok(Some(Polarity::Nmos));
    }
    let channel_pieces = pieces(&ExactGeom::Rect(channel))?;
    let mut shape: Vec<&[Vec<(Fraction, Fraction)>]> = vec![&channel_pieces];
    if let Some([gate, diff]) = region {
        shape.extend([gate.as_slice(), diff.as_slice()]);
    }
    let area = |layers: &[&[Vec<(Fraction, Fraction)>]]| -> Result<Fraction, LvsError> {
        Ok(union_intersection_area_and_bounds(layers)?.map_or(Fraction::ZERO, |found| found.0))
    };
    let whole = area(&shape)?;
    shape.push(&well_pieces);
    let covered = area(&shape)?;
    Ok(if covered.is_zero() {
        Some(Polarity::Nmos)
    } else if covered == whole {
        Some(Polarity::Pmos)
    } else {
        None
    })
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
/// junction, when they all resolve to one net. Participating pieces must touch
/// both `junction` (prefilter) and `opposite_geom` (exact geometry contact) so
/// a non-touching piece sitting inside a concave bounding-box notch never
/// participates falsely.
fn exclusive_net(
    pieces: &[usize],
    nodes: &[Node],
    net_of_node: &[usize],
    junction: Rect,
    opposite_geom: &ExactGeom,
) -> Result<Option<usize>, LvsError> {
    let mut nets = BTreeSet::new();
    for &piece in pieces {
        if touches(nodes[piece].rect, junction) && touches_exact(&nodes[piece].geom, opposite_geom)?
        {
            nets.insert(net_of_node[piece]);
        }
    }
    Ok((nets.len() == 1).then(|| *nets.iter().next().expect("one net")))
}

fn side_net(
    pieces: &[usize],
    nodes: &[Node],
    channel: Rect,
    split_x: bool,
    side: usize,
) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for &piece in pieces {
        let rect = nodes[piece].rect;
        // A source or drain faces its channel across the other axis.
        let faces = if split_x {
            rect.min_y.max(channel.min_y) < rect.max_y.min(channel.max_y)
        } else {
            rect.min_x.max(channel.min_x) < rect.max_x.min(channel.max_x)
        };
        if !faces {
            continue;
        }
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
            best = Some((key, piece));
        }
    }
    best.map(|(_, piece)| piece)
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
        let b = geom_bounds_fraction(&entry.geom, entry.rect);
        let (min_a, max_a) = if split_x { (b.0, b.1) } else { (b.2, b.3) };
        // A source or drain faces its channel across the other axis.
        let faces = if split_x {
            b.2.max(channel_bounds.2).cmp(&b.3.min(channel_bounds.3)) == Ordering::Less
        } else {
            b.0.max(channel_bounds.0).cmp(&b.1.min(channel_bounds.1)) == Ordering::Less
        };
        if !faces {
            continue;
        }
        // Compare doubled centres to stay exact without division.
        let centre2 = min_a.add(max_a).map_err(geom_err)?;
        let eligible = if side == 0 {
            centre2.cmp(&chan_centre2) == Ordering::Less
        } else {
            centre2.cmp(&chan_centre2) == Ordering::Greater
        };
        // The nearest piece is the one whose edge facing the channel reaches
        // furthest towards it; a wide piece's centre says nothing about that.
        let nearer = if side == 0 { max_a } else { min_a };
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
            best = Some((nearer, piece));
        }
    }
    Ok(best.map(|(_, piece)| piece))
}

/// Groups the shapes of each layer that touch: a gate or a diffusion may be
/// drawn as several overlapping or abutting shapes, and a channel over two of
/// them is one transistor. Shapes without an exact rational outline stay
/// alone.
fn merged_shapes(members: &[usize], shapes: &[FlatShape]) -> Result<Vec<Vec<usize>>, LvsError> {
    let mut joined = UnionFind::new(members.len());
    let exact: Vec<bool> = members
        .iter()
        .map(|&m| shapes[m].geom.as_rational_pieces().is_some())
        .collect();
    for a in 0..members.len() {
        for b in a + 1..members.len() {
            let (first, second) = (&shapes[members[a]], &shapes[members[b]]);
            if exact[a]
                && exact[b]
                && first.spec == second.spec
                && touches(first.rect, second.rect)
                && touches_exact(&first.geom, &second.geom)?
            {
                joined.union(a, b);
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, &member) in members.iter().enumerate() {
        groups.entry(joined.find(index)).or_default().push(member);
    }
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    groups.sort_by_key(|group| group[0]);
    Ok(groups)
}

/// The rational pieces of all the shapes in a group.
fn union_pieces(group: &[usize], shapes: &[FlatShape]) -> Option<Vec<Vec<(Fraction, Fraction)>>> {
    let mut pieces = Vec::new();
    for &member in group {
        pieces.extend(shapes[member].geom.as_rational_pieces()?);
    }
    Some(pieces)
}

/// The source and drain pieces of a channel and the axis the current takes:
/// the one with diffusion on both sides, the `preferred` one (across the
/// shorter extent) when both have it. A transistor longer than it is wide
/// has its diffusion only along the longer extent.
fn channel_ends(
    preferred: bool,
    side: impl Fn(bool, usize) -> Result<Option<usize>, LvsError>,
) -> Result<Option<(bool, usize, usize)>, LvsError> {
    for split_x in [preferred, !preferred] {
        if let (Some(first), Some(second)) = (side(split_x, 0)?, side(split_x, 1)?) {
            return Ok(Some((split_x, first, second)));
        }
    }
    Ok(None)
}

/// Whether two diffusion pieces are still joined through diffusion, as they
/// are when a gate does not cross all of it: then they are not a source and a
/// drain. Two separate pieces may well share a net, as in decoupling cells.
fn joined_by_diffusion(
    pieces: &[usize],
    nodes: &[Node],
    first: usize,
    second: usize,
) -> Result<bool, LvsError> {
    let mut reached = vec![first];
    let mut next = 0;
    while next < reached.len() {
        let from = reached[next];
        next += 1;
        for &piece in pieces {
            if !reached.contains(&piece)
                && touches(nodes[from].rect, nodes[piece].rect)
                && touches_exact(&nodes[from].geom, &nodes[piece].geom)?
            {
                if piece == second {
                    return Ok(true);
                }
                reached.push(piece);
            }
        }
    }
    Ok(false)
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

#[cfg(test)]
mod polarity_tests {
    use super::*;

    #[test]
    fn a_bent_channel_inside_its_well_is_pmos() {
        let square = |x0, y0, x1, y1| {
            let at =
                |x: i64, y: i64| (Fraction::from_i128(x.into()), Fraction::from_i128(y.into()));
            vec![at(x0, y0), at(x1, y0), at(x1, y1), at(x0, y1)]
        };
        // An L-shaped gate: its bounding box is larger than the channel.
        let gate = vec![
            square(30, 0, 40, 50),
            square(30, 50, 50, 60),
            square(40, 60, 50, 100),
        ];
        let diff = vec![square(0, 0, 100, 100)];
        let channel = Rect {
            min_x: 30,
            min_y: 0,
            max_x: 50,
            max_y: 100,
        };
        let well = ExactGeom::Polygon(
            Polygon::new(vec![
                (30, 0),
                (40, 0),
                (40, 50),
                (50, 50),
                (50, 100),
                (40, 100),
                (40, 60),
                (30, 60),
            ])
            .unwrap(),
        );
        let region = [gate, diff];
        let polarity = channel_polarity(channel, Some(&region), &[&well]).unwrap();
        assert_eq!(polarity, Some(Polarity::Pmos));
    }
}
