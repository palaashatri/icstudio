//! Flattening and geometric checks.
//!
//! The hierarchy is walked from the top cell, carrying the chain of instance
//! transforms, and a leaf shape is mapped to absolute coordinates by applying
//! the chain from the innermost instance outwards.
//!
//! Shape geometry keeps its drawn form: rectangles stay rectangles, polygons
//! stay exact [`Polygon`]s and paths stay exact [`PathGeometry`] footprints
//! (every vertex is transformed, which is exact for the GDS quarter-turn/mirror
//! transforms). A path is the union of its per-segment half-width offset quads
//! and its square vertex caps; nothing is reduced to a bounding box.
//!
//! The checks are exact over those shapes:
//!
//! - `min_width`: a rectangle's width is its smaller extent. A polygon's width
//!   is the minimum exact Euclidean distance between boundary elements that do
//!   not share a vertex: every pair of non-adjacent edges plus every vertex
//!   against a non-incident edge (the latter catches sharp spikes that a purely
//!   edge-pair measure misses). A path is exactly `width` wide along every
//!   segment and cap by construction; it is narrower only where non-adjacent
//!   segments pinch, measured exactly as the centerline distance minus the
//!   width.
//! - `min_spacing`: the exact closed-set Euclidean distance between any pair of
//!   shapes on the rule's layers (rectangle-rectangle, rectangle-polygon and
//!   polygon-polygon via the polygon kernel, and any pair involving a path via
//!   its exact footprint distance: the centerline distance minus the half
//!   widths, clamped at zero, with square caps measured exactly). A pair
//!   violates when the distance is strictly below the rule value, so touching
//!   shapes violate a positive spacing rule.
//! - `enclosure`: the enclosed shape must be contained in the enclosing shape
//!   with at least the rule margin between their boundaries. Rectangle pairs
//!   keep the exact per-side margin test; other pairs use exact point
//!   containment, exact edge-crossing tests, and the exact boundary distance.
//!   A path as the enclosed shape is checked through every centerline vertex
//!   and the exact footprint boundary distance; a path as the enclosing shape
//!   is checked at the enclosed shape's vertices against the half-width
//!   clearance (a bounded check, documented at [`encloses_shape`]).
//!
//! Violation markers are the offending geometry's bounding box: the exact
//! integer footprint bounds for a path. The polygon and path kernels compute
//! with checked 128-bit intermediates; overflow is reported as a [`DrcError`],
//! never wrapped.

use icstudio_geometry::{
    PathGeometry, Polygon, Rect as ExactRect, SquaredDistance, edge_rect_min_squared_distance,
};
use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::deck::{LayerSpec, Rule, RuleDeck, RuleKind};
use crate::{DrcError, DrcReport, Violation};

/// One boundary edge as its two endpoints.
type Edge = ((i64, i64), (i64, i64));

/// Exact absolute geometry of one flattened shape.
#[derive(Debug, Clone)]
enum ShapeGeometry {
    /// Axis-aligned rectangle.
    Rect(Rect),
    /// Exact filled polygon in absolute coordinates.
    Polygon(Polygon),
    /// Exact stroked-path footprint in absolute coordinates.
    Path(PathGeometry),
}

impl ShapeGeometry {
    /// Exact bounding rectangle (the tightest integer enclosure for a path).
    fn bounds(&self) -> Result<Rect, DrcError> {
        match self {
            ShapeGeometry::Rect(rect) => Ok(*rect),
            ShapeGeometry::Polygon(polygon) => Ok(project_rect(polygon.bounds())),
            ShapeGeometry::Path(path) => Ok(project_rect(path.bounds()?)),
        }
    }

    /// Boundary vertices: rectangle corners, polygon vertices, or the
    /// centerline vertices of a path (the footprint boundary of a diagonal
    /// path is irrational; predicates use the path kernel instead).
    fn vertices(&self) -> Vec<(i64, i64)> {
        match self {
            ShapeGeometry::Rect(rect) => rect_corners(*rect).to_vec(),
            ShapeGeometry::Polygon(polygon) => polygon.points().to_vec(),
            ShapeGeometry::Path(path) => path.points().to_vec(),
        }
    }

    /// Boundary edges, including the implicit closing edge. For a path these
    /// are the centerline edges; the footprint is `width` around them.
    fn edges(&self) -> Vec<Edge> {
        match self {
            ShapeGeometry::Rect(rect) => rect_edges(*rect).to_vec(),
            ShapeGeometry::Polygon(polygon) => polygon.edges().collect(),
            ShapeGeometry::Path(path) => path
                .segments()
                .into_iter()
                .map(|segment| (segment.start(), segment.end()))
                .collect(),
        }
    }

    /// Closed-set point containment (boundary counts as inside).
    fn contains_point(&self, point: (i64, i64)) -> Result<bool, DrcError> {
        match self {
            ShapeGeometry::Rect(rect) => Ok(rect_contains(*rect, point)),
            ShapeGeometry::Polygon(polygon) => Ok(polygon.contains_point(point)?),
            ShapeGeometry::Path(path) => Ok(path.contains_point(point)?),
        }
    }
}

/// One absolute shape produced by flattening.
#[derive(Debug, Clone)]
struct FlatShape {
    layer: u16,
    datatype: u16,
    geometry: ShapeGeometry,
    cell: String,
}

/// Runs every rule of `deck` over the flattened `layout`.
///
/// The layout is validated first (hierarchy DAG, geometry, names). Violations
/// are sorted deterministically by rule, marker coordinates, then cell.
pub fn run(layout: &Layout, deck: &RuleDeck) -> Result<DrcReport, DrcError> {
    layout.validate()?;
    let shapes = flatten(layout)?;
    let mut violations = Vec::new();
    for rule in &deck.rules {
        match rule.kind {
            RuleKind::MinWidth => check_min_width(rule, &shapes, &mut violations)?,
            RuleKind::MinSpacing => check_min_spacing(rule, &shapes, &mut violations)?,
            RuleKind::Enclosure => check_enclosure(rule, &shapes, &mut violations)?,
        }
    }
    sort_violations(&mut violations);
    Ok(DrcReport {
        layout: layout.name.clone(),
        violations,
        checked_rules: deck.rules.len(),
        checked_shapes: shapes.len(),
    })
}

fn flatten(layout: &Layout) -> Result<Vec<FlatShape>, DrcError> {
    let mut shapes = Vec::new();
    let mut chain = Vec::new();
    visit(layout, &layout.top, &mut chain, &mut shapes)?;
    Ok(shapes)
}

fn visit(
    layout: &Layout,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    out: &mut Vec<FlatShape>,
) -> Result<(), DrcError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        DrcError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        out.push(FlatShape {
            layer: shape.layer,
            datatype: shape.datatype,
            geometry: map_geometry(&shape.geometry, chain)?,
            cell: cell.name.clone(),
        });
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        visit(layout, &instance.cell, chain, out)?;
        chain.pop();
    }
    Ok(())
}

/// Maps drawn geometry to absolute coordinates, keeping its exact form.
fn map_geometry(
    geometry: &Geometry,
    chain: &[(Transform, (i64, i64))],
) -> Result<ShapeGeometry, DrcError> {
    match geometry {
        Geometry::Rectangle(rect) => Ok(ShapeGeometry::Rect(map_rect(*rect, chain)?)),
        Geometry::Path { points, width } => {
            let mapped = points
                .iter()
                .map(|&point| map_point(point, chain))
                .collect::<Result<Vec<_>, _>>()?;
            let path = PathGeometry::new(mapped, *width)
                .map_err(|error| DrcError(format!("invalid path: {error}")))?;
            Ok(ShapeGeometry::Path(path))
        }
        Geometry::Polygon(points) => {
            let mapped = points
                .iter()
                .map(|&point| map_point(point, chain))
                .collect::<Result<Vec<_>, _>>()?;
            let polygon = Polygon::new(mapped)
                .map_err(|error| DrcError(format!("invalid polygon: {error}")))?;
            Ok(ShapeGeometry::Polygon(polygon))
        }
    }
}

/// Maps a cell-coordinate rectangle through the instance chain.
fn map_rect(rect: Rect, chain: &[(Transform, (i64, i64))]) -> Result<Rect, DrcError> {
    let corners = [
        (rect.min_x, rect.min_y),
        (rect.max_x, rect.min_y),
        (rect.max_x, rect.max_y),
        (rect.min_x, rect.max_y),
    ];
    let (mut min_x, mut min_y) = (i128::MAX, i128::MAX);
    let (mut max_x, mut max_y) = (i128::MIN, i128::MIN);
    for (x, y) in corners {
        let (mut x, mut y) = (i128::from(x), i128::from(y));
        for (transform, origin) in chain.iter().rev() {
            (x, y) = apply_transform(*transform, x, y);
            x += i128::from(origin.0);
            y += i128::from(origin.1);
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    Ok(Rect {
        min_x: to_i64(min_x, "X")?,
        min_y: to_i64(min_y, "Y")?,
        max_x: to_i64(max_x, "X")?,
        max_y: to_i64(max_y, "Y")?,
    })
}

/// Maps one point through the instance chain.
fn map_point(point: (i64, i64), chain: &[(Transform, (i64, i64))]) -> Result<(i64, i64), DrcError> {
    let (mut x, mut y) = (i128::from(point.0), i128::from(point.1));
    for (transform, origin) in chain.iter().rev() {
        (x, y) = apply_transform(*transform, x, y);
        x += i128::from(origin.0);
        y += i128::from(origin.1);
    }
    Ok((to_i64(x, "X")?, to_i64(y, "Y")?))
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

fn to_i64(value: i128, axis: &str) -> Result<i64, DrcError> {
    i64::try_from(value).map_err(|_| {
        DrcError(format!(
            "flattened {axis} coordinate {value} does not fit signed 64-bit database units"
        ))
    })
}

fn on(shape: &FlatShape, spec: &LayerSpec) -> bool {
    shape.layer == spec.layer && shape.datatype == spec.datatype
}

fn project_rect(rect: ExactRect) -> Rect {
    Rect {
        min_x: rect.min_x,
        min_y: rect.min_y,
        max_x: rect.max_x,
        max_y: rect.max_y,
    }
}

fn exact_rect(rect: Rect) -> ExactRect {
    ExactRect::new(rect.min_x, rect.min_y, rect.max_x, rect.max_y)
        .expect("validated layout rectangles are ordered")
}

fn rect_corners(rect: Rect) -> [(i64, i64); 4] {
    [
        (rect.min_x, rect.min_y),
        (rect.max_x, rect.min_y),
        (rect.max_x, rect.max_y),
        (rect.min_x, rect.max_y),
    ]
}

fn rect_edges(rect: Rect) -> [Edge; 4] {
    let corners = rect_corners(rect);
    [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[3]),
        (corners[3], corners[0]),
    ]
}

fn rect_contains(rect: Rect, point: (i64, i64)) -> bool {
    (rect.min_x..=rect.max_x).contains(&point.0) && (rect.min_y..=rect.max_y).contains(&point.1)
}

// --- Exact distances -------------------------------------------------------

/// Exact squared distance of a shape pair.
enum PairDistance {
    /// Axis gaps of a rectangle pair; the squared distance is `dx^2 + dy^2`.
    AxisGaps { dx: i128, dy: i128 },
    /// Exact rational squared distance from the polygon kernel.
    Rational(SquaredDistance),
    /// Exact footprint distance from the path kernel (centerline distance
    /// minus half widths, with square caps measured exactly).
    Path(icstudio_geometry::PathDistance),
}

/// Whether the pair distance is strictly below `value`.
fn closer_than(distance: &PairDistance, value: i64) -> Result<bool, DrcError> {
    let limit = i128::from(value) * i128::from(value);
    match distance {
        PairDistance::AxisGaps { dx, dy } => {
            // A gap at or beyond the rule value already proves the pair is not
            // closer; this also keeps the squares inside `i128`.
            if *dx > i128::from(value) || *dy > i128::from(value) {
                return Ok(false);
            }
            Ok(dx * dx + dy * dy < limit)
        }
        PairDistance::Rational(distance) => Ok(below_square(*distance, value)),
        PairDistance::Path(distance) => Ok(distance.closer_than(value)?),
    }
}

/// Exact comparison `distance < value^2` for a non-negative integer `value`.
fn below_square(distance: SquaredDistance, value: i64) -> bool {
    let limit = i128::from(value) * i128::from(value);
    match limit.checked_mul(distance.denominator()) {
        Some(scale) => distance.numerator() < scale,
        // The scaled threshold exceeds `i128::MAX`, so it is above every
        // representable numerator.
        None => true,
    }
}

/// Exact closed-set squared distance between two shapes.
fn pair_distance(a: &ShapeGeometry, b: &ShapeGeometry) -> Result<PairDistance, DrcError> {
    match (a, b) {
        (ShapeGeometry::Rect(first), ShapeGeometry::Rect(second)) => Ok(PairDistance::AxisGaps {
            dx: axis_gap(first.min_x, first.max_x, second.min_x, second.max_x),
            dy: axis_gap(first.min_y, first.max_y, second.min_y, second.max_y),
        }),
        (ShapeGeometry::Rect(rect), ShapeGeometry::Polygon(polygon))
        | (ShapeGeometry::Polygon(polygon), ShapeGeometry::Rect(rect)) => Ok(
            PairDistance::Rational(polygon.min_squared_distance_to_rect(&exact_rect(*rect))?),
        ),
        (ShapeGeometry::Polygon(first), ShapeGeometry::Polygon(second)) => Ok(
            PairDistance::Rational(polygon_polygon_squared_distance(first, second)?),
        ),
        (ShapeGeometry::Path(path), ShapeGeometry::Rect(rect))
        | (ShapeGeometry::Rect(rect), ShapeGeometry::Path(path)) => Ok(PairDistance::Path(
            path.min_distance_to_rect(&exact_rect(*rect))?,
        )),
        (ShapeGeometry::Path(path), ShapeGeometry::Polygon(polygon))
        | (ShapeGeometry::Polygon(polygon), ShapeGeometry::Path(path)) => {
            Ok(PairDistance::Path(path.min_distance_to_polygon(polygon)?))
        }
        (ShapeGeometry::Path(first), ShapeGeometry::Path(second)) => {
            Ok(PairDistance::Path(first.min_distance_to_path(second)?))
        }
    }
}

/// Gap between two intervals on one axis, zero when they overlap or touch.
fn axis_gap(a_min: i64, a_max: i64, b_min: i64, b_max: i64) -> i128 {
    (i128::from(b_min) - i128::from(a_max))
        .max(i128::from(a_min) - i128::from(b_max))
        .max(0)
}

/// Exact squared distance between two filled polygons: zero when they
/// intersect (including containment), otherwise the minimum over all edge
/// pairs of the exact segment-segment distance.
fn polygon_polygon_squared_distance(
    first: &Polygon,
    second: &Polygon,
) -> Result<SquaredDistance, DrcError> {
    if first.intersects(second)? {
        return Ok(SquaredDistance::ZERO);
    }
    let mut best: Option<SquaredDistance> = None;
    for (a, b) in first.edges() {
        for (c, d) in second.edges() {
            best = Some(merge(best, segment_segment_squared_distance(a, b, c, d)?));
        }
    }
    Ok(best.expect("a validated polygon has at least one edge"))
}

/// Minimum of an optional running minimum and a new candidate.
fn merge(best: Option<SquaredDistance>, candidate: SquaredDistance) -> SquaredDistance {
    match best {
        Some(current) => current.min(candidate),
        None => candidate,
    }
}

/// Exact squared distance between two closed segments: zero when they
/// intersect, otherwise the minimum of the four endpoint-to-segment distances.
fn segment_segment_squared_distance(
    a: (i64, i64),
    b: (i64, i64),
    c: (i64, i64),
    d: (i64, i64),
) -> Result<SquaredDistance, DrcError> {
    if segments_intersect(a, b, c, d)? {
        return Ok(SquaredDistance::ZERO);
    }
    let mut best = point_segment_squared_distance(a, c, d)?;
    best = best.min(point_segment_squared_distance(b, c, d)?);
    best = best.min(point_segment_squared_distance(c, a, b)?);
    best = best.min(point_segment_squared_distance(d, a, b)?);
    Ok(best)
}

/// Exact squared distance from `point` to the closed segment `a`-`b`.
///
/// The geometry kernel exposes point-to-segment distance only through
/// [`edge_rect_min_squared_distance`]. A degenerate point rectangle makes that
/// function return the minimum of both endpoint distances and the projection
/// distance; the projection distance is never larger, so the result is exactly
/// the point-to-segment distance.
fn point_segment_squared_distance(
    point: (i64, i64),
    a: (i64, i64),
    b: (i64, i64),
) -> Result<SquaredDistance, DrcError> {
    let rect =
        ExactRect::new(point.0, point.1, point.0, point.1).expect("a point rectangle is ordered");
    Ok(edge_rect_min_squared_distance(a, b, &rect)?)
}

/// Exact minimum width of a polygon boundary.
///
/// Convention: the minimum Euclidean distance between boundary elements that
/// do not share a vertex -- every pair of non-adjacent edges plus every vertex
/// against a non-incident edge. Adjacent edges meet at their shared vertex
/// (distance zero) and are excluded; the vertex-to-edge terms matter for sharp
/// spikes, where all edges incident to the tip are adjacent to the opposite
/// edge.
fn polygon_min_width_squared(polygon: &Polygon) -> Result<SquaredDistance, DrcError> {
    let edges: Vec<Edge> = polygon.edges().collect();
    let mut best: Option<SquaredDistance> = None;
    for (index, &(a, b)) in edges.iter().enumerate() {
        for &(c, d) in &edges[index + 1..] {
            if shares_vertex(a, b, c, d) {
                continue;
            }
            best = Some(merge(best, segment_segment_squared_distance(a, b, c, d)?));
        }
    }
    for &vertex in polygon.points() {
        for &(a, b) in &edges {
            if vertex == a || vertex == b {
                continue;
            }
            best = Some(merge(best, point_segment_squared_distance(vertex, a, b)?));
        }
    }
    Ok(best.expect("a validated polygon has a vertex and a non-incident edge"))
}

fn shares_vertex(a: (i64, i64), b: (i64, i64), c: (i64, i64), d: (i64, i64)) -> bool {
    a == c || a == d || b == c || b == d
}

// --- Exact segment predicates ---------------------------------------------

fn geometry_overflow() -> DrcError {
    DrcError("polygon coordinate arithmetic overflowed 128-bit intermediates".to_string())
}

/// Exact orientation of `c` relative to the directed line `a -> b`: positive
/// left, negative right, zero collinear.
fn orientation(a: (i64, i64), b: (i64, i64), c: (i64, i64)) -> Result<i128, DrcError> {
    let abx = i128::from(b.0) - i128::from(a.0);
    let aby = i128::from(b.1) - i128::from(a.1);
    let acx = i128::from(c.0) - i128::from(a.0);
    let acy = i128::from(c.1) - i128::from(a.1);
    abx.checked_mul(acy)
        .and_then(|first| {
            aby.checked_mul(acx)
                .and_then(|second| first.checked_sub(second))
        })
        .ok_or_else(geometry_overflow)
}

fn value_between(a: i64, b: i64, value: i64) -> bool {
    (a.min(b)..=a.max(b)).contains(&value)
}

fn point_on_segment(a: (i64, i64), b: (i64, i64), point: (i64, i64), orientation: i128) -> bool {
    orientation == 0 && value_between(a.0, b.0, point.0) && value_between(a.1, b.1, point.1)
}

/// Exact closed segment intersection: true when the segments cross or touch.
fn segments_intersect(
    a: (i64, i64),
    b: (i64, i64),
    c: (i64, i64),
    d: (i64, i64),
) -> Result<bool, DrcError> {
    let o1 = orientation(a, b, c)?;
    let o2 = orientation(a, b, d)?;
    let o3 = orientation(c, d, a)?;
    let o4 = orientation(c, d, b)?;
    if ((o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0)) && ((o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0)) {
        return Ok(true);
    }
    Ok(point_on_segment(a, b, c, o1)
        || point_on_segment(a, b, d, o2)
        || point_on_segment(c, d, a, o3)
        || point_on_segment(c, d, b, o4))
}

/// Strict transversal crossing: each segment has the other's endpoints on
/// opposite sides. Touching at an endpoint or along a collinear span is not a
/// proper crossing.
fn properly_crosses(
    a: (i64, i64),
    b: (i64, i64),
    c: (i64, i64),
    d: (i64, i64),
) -> Result<bool, DrcError> {
    let o1 = orientation(a, b, c)?;
    let o2 = orientation(a, b, d)?;
    let o3 = orientation(c, d, a)?;
    let o4 = orientation(c, d, b)?;
    Ok(((o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0)) && ((o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0)))
}

// --- Checks ----------------------------------------------------------------

fn check_min_width(
    rule: &Rule,
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let spec = &rule.layers[0];
    for shape in shapes.iter().filter(|shape| on(shape, spec)) {
        let marker = shape.geometry.bounds()?;
        match &shape.geometry {
            ShapeGeometry::Rect(rect) => {
                let width = i128::from(rect.max_x) - i128::from(rect.min_x);
                let height = i128::from(rect.max_y) - i128::from(rect.min_y);
                if width < i128::from(rule.value) || height < i128::from(rule.value) {
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker,
                        cell: shape.cell.clone(),
                        message: format!(
                            "min_width: shape is {width} x {height} DBU, below {} DBU",
                            rule.value
                        ),
                    });
                }
            }
            ShapeGeometry::Polygon(polygon) => {
                let width = polygon_min_width_squared(polygon)?;
                if below_square(width, rule.value) {
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker,
                        cell: shape.cell.clone(),
                        message: format!(
                            "min_width: polygon with {} vertices is narrower than {} DBU \
                             (bbox {} x {} DBU)",
                            polygon.vertex_count(),
                            rule.value,
                            i128::from(marker.max_x) - i128::from(marker.min_x),
                            i128::from(marker.max_y) - i128::from(marker.min_y)
                        ),
                    });
                }
            }
            ShapeGeometry::Path(path) => {
                if path.narrower_than(rule.value)? {
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker,
                        cell: shape.cell.clone(),
                        message: format!(
                            "min_width: path of width {} DBU over {} segment(s) is narrower \
                             than {} DBU",
                            path.width(),
                            path.segments().len(),
                            rule.value
                        ),
                    });
                }
            }
        }
    }
    Ok(())
}

fn check_min_spacing(
    rule: &Rule,
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let first = &rule.layers[0];
    let second = &rule.layers[1];
    for (index, a) in shapes.iter().enumerate() {
        for b in &shapes[index + 1..] {
            let matches = (on(a, first) && on(b, second)) || (on(a, second) && on(b, first));
            if !matches {
                continue;
            }
            let distance = pair_distance(&a.geometry, &b.geometry)?;
            if closer_than(&distance, rule.value)? {
                let marker = spacing_marker(a.geometry.bounds()?, b.geometry.bounds()?, rule.value);
                out.push(Violation {
                    rule: rule.name.clone(),
                    kind: rule.kind,
                    layers: vec![first.clone(), second.clone()],
                    marker,
                    cell: a.cell.clone(),
                    message: format!(
                        "min_spacing: shapes on {} and {} are closer than {} DBU",
                        first.name, second.name, rule.value
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Intersection of the first shape's bounding box expanded by `value` with the
/// second shape's bounding box. This is the exact violation region for a
/// rectangle pair and the bounding-box marker for a polygon pair.
fn spacing_marker(a: Rect, b: Rect, value: i64) -> Rect {
    let value = i128::from(value);
    Rect {
        min_x: clamp_i64((i128::from(a.min_x) - value).max(i128::from(b.min_x))),
        min_y: clamp_i64((i128::from(a.min_y) - value).max(i128::from(b.min_y))),
        max_x: clamp_i64((i128::from(a.max_x) + value).min(i128::from(b.max_x))),
        max_y: clamp_i64((i128::from(a.max_y) + value).min(i128::from(b.max_y))),
    }
}

fn clamp_i64(value: i128) -> i64 {
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

fn check_enclosure(
    rule: &Rule,
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let enclosing_spec = &rule.layers[0];
    let enclosed_spec = &rule.layers[1];
    let enclosing: Vec<&FlatShape> = shapes
        .iter()
        .filter(|shape| on(shape, enclosing_spec))
        .collect();
    for shape in shapes.iter().filter(|shape| on(shape, enclosed_spec)) {
        let mut contained = false;
        for outer in &enclosing {
            if encloses_shape(&outer.geometry, &shape.geometry, rule.value)? {
                contained = true;
                break;
            }
        }
        if !contained {
            out.push(Violation {
                rule: rule.name.clone(),
                kind: rule.kind,
                layers: vec![enclosing_spec.clone(), enclosed_spec.clone()],
                marker: shape.geometry.bounds()?,
                cell: shape.cell.clone(),
                message: format!(
                    "enclosure: {} is not inside {} by {} DBU on all sides",
                    enclosed_spec.name, enclosing_spec.name, rule.value
                ),
            });
        }
    }
    Ok(())
}

/// Whether `inner` is contained in `outer` with at least `margin` between
/// their boundaries.
///
/// Bounded: when `outer` is a path, the check is the half-width clearance at
/// every vertex of `inner` (an inner edge that leaves and re-enters the
/// footprint between two covered vertices is not detected). The other path
/// cases are exact over the centerline vertices, exact edge-crossing tests,
/// and the exact footprint boundary distance.
fn encloses_shape(
    outer: &ShapeGeometry,
    inner: &ShapeGeometry,
    margin: i64,
) -> Result<bool, DrcError> {
    match (outer, inner) {
        (ShapeGeometry::Rect(outer), ShapeGeometry::Rect(inner)) => {
            return Ok(encloses(*outer, *inner, margin));
        }
        (ShapeGeometry::Path(path), _) => return path_encloses(path, inner, margin),
        (_, ShapeGeometry::Path(path)) => return encloses_path(outer, path, margin),
        _ => {}
    }
    if !contains_shape(outer, inner)? {
        return Ok(false);
    }
    let distance = boundary_squared_distance(outer, inner)?;
    Ok(!below_square(distance, margin))
}

/// Exact enclosure of a path footprint inside `outer`: every centerline
/// vertex is inside `outer`, no centerline edge properly crosses an outer
/// boundary edge, and the footprint boundary is at least `margin` away from
/// the outer boundary.
fn encloses_path(
    outer: &ShapeGeometry,
    path: &PathGeometry,
    margin: i64,
) -> Result<bool, DrcError> {
    for &point in path.points() {
        if !outer.contains_point(point)? {
            return Ok(false);
        }
    }
    let outer_edges = outer.edges();
    for segment in path.segments() {
        for &(c, d) in &outer_edges {
            if properly_crosses(segment.start(), segment.end(), c, d)? {
                return Ok(false);
            }
        }
    }
    let boundary = match outer {
        ShapeGeometry::Rect(rect) => path.min_distance_to_rect_boundary(&exact_rect(*rect))?,
        ShapeGeometry::Polygon(polygon) => path.min_distance_to_polygon_boundary(polygon)?,
        ShapeGeometry::Path(other) => path.min_distance_to_path(other)?,
    };
    Ok(!boundary.closer_than(margin)?)
}

/// Enclosure of `inner` inside a path footprint.
///
/// Every vertex of `inner` must lie in the footprint with at least `margin`
/// to spare, so it must be inside the half-width disk around the centerline:
/// `centerline_distance <= half_width - margin`. This is a bounded check:
/// the footprint is wider than that disk only at the square caps and joints,
/// which the check treats conservatively, and an inner edge leaving the
/// footprint between two covered vertices is not detected.
fn path_encloses(
    path: &PathGeometry,
    inner: &ShapeGeometry,
    margin: i64,
) -> Result<bool, DrcError> {
    let half_width = i128::from(path.width()) - 2 * i128::from(margin);
    if half_width < 0 {
        return Ok(false);
    }
    for vertex in inner.vertices() {
        if !path.contains_point(vertex)? {
            return Ok(false);
        }
        let squared = path.min_squared_distance_to_point(vertex)?;
        // sqrt(S) <= half_width - margin  <=>  4S <= (width - 2*margin)^2
        let limit = (half_width as u128) * (half_width as u128);
        let left = squared
            .numerator()
            .checked_mul(4)
            .ok_or_else(geometry_overflow)?;
        let right = squared
            .denominator()
            .checked_mul(limit as i128)
            .ok_or_else(geometry_overflow)?;
        if left > right {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether `inner` fits inside `outer` shrunk by `margin` on every side.
fn encloses(outer: Rect, inner: Rect, margin: i64) -> bool {
    let margin = i128::from(margin);
    i128::from(inner.min_x) >= i128::from(outer.min_x) + margin
        && i128::from(inner.max_x) <= i128::from(outer.max_x) - margin
        && i128::from(inner.min_y) >= i128::from(outer.min_y) + margin
        && i128::from(inner.max_y) <= i128::from(outer.max_y) - margin
}

/// Exact (closed-set) containment of `inner` in `outer`.
///
/// Three conditions together decide it: every inner vertex is inside (or on)
/// `outer`; no inner edge properly crosses an outer edge; and no outer vertex
/// lies strictly inside `inner` (which rejects an inner shape that encloses a
/// hole of an even-odd outer shape).
///
/// Limit: tangential contact is treated as contained, so an inner edge that
/// leaves and re-enters `outer` exactly through boundary points (a vertex touch
/// or a collinear span) without a proper crossing is not distinguished.
fn contains_shape(outer: &ShapeGeometry, inner: &ShapeGeometry) -> Result<bool, DrcError> {
    for vertex in inner.vertices() {
        if !outer.contains_point(vertex)? {
            return Ok(false);
        }
    }
    let outer_edges = outer.edges();
    let inner_edges = inner.edges();
    for (a, b) in &inner_edges {
        for (c, d) in &outer_edges {
            if properly_crosses(*a, *b, *c, *d)? {
                return Ok(false);
            }
        }
    }
    for vertex in outer.vertices() {
        if inner.contains_point(vertex)? && !on_boundary(&inner_edges, vertex)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn on_boundary(edges: &[Edge], point: (i64, i64)) -> Result<bool, DrcError> {
    for &(a, b) in edges {
        if orientation(a, b, point)? == 0
            && value_between(a.0, b.0, point.0)
            && value_between(a.1, b.1, point.1)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Exact minimum squared distance between the boundaries of two shapes.
fn boundary_squared_distance(
    first: &ShapeGeometry,
    second: &ShapeGeometry,
) -> Result<SquaredDistance, DrcError> {
    let mut best: Option<SquaredDistance> = None;
    for (a, b) in first.edges() {
        for (c, d) in second.edges() {
            best = Some(merge(best, segment_segment_squared_distance(a, b, c, d)?));
        }
    }
    Ok(best.expect("every shape has at least one edge"))
}

fn sort_violations(violations: &mut [Violation]) {
    violations.sort_by(|a, b| {
        a.rule
            .cmp(&b.rule)
            .then_with(|| marker_key(&a.marker).cmp(&marker_key(&b.marker)))
            .then_with(|| a.cell.cmp(&b.cell))
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.layers.cmp(&b.layers))
            .then_with(|| a.message.cmp(&b.message))
    });
}

fn marker_key(rect: &Rect) -> (i64, i64, i64, i64) {
    (rect.min_x, rect.min_y, rect.max_x, rect.max_y)
}
