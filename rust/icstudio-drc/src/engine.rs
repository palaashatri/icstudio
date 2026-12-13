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
//! - `spacing_table`: one compiled rule per table cell; all cells naming the
//!   same unordered layer pair are looked up together. Only rectangle pairs
//!   in different connected components with a positive facing run are
//!   checked (horizontal wires stacked in y: gap = y-gap, run = x-overlap,
//!   widths = rectangle heights; symmetric vertical). The row is the
//!   largest run threshold not above the actual run, the column the largest
//!   width threshold not above `max(w1, w2)`; below the first threshold on
//!   either axis the first row/column applies (documented lower-bound
//!   choice). A pair violates when its gap is below the selected cell's
//!   spacing. Diagonal/corner pairs (no positive parallel run) and
//!   polygon/path shapes are skipped (documented first-slice bound).
//! - `min_area`: exact area in DBU². Rectangle-only connected components use
//!   their union area (mirroring `min_width`); other shapes are checked
//!   per-shape like `check_shape_width`: rectangles exactly, polygons via
//!   the shoelace `abs_area2` compared as `2*area < 2*min` (staying exact
//!   when the polygon area is a half-unit), and paths via their exact
//!   footprint area only when that area is rational (every axis-aligned
//!   path); a path whose exact footprint area is irrational is skipped.
//!
//! Violation markers are the offending geometry's bounding box: the exact
//! integer footprint bounds for a path. The polygon and path kernels compute
//! with checked 128-bit intermediates; overflow is reported as a [`DrcError`],
//! never wrapped.

use std::collections::BTreeMap;

use icstudio_geometry::{
    Fraction, PathGeometry, Polygon, Rect as ExactRect, SquaredDistance,
    edge_rect_min_squared_distance,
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
    // Spacing-table cells are looked up together per unordered layer pair,
    // so the group is checked once (at its first cell) rather than once
    // per cell; the violation names the cell the lookup selected.
    let mut spacing_table_groups_done: std::collections::BTreeSet<(LayerSpec, LayerSpec)> =
        std::collections::BTreeSet::new();
    for rule in &deck.rules {
        match rule.kind {
            RuleKind::MinWidth => check_min_width(rule, &shapes, &mut violations)?,
            RuleKind::MinSpacing => check_min_spacing(rule, &shapes, &mut violations)?,
            RuleKind::Enclosure => check_enclosure(rule, &shapes, &mut violations)?,
            RuleKind::MinArea => check_min_area(rule, &shapes, &mut violations)?,
            RuleKind::SpacingTable => {
                let group = spacing_table_group_key(rule);
                if !spacing_table_groups_done.insert(group.clone()) {
                    continue;
                }
                let cells: Vec<&Rule> = deck
                    .rules
                    .iter()
                    .filter(|candidate| {
                        candidate.kind == RuleKind::SpacingTable
                            && spacing_table_group_key(candidate) == group
                    })
                    .collect();
                check_spacing_table(&cells, &shapes, &mut violations)?;
            }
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

/// Whether two same-layer shapes form one drawn region: they overlap or
/// share an edge. A single-point (corner) touch stays two polygons, so a
/// spacing rule still reports it as a violation.
fn shapes_merge(a: &ShapeGeometry, b: &ShapeGeometry) -> Result<bool, DrcError> {
    match (a, b) {
        (ShapeGeometry::Rect(first), ShapeGeometry::Rect(second)) => {
            let dx = interval_overlap(first.min_x, first.max_x, second.min_x, second.max_x);
            let dy = interval_overlap(first.min_y, first.max_y, second.min_y, second.max_y);
            Ok(dx >= 0 && dy >= 0 && (dx > 0 || dy > 0))
        }
        _ => {
            let distance = pair_distance(a, b)?;
            distance_is_zero(&distance)
        }
    }
}

/// Signed overlap of two closed intervals: positive when they share a span,
/// zero when they only touch, negative when they are apart.
fn interval_overlap(a_min: i64, a_max: i64, b_min: i64, b_max: i64) -> i128 {
    i128::from(a_max.min(b_max)) - i128::from(a_min.max(b_min))
}

/// Whether a shape pair touches or overlaps (exact distance zero).
fn distance_is_zero(distance: &PairDistance) -> Result<bool, DrcError> {
    match distance {
        PairDistance::AxisGaps { dx, dy } => Ok(*dx == 0 && *dy == 0),
        PairDistance::Rational(squared) => Ok(squared.is_zero()),
        PairDistance::Path(path) => path.is_zero().map_err(|error| DrcError(error.to_string())),
    }
}

/// Connected components of `members` (indices into `shapes`), where two shapes
/// on the same layer join when they touch or overlap.
///
/// Same-layer touching shapes are one drawn polygon, so every geometric check
/// must see the union rather than the pieces (issue #17).
fn connected_components(
    shapes: &[FlatShape],
    members: &[usize],
) -> Result<Vec<Vec<usize>>, DrcError> {
    let position: BTreeMap<usize, usize> = members
        .iter()
        .enumerate()
        .map(|(slot, &index)| (index, slot))
        .collect();
    let mut parent: Vec<usize> = (0..members.len()).collect();
    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }
    for (slot, &i) in members.iter().enumerate() {
        for &j in &members[slot + 1..] {
            if shapes[i].layer != shapes[j].layer || shapes[i].datatype != shapes[j].datatype {
                continue;
            }
            if shapes_merge(&shapes[i].geometry, &shapes[j].geometry)? {
                let (ri, rj) = (
                    find(&mut parent, position[&i]),
                    find(&mut parent, position[&j]),
                );
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (slot, &index) in members.iter().enumerate() {
        let root = find(&mut parent, slot);
        groups.entry(root).or_default().push(index);
    }
    Ok(groups.into_values().collect())
}

/// Merged closed y-intervals of one x-slab.
fn merged_intervals(mut intervals: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    intervals.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (low, high) in intervals {
        match merged.last_mut() {
            Some(last) if low <= last.1 => last.1 = last.1.max(high),
            _ => merged.push((low, high)),
        }
    }
    merged
}

/// Boundary edges of the union of axis-aligned rectangles.
///
/// Sweeps the x-slabs between consecutive rectangle edges: within a slab the
/// covered y-intervals are constant, so horizontal boundary edges are the
/// interval ends and vertical boundary edges are the y-ranges covered on
/// exactly one side of each slab boundary.
fn rectangle_union_edges(rects: &[Rect]) -> Vec<Edge> {
    let mut xs: Vec<i64> = rects
        .iter()
        .flat_map(|rect| [rect.min_x, rect.max_x])
        .collect();
    xs.sort_unstable();
    xs.dedup();
    let slabs: Vec<Vec<(i64, i64)>> = xs
        .windows(2)
        .map(|pair| {
            let (x0, x1) = (pair[0], pair[1]);
            merged_intervals(
                rects
                    .iter()
                    .filter(|rect| rect.min_x <= x0 && rect.max_x >= x1)
                    .map(|rect| (rect.min_y, rect.max_y))
                    .collect(),
            )
        })
        .collect();
    let mut edges = Vec::new();
    for (index, intervals) in slabs.iter().enumerate() {
        let (x0, x1) = (xs[index], xs[index + 1]);
        for &(low, high) in intervals {
            edges.push(((x0, low), (x1, low)));
            edges.push(((x0, high), (x1, high)));
        }
    }
    // Vertical boundary at each slab boundary: XOR of the covered y-ranges on
    // the left and the right side.
    for boundary in 0..=slabs.len() {
        let x = xs[boundary];
        let left = if boundary == 0 {
            &[][..]
        } else {
            &slabs[boundary - 1][..]
        };
        let right = if boundary == slabs.len() {
            &[][..]
        } else {
            &slabs[boundary][..]
        };
        let mut ys: Vec<i64> = left
            .iter()
            .chain(right.iter())
            .flat_map(|&(low, high)| [low, high])
            .collect();
        ys.sort_unstable();
        ys.dedup();
        let covered = |intervals: &[(i64, i64)], y: i64| {
            intervals.iter().any(|&(low, high)| low <= y && y < high)
        };
        let mut run: Option<i64> = None;
        for y in ys {
            let exposed = covered(left, y) != covered(right, y);
            match (exposed, run) {
                (true, None) => run = Some(y),
                (false, Some(start)) => {
                    edges.push(((x, start), (x, y)));
                    run = None;
                }
                _ => {}
            }
        }
    }
    edges
}

/// Bounding rectangle of a non-empty rectangle set.
fn union_bounds(rects: &[Rect]) -> Rect {
    Rect {
        min_x: rects.iter().map(|rect| rect.min_x).min().unwrap(),
        min_y: rects.iter().map(|rect| rect.min_y).min().unwrap(),
        max_x: rects.iter().map(|rect| rect.max_x).max().unwrap(),
        max_y: rects.iter().map(|rect| rect.max_y).max().unwrap(),
    }
}

/// Merges collinear boundary pieces that touch: a union boundary split only
/// because two rectangles meet must not look like a corner at the split.
fn merge_collinear_edges(edges: &[Edge]) -> Vec<Edge> {
    let mut horizontal: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    let mut vertical: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for &(a, b) in edges {
        if a.1 == b.1 {
            horizontal
                .entry(a.1)
                .or_default()
                .push((a.0.min(b.0), a.0.max(b.0)));
        } else if a.0 == b.0 {
            vertical
                .entry(a.0)
                .or_default()
                .push((a.1.min(b.1), a.1.max(b.1)));
        }
    }
    let mut merged = Vec::new();
    for (y, spans) in horizontal {
        for (low, high) in merge_spans(spans) {
            merged.push(((low, y), (high, y)));
        }
    }
    for (x, spans) in vertical {
        for (low, high) in merge_spans(spans) {
            merged.push(((x, low), (x, high)));
        }
    }
    merged
}

fn merge_spans(mut spans: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (low, high) in spans {
        match merged.last_mut() {
            Some(last) if low <= last.1 => last.1 = last.1.max(high),
            _ => merged.push((low, high)),
        }
    }
    merged
}

/// Exact minimum width of a union boundary: the minimum Euclidean distance
/// between boundary elements that do not share a vertex, with the vertex
/// against non-incident edge terms that catch sharp spikes.
///
/// `None` when the boundary has no edge (an empty union): the caller treats
/// it as zero width.
fn union_min_width_squared(edges: &[Edge]) -> Result<Option<SquaredDistance>, DrcError> {
    let edges = merge_collinear_edges(edges);
    let mut best: Option<SquaredDistance> = None;
    for (index, &(a, b)) in edges.iter().enumerate() {
        for &(c, d) in &edges[index + 1..] {
            if shares_vertex(a, b, c, d) {
                continue;
            }
            best = Some(merge(best, segment_segment_squared_distance(a, b, c, d)?));
        }
    }
    let mut vertices: Vec<(i64, i64)> = edges.iter().flat_map(|&(a, b)| [a, b]).collect();
    vertices.sort_unstable();
    vertices.dedup();
    for vertex in vertices {
        for &(a, b) in &edges {
            if vertex == a || vertex == b {
                continue;
            }
            best = Some(merge(best, point_segment_squared_distance(vertex, a, b)?));
        }
    }
    Ok(best)
}

/// Whether `target` is covered by the union of `outer` rectangles.
fn rect_union_covers(outer: &[Rect], target: Rect) -> bool {
    if outer.is_empty() {
        return false;
    }
    // Degenerate targets (a point or a segment) have no area to sweep; check
    // the covered span directly instead of returning a vacuous true.
    if target.min_x == target.max_x && target.min_y == target.max_y {
        return outer.iter().any(|rect| {
            rect.min_x <= target.min_x
                && target.min_x <= rect.max_x
                && rect.min_y <= target.min_y
                && target.min_y <= rect.max_y
        });
    }
    if target.min_x == target.max_x {
        let intervals = outer
            .iter()
            .filter(|rect| rect.min_x <= target.min_x && target.min_x <= rect.max_x)
            .map(|rect| (rect.min_y.max(target.min_y), rect.max_y.min(target.max_y)))
            .filter(|(low, high)| low < high)
            .collect();
        return covers_span(intervals, target.min_y, target.max_y);
    }
    if target.min_y == target.max_y {
        let intervals = outer
            .iter()
            .filter(|rect| rect.min_y <= target.min_y && target.min_y <= rect.max_y)
            .map(|rect| (rect.min_x.max(target.min_x), rect.max_x.min(target.max_x)))
            .filter(|(low, high)| low < high)
            .collect();
        return covers_span(intervals, target.min_x, target.max_x);
    }
    let mut xs = vec![target.min_x, target.max_x];
    for rect in outer {
        if rect.max_x > target.min_x && rect.min_x < target.max_x {
            xs.push(rect.min_x.max(target.min_x));
            xs.push(rect.max_x.min(target.max_x));
        }
    }
    xs.sort_unstable();
    xs.dedup();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x0 >= x1 {
            continue;
        }
        let intervals = outer
            .iter()
            .filter(|rect| rect.min_x <= x0 && rect.max_x >= x1)
            .map(|rect| (rect.min_y.max(target.min_y), rect.max_y.min(target.max_y)))
            .filter(|(low, high)| low < high)
            .collect();
        if !covers_span(intervals, target.min_y, target.max_y) {
            return false;
        }
    }
    true
}

/// Whether the merged `intervals` cover `[low, high]`.
fn covers_span(intervals: Vec<(i64, i64)>, low: i64, high: i64) -> bool {
    let mut covered = low;
    for (start, end) in merged_intervals(intervals) {
        if start > covered {
            return false;
        }
        covered = covered.max(end);
        if covered >= high {
            return true;
        }
    }
    covered >= high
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
    let members: Vec<usize> = shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| on(shape, spec))
        .map(|(index, _)| index)
        .collect();
    for component in connected_components(shapes, &members)? {
        let rects: Option<Vec<Rect>> = component
            .iter()
            .map(|&index| match shapes[index].geometry {
                ShapeGeometry::Rect(rect) => Some(rect),
                _ => None,
            })
            .collect();
        match rects {
            Some(rects) => {
                // A zero-area rectangle has width zero by definition; it is
                // reported, never fed to the union sweep (issue #17 review).
                let (degenerate, proper): (Vec<Rect>, Vec<Rect>) = rects
                    .iter()
                    .partition(|rect| rect.min_x == rect.max_x || rect.min_y == rect.max_y);
                let mut narrow = !degenerate.is_empty() && rule.value > 0;
                if !proper.is_empty() {
                    // The merged region is what the foundry sees: two
                    // abutting 60-DBU pieces are one 120-DBU wire, not two
                    // narrow ones.
                    narrow |= union_min_width_squared(&rectangle_union_edges(&proper))?
                        .map(|width| below_square(width, rule.value))
                        .unwrap_or(rule.value > 0);
                }
                if narrow {
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker: union_bounds(&rects),
                        cell: shapes[component[0]].cell.clone(),
                        message: format!(
                            "min_width: merged region of {} shape(s) is narrower than {} DBU",
                            rects.len(),
                            rule.value
                        ),
                    });
                }
            }
            None => {
                for &index in &component {
                    check_shape_width(rule, &shapes[index], out)?;
                }
            }
        }
    }
    Ok(())
}

/// Width of one shape, for components that contain non-rectangle geometry.
fn check_shape_width(
    rule: &Rule,
    shape: &FlatShape,
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let spec = &rule.layers[0];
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
    Ok(())
}

fn check_min_spacing(
    rule: &Rule,
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let first = &rule.layers[0];
    let second = &rule.layers[1];
    let members: Vec<usize> = shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| on(shape, first) || on(shape, second))
        .map(|(index, _)| index)
        .collect();
    // Touching same-layer shapes are one polygon; spacing only applies
    // between distinct polygons (and as notch spacing inside one).
    let components = connected_components(shapes, &members)?;
    let mut component_of: BTreeMap<usize, usize> = BTreeMap::new();
    for (id, component) in components.iter().enumerate() {
        for &index in component {
            component_of.insert(index, id);
        }
    }
    for (index, a) in shapes.iter().enumerate() {
        for (offset, b) in shapes[index + 1..].iter().enumerate() {
            let other = index + 1 + offset;
            let matches = (on(a, first) && on(b, second)) || (on(a, second) && on(b, first));
            if !matches {
                continue;
            }
            let distance = pair_distance(&a.geometry, &b.geometry)?;
            if !closer_than(&distance, rule.value)? {
                continue;
            }
            let merged = a.layer == b.layer
                && a.datatype == b.datatype
                && component_of.contains_key(&index)
                && component_of.get(&index) == component_of.get(&other);
            if merged && distance_is_zero(&distance)? {
                continue;
            }
            let marker = spacing_marker(a.geometry.bounds()?, b.geometry.bounds()?, rule.value);
            out.push(Violation {
                rule: rule.name.clone(),
                kind: rule.kind,
                layers: vec![first.clone(), second.clone()],
                marker,
                cell: a.cell.clone(),
                message: if merged {
                    format!(
                        "min_spacing: notch inside merged {} geometry is narrower than {} DBU",
                        first.name, rule.value
                    )
                } else {
                    format!(
                        "min_spacing: shapes on {} and {} are closer than {} DBU",
                        first.name, second.name, rule.value
                    )
                },
            });
        }
    }
    Ok(())
}

/// Unordered layer-pair key of a `spacing_table` cell, for grouping the
/// cells of one table even when a deck spells a pair (A, B) and (B, A).
fn spacing_table_group_key(rule: &Rule) -> (LayerSpec, LayerSpec) {
    let (first, second) = (rule.layers[0].clone(), rule.layers[1].clone());
    if first <= second {
        (first, second)
    } else {
        (second, first)
    }
}

/// Stepwise spacing-table lookup over the cells of one layer pair.
///
/// The row is the largest run threshold (`params[0]`) not above the actual
/// parallel run; when the run is below the smallest row threshold, the
/// first (smallest-threshold) row applies — the documented lower-bound
/// choice, matching tables whose first row starts at run 0. The column is
/// the largest width threshold (`params[1]`) not above the wider wire's
/// width; below the smallest column width in that row, the first column
/// applies likewise. Duplicate (row, column) cells resolve to the largest
/// required spacing, then the smallest rule name, deterministically.
fn select_spacing_table_cell<'a>(cells: &[&'a Rule], run: i128, width: i128) -> &'a Rule {
    let mut rows: Vec<i64> = cells.iter().map(|cell| cell.params[0]).collect();
    rows.sort_unstable();
    rows.dedup();
    let row = rows
        .iter()
        .copied()
        .rfind(|threshold| i128::from(*threshold) <= run)
        .unwrap_or(rows[0]);
    let row_cells: Vec<&Rule> = cells
        .iter()
        .copied()
        .filter(|cell| cell.params[0] == row)
        .collect();
    let mut columns: Vec<i64> = row_cells.iter().map(|cell| cell.params[1]).collect();
    columns.sort_unstable();
    columns.dedup();
    let column = columns
        .iter()
        .copied()
        .rfind(|threshold| i128::from(*threshold) <= width)
        .unwrap_or(columns[0]);
    row_cells
        .into_iter()
        .filter(|cell| cell.params[1] == column)
        .max_by(|left, right| {
            left.value
                .cmp(&right.value)
                .then_with(|| right.name.cmp(&left.name))
        })
        .expect("the selected row and column name at least one cell")
}

/// `spacing_table` check over one layer pair's cells (documented in the
/// module docs): rectangle pairs only, in different connected components,
/// with a positive facing run. Pairs within one connected same-layer wire
/// are skipped (the run is measured per rectangle pair, not over the
/// union extent of a multi-rectangle wire — the documented first-slice
/// bound), as are diagonal/corner pairs with no parallel run.
fn check_spacing_table(
    cells: &[&Rule],
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let first = &cells[0].layers[0];
    let second = &cells[0].layers[1];
    let members: Vec<usize> = shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| on(shape, first) || on(shape, second))
        .map(|(index, _)| index)
        .collect();
    let components = connected_components(shapes, &members)?;
    let mut component_of: BTreeMap<usize, usize> = BTreeMap::new();
    for (id, component) in components.iter().enumerate() {
        for &index in component {
            component_of.insert(index, id);
        }
    }
    for (index, a) in shapes.iter().enumerate() {
        for (offset, b) in shapes[index + 1..].iter().enumerate() {
            let other = index + 1 + offset;
            let matches = (on(a, first) && on(b, second)) || (on(a, second) && on(b, first));
            if !matches {
                continue;
            }
            if component_of.contains_key(&index)
                && component_of.get(&index) == component_of.get(&other)
            {
                continue;
            }
            let (ShapeGeometry::Rect(rect_a), ShapeGeometry::Rect(rect_b)) =
                (&a.geometry, &b.geometry)
            else {
                continue;
            };
            // Facing runs only: stacked in y (gap = y-gap, run = x-overlap,
            // widths = heights) or side by side in x (symmetric). The two
            // orientations are mutually exclusive, and a diagonal pair has
            // positive gaps on both axes with no overlap, so it is skipped.
            let y_gap = axis_gap(rect_a.min_y, rect_a.max_y, rect_b.min_y, rect_b.max_y);
            let x_overlap =
                interval_overlap(rect_a.min_x, rect_a.max_x, rect_b.min_x, rect_b.max_x);
            let height_a = i128::from(rect_a.max_y) - i128::from(rect_a.min_y);
            let height_b = i128::from(rect_b.max_y) - i128::from(rect_b.min_y);
            let x_gap = axis_gap(rect_a.min_x, rect_a.max_x, rect_b.min_x, rect_b.max_x);
            let y_overlap =
                interval_overlap(rect_a.min_y, rect_a.max_y, rect_b.min_y, rect_b.max_y);
            let width_a = i128::from(rect_a.max_x) - i128::from(rect_a.min_x);
            let width_b = i128::from(rect_b.max_x) - i128::from(rect_b.min_x);
            // Column width is max(w1, w2): the wider wire governs
            // (conservative; documented module-level decision).
            let facing = if y_gap > 0 && x_overlap > 0 {
                Some((y_gap, x_overlap, height_a.max(height_b)))
            } else if x_gap > 0 && y_overlap > 0 {
                Some((x_gap, y_overlap, width_a.max(width_b)))
            } else {
                None
            };
            let Some((gap, run, width)) = facing else {
                continue;
            };
            let cell = select_spacing_table_cell(cells, run, width);
            if gap >= i128::from(cell.value) {
                continue;
            }
            let marker = spacing_marker(*rect_a, *rect_b, cell.value);
            out.push(Violation {
                rule: cell.name.clone(),
                kind: cell.kind,
                layers: cell.layers.clone(),
                marker,
                cell: a.cell.clone(),
                message: format!(
                    "spacing_table: gap {gap} DBU is below required {} DBU (cell {}: \
                     run {run} DBU at row threshold {} DBU, width {width} DBU at column \
                     threshold {} DBU) on layers {} and {}",
                    cell.value, cell.name, cell.params[0], cell.params[1], first.name, second.name
                ),
            });
        }
    }
    Ok(())
}

/// Twice the union area of axis-aligned rectangles, by an x-slab sweep
/// (the same slab construction as [`rectangle_union_edges`]).
fn rect_union_area2(rects: &[Rect]) -> Result<i128, DrcError> {
    let mut xs: Vec<i64> = rects
        .iter()
        .flat_map(|rect| [rect.min_x, rect.max_x])
        .collect();
    xs.sort_unstable();
    xs.dedup();
    let mut area2: i128 = 0;
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        if x1 <= x0 {
            continue;
        }
        let intervals = rects
            .iter()
            .filter(|rect| rect.min_x <= x0 && rect.max_x >= x1)
            .map(|rect| (rect.min_y, rect.max_y))
            .collect();
        let mut slab_height: i128 = 0;
        for (low, high) in merged_intervals(intervals) {
            slab_height = slab_height
                .checked_add(i128::from(high) - i128::from(low))
                .ok_or_else(geometry_overflow)?;
        }
        let slab_area2 = (i128::from(x1) - i128::from(x0))
            .checked_mul(slab_height)
            .and_then(|area| area.checked_mul(2))
            .ok_or_else(geometry_overflow)?;
        area2 = area2
            .checked_add(slab_area2)
            .ok_or_else(geometry_overflow)?;
    }
    Ok(area2)
}

/// Exact area display from a doubled area: an integer when even, else
/// the `{area2}/2` fraction (a polygon area may be a half DBU²).
fn format_area2(area2: i128) -> String {
    if area2 % 2 == 0 {
        (area2 / 2).to_string()
    } else {
        format!("{area2}/2")
    }
}

/// Exact area display for a rational path footprint area.
fn format_fraction(value: Fraction) -> String {
    if value.denominator() == 1 {
        value.numerator().to_string()
    } else {
        format!("{}/{}", value.numerator(), value.denominator())
    }
}

/// `min_area` check: rectangle-only connected components by union area
/// (mirroring `check_min_width`), other components per shape exactly.
fn check_min_area(
    rule: &Rule,
    shapes: &[FlatShape],
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let spec = &rule.layers[0];
    let limit2 = 2 * i128::from(rule.value);
    let members: Vec<usize> = shapes
        .iter()
        .enumerate()
        .filter(|(_, shape)| on(shape, spec))
        .map(|(index, _)| index)
        .collect();
    for component in connected_components(shapes, &members)? {
        let rects: Option<Vec<Rect>> = component
            .iter()
            .map(|&index| match shapes[index].geometry {
                ShapeGeometry::Rect(rect) => Some(rect),
                _ => None,
            })
            .collect();
        match rects {
            Some(rects) => {
                let area2 = rect_union_area2(&rects)?;
                if area2 < limit2 {
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker: union_bounds(&rects),
                        cell: shapes[component[0]].cell.clone(),
                        message: format!(
                            "min_area: merged region of {} shape(s) has area {} DBU^2, \
                             below {} DBU^2",
                            rects.len(),
                            format_area2(area2),
                            rule.value
                        ),
                    });
                }
            }
            None => {
                for &index in &component {
                    check_shape_area(rule, &shapes[index], out)?;
                }
            }
        }
    }
    Ok(())
}

/// Area of one shape, for components containing non-rectangle geometry:
/// rectangles and polygons exactly (`2*area` against `2*min`, so a .5
/// DBU² polygon area compares exactly), paths by their exact footprint
/// area when rational and skipped when irrational (module docs).
fn check_shape_area(
    rule: &Rule,
    shape: &FlatShape,
    out: &mut Vec<Violation>,
) -> Result<(), DrcError> {
    let spec = &rule.layers[0];
    let limit2 = 2 * i128::from(rule.value);
    let marker = shape.geometry.bounds()?;
    let below = |area: String, what: String| Violation {
        rule: rule.name.clone(),
        kind: rule.kind,
        layers: vec![spec.clone()],
        marker,
        cell: shape.cell.clone(),
        message: format!(
            "min_area: {what} has area {area} DBU^2, below {} DBU^2",
            rule.value
        ),
    };
    match &shape.geometry {
        ShapeGeometry::Rect(rect) => {
            let width = i128::from(rect.max_x) - i128::from(rect.min_x);
            let height = i128::from(rect.max_y) - i128::from(rect.min_y);
            let area2 = width
                .checked_mul(height)
                .and_then(|area| area.checked_mul(2))
                .ok_or_else(geometry_overflow)?;
            if area2 < limit2 {
                out.push(below(
                    format_area2(area2),
                    format!("rectangle {width} x {height} DBU"),
                ));
            }
        }
        ShapeGeometry::Polygon(polygon) => {
            let area2 = polygon.abs_area2()?;
            if area2 < limit2 {
                out.push(below(
                    format_area2(area2),
                    format!("polygon with {} vertices", polygon.vertex_count()),
                ));
            }
        }
        ShapeGeometry::Path(path) => {
            let Some(area) = path.area()?.as_fraction() else {
                // Irrational exact footprint area (a diagonal segment):
                // no exact integer comparison is made; skipped (documented).
                return Ok(());
            };
            if area < Fraction::from_i128(i128::from(rule.value)) {
                out.push(below(
                    format_fraction(area),
                    format!(
                        "path of width {} DBU over {} segment(s)",
                        path.width(),
                        path.segments().len()
                    ),
                ));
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
    // When every enclosing shape is a rectangle, the enclosing region is
    // their union: a via covered by two abutting metal pieces is enclosed.
    let enclosing_rects: Option<Vec<Rect>> = enclosing
        .iter()
        .map(|shape| match shape.geometry {
            ShapeGeometry::Rect(rect) => Some(rect),
            _ => None,
        })
        .collect();
    for shape in shapes.iter().filter(|shape| on(shape, enclosed_spec)) {
        let mut contained = false;
        if let (Some(rects), ShapeGeometry::Rect(inner)) = (&enclosing_rects, &shape.geometry) {
            let expanded = expand(*inner, rule.value)?;
            contained = rect_union_covers(rects, expanded);
        }
        if !contained {
            for outer in &enclosing {
                if encloses_shape(&outer.geometry, &shape.geometry, rule.value)? {
                    contained = true;
                    break;
                }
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

/// `rect` grown by `margin` on every side.
fn expand(rect: Rect, margin: i64) -> Result<Rect, DrcError> {
    let overflow = || DrcError("enclosure margin overflows 64-bit coordinates".to_string());
    Ok(Rect {
        min_x: rect.min_x.checked_sub(margin).ok_or_else(overflow)?,
        min_y: rect.min_y.checked_sub(margin).ok_or_else(overflow)?,
        max_x: rect.max_x.checked_add(margin).ok_or_else(overflow)?,
        max_y: rect.max_y.checked_add(margin).ok_or_else(overflow)?,
    })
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
