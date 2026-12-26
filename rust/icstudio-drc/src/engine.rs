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
//! - `min_width`: for any connected component of orthogonal shapes (any mix of
//!   rectangles, orthogonal paths, and orthogonal polygons), every shape is
//!   decomposed into exact rectangles and checked on the merged union boundary
//!   via [`rectangle_union_edges`] + [`union_min_width_squared`] (so abutting
//!   60-wide paths or a rectangle abutting a polygon forming a 120-wide wire
//!   pass under W=100). Components containing non-orthogonal polygons or paths
//!   fall back to per-shape exact geometry checks: a polygon's width is the
//!   minimum exact Euclidean distance between boundary elements that do not
//!   share a vertex (plus vertex-to-non-incident-edge for sharp spikes), and a
//!   path is narrower only where non-adjacent segments pinch (`centerline - width`).
//! - `min_spacing`: the exact closed-set Euclidean distance between any pair of
//!   shapes on the rule's layers (rectangle-rectangle, rectangle-polygon and
//!   polygon-polygon via the polygon kernel, and any pair involving a path via
//!   its exact footprint distance: the centerline distance minus the half
//!   widths, clamped at zero, with square caps measured exactly). A pair
//!   violates when the distance is strictly below the rule value, so touching
//!   shapes violate a positive spacing rule.
//! - `enclosure`: the enclosed shape must be contained in the enclosing shape
//!   with at least the rule margin between their boundaries. Rectangle pairs
//!   keep the exact per-side margin test; orthogonal enclosing shapes (any mix
//!   of rectangles, orthogonal paths, and orthogonal polygons) decompose into
//!   exact rectangles for union coverage of enclosed rectangles, and other
//!   pairs use exact point containment, exact edge-crossing tests, and the
//!   exact boundary distance. A path as the enclosed shape is checked through
//!   every centerline vertex and the exact footprint boundary distance; a path
//!   as the enclosing shape is checked at the enclosed shape's vertices against
//!   the half-width clearance (a bounded check, documented at [`encloses_shape`]).
//! - `spacing_table`: one compiled rule per table cell; all cells naming the
//!   same unordered layer pair are looked up together. Checked over pairs of
//!   distinct connected components whose shapes are all orthogonal (rectangles,
//!   orthogonal paths, and orthogonal polygons, decomposed into exact
//!   rectangles) when they have a positive parallel facing run in X or Y.
//!   The row is the largest run threshold not above the merged facing run, the
//!   column the largest width threshold not above the merged facing wire width
//!   (`max(w1, w2)`); below the first threshold on either axis the first
//!   row/column applies (documented lower-bound choice). A pair violates when
//!   its exact Euclidean distance is strictly below the selected cell's
//!   spacing. Diagonal/corner pairs with no positive parallel run and
//!   non-orthogonal shapes are skipped.
//! - `min_area`: exact area in DBU². Connected components whose shapes are all
//!   orthogonal (rectangles, orthogonal paths, and orthogonal polygons) are
//!   decomposed into rectangles and measured by their exact union area;
//!   components with non-orthogonal shapes are checked per-shape: polygons via
//!   the shoelace `abs_area2` compared as `2*area < 2*min` (staying exact
//!   when the polygon area is a half-unit), and paths via their exact
//!   footprint area only when that area is rational; a path whose exact
//!   footprint area is irrational is skipped.
//!
//! Violation markers are the offending geometry's bounding box: the exact
//! integer footprint bounds for a path. The polygon and path kernels compute
//! with checked 128-bit intermediates; overflow is reported as a [`DrcError`],
//! never wrapped.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_geometry::{
    Fraction, PathGeometry, Polygon, Rect as ExactRect, SquaredDistance,
    edge_rect_min_squared_distance,
};
use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::deck::{DERIVED_LAYER, DeriveOp, LayerSpec, Rule, RuleDeck, RuleKind};
use crate::derived;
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
    let mut shapes = flatten(layout)?;
    let drawn_shapes = shapes.len();
    derive_layers(layout, deck, &mut shapes)?;
    let mut violations = Vec::new();
    // Spacing-table cells are looked up together per unordered layer pair,
    // so the group is checked once (at its first cell) rather than once
    // per cell; the violation names the cell the lookup selected.
    let mut spacing_table_groups_done: std::collections::BTreeSet<(LayerSpec, LayerSpec)> =
        std::collections::BTreeSet::new();
    for rule in &deck.rules {
        stop_if_cancelled()?;
        match rule.kind {
            RuleKind::MinWidth => check_min_width(rule, &shapes, &mut violations)?,
            RuleKind::MinSpacing => check_min_spacing(rule, &shapes, &mut violations)?,
            RuleKind::Enclosure => check_enclosure(rule, &shapes, &mut violations)?,
            RuleKind::MinArea => check_min_area(rule, &shapes, &mut violations)?,
            RuleKind::Empty => check_empty(rule, &shapes, &mut violations)?,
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
        checked_shapes: drawn_shapes,
    })
}

/// Appends the geometry of every derived layer, in deck order.
fn derive_layers(
    layout: &Layout,
    deck: &RuleDeck,
    shapes: &mut Vec<FlatShape>,
) -> Result<(), DrcError> {
    if !deck.derived.is_empty() && shapes.iter().any(|shape| shape.layer == DERIVED_LAYER) {
        return Err(DrcError(format!(
            "layout uses layer {DERIVED_LAYER}, which is reserved for derived layers"
        )));
    }
    let mut produced = 0;
    for derivation in &deck.derived {
        stop_if_cancelled()?;
        let mut inputs = Vec::new();
        for spec in &derivation.inputs {
            let mut rects = Vec::new();
            for shape in shapes.iter().filter(|shape| on(shape, spec)) {
                // Set operations would silently drop it, hiding the shape
                // from every rule on the derived layer.
                let bounds = shape.geometry.bounds()?;
                if bounds.min_x == bounds.max_x || bounds.min_y == bounds.max_y {
                    return Err(DrcError(format!(
                        "derived layer '{}' needs geometry with area; cell '{}' has a \
                         zero-area shape on layer '{}'",
                        derivation.layer.name, shape.cell, spec.name
                    )));
                }
                let pieces = decompose_shape_scaled(&shape.geometry, 1)?.ok_or_else(|| {
                    DrcError(format!(
                        "derived layer '{}' needs orthogonal geometry with even path widths; \
                         cell '{}' has other geometry on layer '{}'",
                        derivation.layer.name, shape.cell, spec.name
                    ))
                })?;
                rects.extend(pieces);
            }
            inputs.push(rects);
        }
        let a = inputs.first().ok_or_else(|| {
            DrcError(format!(
                "derived layer '{}' has no input layer",
                derivation.layer.name
            ))
        })?;
        let b = inputs.get(1).map(Vec::as_slice).unwrap_or(&[]);
        let result = match derivation.op {
            DeriveOp::And => derived::combine(a, b, |a, b| a && b),
            DeriveOp::Or => derived::combine(a, b, |a, b| a || b),
            DeriveOp::Not => derived::combine(a, b, |a, b| a && !b),
            DeriveOp::Xor => derived::combine(a, b, |a, b| a != b),
            DeriveOp::Size(by) => derived::size(a, by)?,
        };
        produced = within_budget(produced, result.len())?;
        shapes.extend(result.into_iter().map(|rect| FlatShape {
            layer: derivation.layer.layer,
            datatype: derivation.layer.datatype,
            geometry: ShapeGeometry::Rect(rect),
            cell: layout.top.clone(),
        }));
    }
    Ok(())
}

/// Rectangles all derived layers of one run may hold together.
const MAX_DERIVED_RECTS: usize = 1_000_000;

fn within_budget(produced: usize, added: usize) -> Result<usize, DrcError> {
    let total = produced.saturating_add(added);
    if total > MAX_DERIVED_RECTS {
        return Err(DrcError(format!(
            "derived layers need more than {MAX_DERIVED_RECTS} rectangles"
        )));
    }
    Ok(total)
}

/// Reports every connected region on a layer that must stay empty.
fn check_empty(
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
        out.push(Violation {
            rule: rule.name.clone(),
            kind: rule.kind,
            layers: vec![spec.clone()],
            marker: component_bounds(shapes, &component)?,
            cell: shapes[component[0]].cell.clone(),
            message: format!("empty: geometry on layer {} is not allowed", spec.name),
        });
    }
    Ok(())
}

fn has_area(geometry: &ShapeGeometry) -> Result<bool, DrcError> {
    let bounds = geometry.bounds()?;
    Ok(bounds.min_x != bounds.max_x && bounds.min_y != bounds.max_y)
}

fn stop_if_cancelled() -> Result<(), DrcError> {
    if icstudio_geometry::cancel::requested() {
        return Err(DrcError(icstudio_geometry::cancel::CANCELLED.to_string()));
    }
    Ok(())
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
        stop_if_cancelled()?;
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
    below_square_i128(distance, i128::from(value))
}

/// Exact comparison `distance < value^2` for an `i128` threshold.
fn below_square_i128(distance: SquaredDistance, value: i128) -> bool {
    if value <= 0 {
        return false;
    }
    let Some(limit) = value.checked_mul(value) else {
        return true;
    };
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
        stop_if_cancelled()?;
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

/// The union's x slabs: the sorted rectangle x edges, and for each slab
/// between two of them the merged y intervals the union covers there.
fn union_slabs(rects: &[Rect]) -> (Vec<i64>, Vec<Vec<(i64, i64)>>) {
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
    (xs, slabs)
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

/// Bounding rectangle across a non-empty list of flattened shape indices.
fn component_bounds(shapes: &[FlatShape], component: &[usize]) -> Result<Rect, DrcError> {
    let mut bounds = shapes[component[0]].geometry.bounds()?;
    for &index in &component[1..] {
        let next = shapes[index].geometry.bounds()?;
        bounds = Rect {
            min_x: bounds.min_x.min(next.min_x),
            min_y: bounds.min_y.min(next.min_y),
            max_x: bounds.max_x.max(next.max_x),
            max_y: bounds.max_y.max(next.max_y),
        };
    }
    Ok(bounds)
}

/// Decomposes an axis-aligned path into exact segment rectangles (including the
/// `width / 2` end extensions that cover end caps and orthogonal bend corner
/// squares). Returns `None` when any segment is non-orthogonal or `width` is odd.
fn decompose_orthogonal_path(
    points: &[(i64, i64)],
    width: i64,
) -> Result<Option<Vec<Rect>>, DrcError> {
    decompose_orthogonal_path_scaled(points, width, 1)
}

fn decompose_orthogonal_path_scaled(
    points: &[(i64, i64)],
    width: i64,
    scale: i64,
) -> Result<Option<Vec<Rect>>, DrcError> {
    if points.len() < 2 || width < 0 {
        return Ok(None);
    }
    for pair in points.windows(2) {
        if pair[0].0 != pair[1].0 && pair[0].1 != pair[1].1 {
            return Ok(None);
        }
    }
    let half = match scale {
        1 => {
            if width % 2 != 0 {
                return Ok(None);
            }
            width / 2
        }
        2 => width,
        _ => return Ok(None),
    };
    let scale_coord = |value: i64| -> Option<i64> { value.checked_mul(scale) };
    let mut rects = Vec::new();
    for pair in points.windows(2) {
        if pair[0] == pair[1] {
            continue;
        }
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
            scale_coord(pair[0].0),
            scale_coord(pair[0].1),
            scale_coord(pair[1].0),
            scale_coord(pair[1].1),
        ) else {
            return Ok(None);
        };
        let (Some(min_x), Some(min_y), Some(max_x), Some(max_y)) = (
            x0.min(x1).checked_sub(half),
            y0.min(y1).checked_sub(half),
            x0.max(x1).checked_add(half),
            y0.max(y1).checked_add(half),
        ) else {
            return Err(geometry_overflow());
        };
        rects.push(Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        });
    }
    if rects.is_empty() {
        let (Some(x), Some(y)) = (scale_coord(points[0].0), scale_coord(points[0].1)) else {
            return Ok(None);
        };
        let (Some(min_x), Some(min_y), Some(max_x), Some(max_y)) = (
            x.checked_sub(half),
            y.checked_sub(half),
            x.checked_add(half),
            y.checked_add(half),
        ) else {
            return Err(geometry_overflow());
        };
        rects.push(Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        });
    }
    Ok(Some(rects))
}

/// Decomposes an axis-aligned polygon into non-overlapping axis-aligned
/// rectangles via an exact horizontal scanline partition (even-odd fill rule).
/// Returns `None` only when an edge is non-orthogonal.
fn decompose_orthogonal_polygon(points: &[(i64, i64)]) -> Result<Option<Vec<Rect>>, DrcError> {
    decompose_orthogonal_polygon_scaled(points, 1)
}

fn decompose_orthogonal_polygon_scaled(
    points: &[(i64, i64)],
    scale: i64,
) -> Result<Option<Vec<Rect>>, DrcError> {
    if points.len() < 3 {
        return Ok(Some(Vec::new()));
    }
    let count = points.len();
    for index in 0..count {
        let a = points[index];
        let b = points[(index + 1) % count];
        if a != b && a.0 != b.0 && a.1 != b.1 {
            return Ok(None);
        }
    }
    let mut ys: Vec<i64> = points.iter().map(|point| point.1).collect();
    ys.sort_unstable();
    ys.dedup();
    if ys.len() < 2 {
        return Ok(Some(Vec::new()));
    }
    let mut rects = Vec::new();
    for band in ys.windows(2) {
        let (y0, y1) = (band[0], band[1]);
        let mut xs = Vec::new();
        for index in 0..count {
            let a = points[index];
            let b = points[(index + 1) % count];
            if a.0 == b.0 && a.1 != b.1 && a.1.min(b.1) <= y0 && y1 <= a.1.max(b.1) {
                xs.push(a.0);
            }
        }
        xs.sort_unstable();
        let mut spans: Vec<(i64, i64)> = Vec::new();
        for &[x0, x1] in xs.as_chunks::<2>().0 {
            if x0 >= x1 {
                continue;
            }
            if let Some(last) = spans.last_mut()
                && last.1 == x0
            {
                last.1 = x1;
            } else {
                spans.push((x0, x1));
            }
        }
        let (Some(sy0), Some(sy1)) = (y0.checked_mul(scale), y1.checked_mul(scale)) else {
            return Ok(None);
        };
        for (x0, x1) in spans {
            let (Some(sx0), Some(sx1)) = (x0.checked_mul(scale), x1.checked_mul(scale)) else {
                return Ok(None);
            };
            rects.push(Rect {
                min_x: sx0,
                min_y: sy0,
                max_x: sx1,
                max_y: sy1,
            });
        }
    }
    Ok(Some(rects))
}

fn is_orthogonal_geometry(geometry: &ShapeGeometry) -> bool {
    match geometry {
        ShapeGeometry::Rect(_) => true,
        ShapeGeometry::Polygon(polygon) => polygon
            .edges()
            .all(|(a, b)| a == b || a.0 == b.0 || a.1 == b.1),
        ShapeGeometry::Path(path) => path
            .points()
            .windows(2)
            .all(|pair| pair[0].0 == pair[1].0 || pair[0].1 == pair[1].1),
    }
}

fn scale_rect(rect: Rect, scale: i64) -> Option<Rect> {
    if scale == 1 {
        return Some(rect);
    }
    Some(Rect {
        min_x: rect.min_x.checked_mul(scale)?,
        min_y: rect.min_y.checked_mul(scale)?,
        max_x: rect.max_x.checked_mul(scale)?,
        max_y: rect.max_y.checked_mul(scale)?,
    })
}

fn decompose_shape_scaled(
    geometry: &ShapeGeometry,
    scale: i64,
) -> Result<Option<Vec<Rect>>, DrcError> {
    match geometry {
        ShapeGeometry::Rect(rect) => Ok(scale_rect(*rect, scale).map(|scaled| vec![scaled])),
        ShapeGeometry::Polygon(polygon) => {
            if scale == 1 {
                decompose_orthogonal_polygon(polygon.points())
            } else {
                decompose_orthogonal_polygon_scaled(polygon.points(), scale)
            }
        }
        ShapeGeometry::Path(path) => {
            if scale == 1 {
                decompose_orthogonal_path(path.points(), path.width())
            } else {
                decompose_orthogonal_path_scaled(path.points(), path.width(), scale)
            }
        }
    }
}

/// Decomposes every shape in `component` into axis-aligned rectangles when all
/// shapes are orthogonal. Uses `scale = 1` when every path has an even width,
/// or `scale = 2` when an orthogonal path has an odd width so half-width
/// offsets remain exact integers.
fn decompose_orthogonal_component(
    shapes: &[FlatShape],
    component: &[usize],
) -> Result<Option<(Vec<Rect>, i64)>, DrcError> {
    if !component
        .iter()
        .all(|&index| is_orthogonal_geometry(&shapes[index].geometry))
    {
        return Ok(None);
    }
    let scale = if component.iter().any(|&index| {
        matches!(
            &shapes[index].geometry,
            ShapeGeometry::Path(path) if path.width() % 2 != 0
        )
    }) {
        2
    } else {
        1
    };
    let mut rects = Vec::new();
    for &index in component {
        let Some(mut pieces) = decompose_shape_scaled(&shapes[index].geometry, scale)? else {
            return Ok(None);
        };
        rects.append(&mut pieces);
    }
    Ok(Some((rects, scale)))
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

/// A quadrant around a vertex: whether the union covers it, and its
/// direction in x and y.
type Quadrant = (bool, i8, i8);

/// Every candidate vertex of the union in x order, with the coverage of the
/// four quadrants around it.
fn union_vertices(xs: &[i64], slabs: &[Vec<(i64, i64)>]) -> Vec<(i64, i64, [Quadrant; 4])> {
    let mut vertices = Vec::new();
    for (boundary, &x) in xs.iter().enumerate() {
        let left = boundary.checked_sub(1).map_or(&[][..], |i| &slabs[i][..]);
        let right = slabs.get(boundary).map_or(&[][..], |i| &i[..]);
        let mut ys: Vec<i64> = left
            .iter()
            .chain(right)
            .flat_map(|&(low, high)| [low, high])
            .collect();
        ys.sort_unstable();
        ys.dedup();
        for y in ys {
            let below = |spans: &[(i64, i64)]| spans.iter().any(|&(l, h)| l < y && y <= h);
            let above = |spans: &[(i64, i64)]| spans.iter().any(|&(l, h)| l <= y && y < h);
            vertices.push((
                x,
                y,
                [
                    (below(left), -1, -1),
                    (above(left), -1, 1),
                    (below(right), 1, -1),
                    (above(right), 1, 1),
                ],
            ));
        }
    }
    vertices
}

/// Whether two corners a step of `delta` apart along one axis lean away from
/// each other on it. Level corners must lean opposite ways; leaning the same
/// way, their pieces overlap and the slab sweeps measure the gap.
fn away(a: i8, b: i8, delta: i128) -> bool {
    if delta == 0 {
        a != b
    } else {
        i128::from(a) == -delta.signum() && i128::from(b) == delta.signum()
    }
}

/// The bounding box of every place where a union of axis-aligned rectangles
/// leaves empty space narrower than `spacing` within its own outline: notches
/// and holes. Only the empty space is measured, so pieces that other pieces
/// bridge are not a notch.
fn union_notch(rects: &[Rect], spacing: i128) -> Option<Rect> {
    let flip = |rect: &Rect| Rect {
        min_x: rect.min_y,
        min_y: rect.min_x,
        max_x: rect.max_y,
        max_y: rect.max_x,
    };
    let gaps = |xs: &[i64], slabs: &[Vec<(i64, i64)>]| {
        let mut found = Vec::new();
        for (spans, x) in slabs.iter().zip(xs.windows(2)) {
            for pair in spans.windows(2) {
                let (low, high) = (pair[0].1, pair[1].0);
                if i128::from(high) - i128::from(low) < spacing {
                    found.push(Rect {
                        min_x: x[0],
                        min_y: low,
                        max_x: x[1],
                        max_y: high,
                    });
                }
            }
        }
        found
    };
    let (xs, slabs) = union_slabs(rects);
    let (tx, tslabs) = union_slabs(&rects.iter().map(flip).collect::<Vec<_>>());
    let mut found = gaps(&xs, &slabs);
    found.extend(gaps(&tx, &tslabs).iter().map(flip));
    // Diagonal notches: outer (convex) corners that point at each other.
    let corners: Vec<(i64, i64, i8, i8)> = union_vertices(&xs, &slabs)
        .into_iter()
        .filter(|(_, _, q)| q.iter().filter(|q| q.0).count() == 1)
        .filter_map(|(x, y, q)| q.iter().find(|q| q.0).map(|q| (x, y, q.1, q.2)))
        .collect();
    for (index, &(ax, ay, asx, asy)) in corners.iter().enumerate() {
        for &(bx, by, bsx, bsy) in corners[index + 1..]
            .iter()
            .take_while(|v| i128::from(v.0) - i128::from(ax) < spacing)
        {
            let (dx, dy) = (
                i128::from(bx) - i128::from(ax),
                i128::from(by) - i128::from(ay),
            );
            // Each corner's metal lies away from the other.
            let facing = away(asx, bsx, dx) && away(asy, bsy, dy);
            if facing && dy.abs() < spacing && closer(dx, dy, spacing) {
                found.push(Rect {
                    min_x: ax,
                    min_y: ay.min(by),
                    max_x: bx,
                    max_y: ay.max(by),
                });
            }
        }
    }
    (!found.is_empty()).then(|| union_bounds(&found))
}

/// Whether the offset `(dx, dy)` is shorter than `limit`, exactly. A doubled
/// rule value squared fits `u128` but not `i128`.
fn closer(dx: i128, dy: i128, limit: i128) -> bool {
    let limit = u128::try_from(limit).unwrap_or(0);
    let (dx, dy) = (dx.unsigned_abs(), dy.unsigned_abs());
    dx < limit && dy < limit && dx * dx < limit * limit - dy * dy
}

/// Whether a union of axis-aligned rectangles is anywhere narrower than
/// `width`, measured only across its interior.
///
/// Three things make a union narrow: a horizontal or vertical run through the
/// interior that is shorter than `width`; two inner (reflex) corners facing
/// each other diagonally at a smaller Euclidean distance; and two quadrants
/// meeting at a single point, which has no width at all. Distances across
/// empty space are spacing, not width, and are not measured here.
fn union_is_narrower(rects: &[Rect], width: i128) -> bool {
    if width <= 0 {
        return false;
    }
    let transposed: Vec<Rect> = rects
        .iter()
        .map(|rect| Rect {
            min_x: rect.min_y,
            min_y: rect.min_x,
            max_x: rect.max_y,
            max_y: rect.max_x,
        })
        .collect();
    let (xs, slabs) = union_slabs(rects);
    let short_run = |slabs: &[Vec<(i64, i64)>]| {
        slabs
            .iter()
            .flatten()
            .any(|&(low, high)| i128::from(high) - i128::from(low) < width)
    };
    // Vertical runs from the x slabs, horizontal runs from the y slabs.
    if short_run(&slabs) || short_run(&union_slabs(&transposed).1) {
        return true;
    }
    // Vertices in x order, each with the directions of its exterior quadrant.
    let mut reflex: Vec<(i64, i64, i8, i8)> = Vec::new();
    for (x, y, quadrants) in union_vertices(&xs, &slabs) {
        let covered = quadrants.iter().filter(|q| q.0).count();
        if covered == 2 && quadrants[0].0 == quadrants[3].0 {
            return true;
        }
        if covered == 3
            && let Some(&(_, sx, sy)) = quadrants.iter().find(|q| !q.0)
        {
            reflex.push((x, y, sx, sy));
        }
    }
    reflex
        .iter()
        .enumerate()
        .any(|(index, &(ax, ay, asx, asy))| {
            reflex[index + 1..]
                .iter()
                .take_while(|v| i128::from(v.0) - i128::from(ax) < width)
                .any(|&(bx, by, bsx, bsy)| {
                    let (dx, dy) = (
                        i128::from(bx) - i128::from(ax),
                        i128::from(by) - i128::from(ay),
                    );
                    // Each corner's exterior points away from the other.
                    let apart = away(asx, bsx, dx) && away(asy, bsy, dy);
                    apart && dy.abs() < width && closer(dx, dy, width)
                })
        })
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
        match decompose_orthogonal_component(shapes, &component)? {
            Some((rects, scale)) => {
                // A zero-area rectangle has width zero by definition; it is
                // reported, never fed to the union sweep (issue #17 review).
                let (degenerate, proper): (Vec<Rect>, Vec<Rect>) = rects
                    .iter()
                    .partition(|rect| rect.min_x == rect.max_x || rect.min_y == rect.max_y);
                let mut narrow = (!degenerate.is_empty() || proper.is_empty()) && rule.value > 0;
                if !proper.is_empty() {
                    // The merged region is what the foundry sees: abutting
                    // 60-DBU paths or mixed rect/polygon pieces form one
                    // 120-DBU wire, not two narrow ones.
                    let threshold = i128::from(rule.value) * i128::from(scale);
                    narrow |= union_is_narrower(&proper, threshold);
                }
                if narrow {
                    let marker = if scale == 1 && !rects.is_empty() {
                        union_bounds(&rects)
                    } else {
                        component_bounds(shapes, &component)?
                    };
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker,
                        cell: shapes[component[0]].cell.clone(),
                        message: format!(
                            "min_width: merged region of {} shape(s) is narrower than {} DBU",
                            component.len(),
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
    // Within one orthogonal region, notches are measured on the merged
    // outline, not between the pieces it was drawn from.
    let mut outlined: BTreeSet<usize> = BTreeSet::new();
    if first == second {
        for (id, component) in components.iter().enumerate() {
            let Some((rects, scale)) = decompose_orthogonal_component(shapes, component)? else {
                continue;
            };
            outlined.insert(id);
            let proper: Vec<Rect> = rects
                .into_iter()
                .filter(|rect| rect.min_x != rect.max_x && rect.min_y != rect.max_y)
                .collect();
            if proper.is_empty() {
                continue;
            }
            let spacing = i128::from(rule.value) * i128::from(scale);
            if let Some(notch) = union_notch(&proper, spacing) {
                out.push(Violation {
                    rule: rule.name.clone(),
                    kind: rule.kind,
                    layers: vec![first.clone(), second.clone()],
                    marker: Rect {
                        min_x: notch.min_x / scale,
                        min_y: notch.min_y / scale,
                        max_x: notch.max_x / scale,
                        max_y: notch.max_y / scale,
                    },
                    cell: shapes[component[0]].cell.clone(),
                    message: format!(
                        "min_spacing: notch inside merged {} geometry is narrower than {} DBU",
                        first.name, rule.value
                    ),
                });
            }
        }
    }
    for (index, a) in shapes.iter().enumerate() {
        stop_if_cancelled()?;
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
            if merged
                && (distance_is_zero(&distance)?
                    || component_of
                        .get(&index)
                        .is_some_and(|id| outlined.contains(id))
                        // The outline leaves out geometry with no area.
                        && has_area(&a.geometry)?
                        && has_area(&b.geometry)?)
            {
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
fn select_spacing_table_cell<'a>(
    cells: &[&'a Rule],
    scaled_run: i128,
    scaled_width: i128,
    scale: i64,
) -> &'a Rule {
    let scale = i128::from(scale);
    let mut rows: Vec<i64> = cells.iter().map(|cell| cell.params[0]).collect();
    rows.sort_unstable();
    rows.dedup();
    let row = rows
        .iter()
        .copied()
        .rfind(|threshold| i128::from(*threshold) * scale <= scaled_run)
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
        .rfind(|threshold| i128::from(*threshold) * scale <= scaled_width)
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

#[derive(Clone, Copy)]
struct FacingSlab {
    span: (i64, i64),
    gap: i128,
    width: i128,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlabOwner {
    A,
    B,
}

fn collect_facing_slabs(
    slabs: &[i64],
    rects_a: &[Rect],
    rects_b: &[Rect],
    x_slabs: bool,
    low_bucket: &mut Vec<FacingSlab>,
    high_bucket: &mut Vec<FacingSlab>,
) {
    for pair in slabs.windows(2) {
        let (s0, s1) = (pair[0], pair[1]);
        if s0 >= s1 {
            continue;
        }
        let iv_a = merged_intervals(
            rects_a
                .iter()
                .filter(|rect| {
                    if x_slabs {
                        rect.min_x <= s0 && rect.max_x >= s1
                    } else {
                        rect.min_y <= s0 && rect.max_y >= s1
                    }
                })
                .map(|rect| {
                    if x_slabs {
                        (rect.min_y, rect.max_y)
                    } else {
                        (rect.min_x, rect.max_x)
                    }
                })
                .collect(),
        );
        let iv_b = merged_intervals(
            rects_b
                .iter()
                .filter(|rect| {
                    if x_slabs {
                        rect.min_x <= s0 && rect.max_x >= s1
                    } else {
                        rect.min_y <= s0 && rect.max_y >= s1
                    }
                })
                .map(|rect| {
                    if x_slabs {
                        (rect.min_y, rect.max_y)
                    } else {
                        (rect.min_x, rect.max_x)
                    }
                })
                .collect(),
        );
        if iv_a.is_empty() || iv_b.is_empty() {
            continue;
        }
        let mut combined: Vec<(i64, i64, SlabOwner)> = iv_a
            .into_iter()
            .map(|(lo, hi)| (lo, hi, SlabOwner::A))
            .chain(iv_b.into_iter().map(|(lo, hi)| (lo, hi, SlabOwner::B)))
            .collect();
        combined.sort_unstable_by_key(|item| (item.0, item.1));
        let mut active: Option<(i64, i64, SlabOwner)> = None;
        for (lo, hi, owner) in combined {
            match active {
                None => active = Some((lo, hi, owner)),
                Some((prev_lo, prev_hi, prev_owner)) => {
                    if lo > prev_hi {
                        if prev_owner != owner {
                            let slab = FacingSlab {
                                span: (s0, s1),
                                gap: i128::from(lo) - i128::from(prev_hi),
                                width: (i128::from(prev_hi) - i128::from(prev_lo))
                                    .max(i128::from(hi) - i128::from(lo)),
                            };
                            match prev_owner {
                                SlabOwner::A => low_bucket.push(slab),
                                SlabOwner::B => high_bucket.push(slab),
                            }
                        }
                        active = Some((lo, hi, owner));
                    } else if hi > prev_hi {
                        active = Some((lo, hi, owner));
                    }
                }
            }
        }
    }
}

fn format_scaled_value(value: i128, scale: i64) -> String {
    let scale = i128::from(scale);
    if value % scale == 0 {
        (value / scale).to_string()
    } else {
        format!("{value}/{scale}")
    }
}

fn format_scaled_distance(dist_sq: u128, scale: i64) -> String {
    let scale_u = scale as u128;
    let scale_sq = scale_u * scale_u;
    if dist_sq.is_multiple_of(scale_sq) {
        let base = dist_sq / scale_sq;
        let root = base.isqrt();
        if root * root == base {
            return root.to_string();
        }
    }
    let root = dist_sq.isqrt();
    if scale == 2 && root * root == dist_sq && root % 2 == 1 {
        return format!("{}.5", root / 2);
    }
    format!("{:.2}", (dist_sq as f64).sqrt() / scale as f64)
}

/// `spacing_table` check over one layer pair's cells: distinct connected
/// components of orthogonal shapes (rectangles, orthogonal paths, and
/// orthogonal polygons decomposed into exact rectangles) with a positive
/// parallel facing run in X or Y, evaluated with exact Euclidean gap, merged
/// facing run length, and merged component width.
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
    let mut components = connected_components(shapes, &members)?;
    for component in &mut components {
        component.sort_unstable();
    }
    components.sort_by_key(|component| component[0]);

    struct TableComponent {
        first_match: bool,
        second_match: bool,
        bounds: Rect,
        cell: String,
        rects: Vec<Rect>,
        scale: i64,
    }

    let mut decomposed: Vec<Option<TableComponent>> = Vec::with_capacity(components.len());
    for component in &components {
        let rep = &shapes[component[0]];
        let first_match = on(rep, first);
        let second_match = on(rep, second);
        let Some((rects, scale)) = decompose_orthogonal_component(shapes, component)? else {
            decomposed.push(None);
            continue;
        };
        if rects.is_empty() {
            decomposed.push(None);
            continue;
        }
        decomposed.push(Some(TableComponent {
            first_match,
            second_match,
            bounds: component_bounds(shapes, component)?,
            cell: rep.cell.clone(),
            rects,
            scale,
        }));
    }

    let mut thresholds: Vec<i64> = cells.iter().map(|cell| cell.value).collect();
    thresholds.sort_unstable();
    thresholds.dedup();
    thresholds.reverse();
    let same_layer = first == second;

    for i in 0..decomposed.len() {
        let Some(comp_a) = &decomposed[i] else {
            continue;
        };
        for comp_b in decomposed[i + 1..].iter().flatten() {
            let matches = (comp_a.first_match && comp_b.second_match)
                || (comp_a.second_match && comp_b.first_match);
            if !matches {
                continue;
            }
            let common_scale = comp_a.scale.max(comp_b.scale);
            let rects_a: Vec<Rect> = if comp_a.scale == common_scale {
                comp_a.rects.clone()
            } else if let Some(scaled) = comp_a
                .rects
                .iter()
                .map(|rect| scale_rect(*rect, 2))
                .collect::<Option<Vec<_>>>()
            {
                scaled
            } else {
                continue;
            };
            let rects_b: Vec<Rect> = if comp_b.scale == common_scale {
                comp_b.rects.clone()
            } else if let Some(scaled) = comp_b
                .rects
                .iter()
                .map(|rect| scale_rect(*rect, 2))
                .collect::<Option<Vec<_>>>()
            {
                scaled
            } else {
                continue;
            };

            let mut min_dist_sq: Option<u128> = None;
            for ra in &rects_a {
                for rb in &rects_b {
                    let dx = axis_gap(ra.min_x, ra.max_x, rb.min_x, rb.max_x) as u128;
                    let dy = axis_gap(ra.min_y, ra.max_y, rb.min_y, rb.max_y) as u128;
                    let d2 = dx * dx + dy * dy;
                    min_dist_sq = Some(min_dist_sq.map_or(d2, |best| best.min(d2)));
                }
            }
            let min_dist_sq = min_dist_sq.expect("non-empty decomposed components");

            let mut xs: Vec<i64> = rects_a
                .iter()
                .chain(rects_b.iter())
                .flat_map(|rect| [rect.min_x, rect.max_x])
                .collect();
            xs.sort_unstable();
            xs.dedup();
            let mut ys: Vec<i64> = rects_a
                .iter()
                .chain(rects_b.iter())
                .flat_map(|rect| [rect.min_y, rect.max_y])
                .collect();
            ys.sort_unstable();
            ys.dedup();

            let mut below = Vec::new();
            let mut above = Vec::new();
            let mut left = Vec::new();
            let mut right = Vec::new();
            collect_facing_slabs(&xs, &rects_a, &rects_b, true, &mut below, &mut above);
            collect_facing_slabs(&ys, &rects_a, &rects_b, false, &mut left, &mut right);

            let buckets = [&below, &above, &left, &right];
            let closest_bucket_gap = buckets
                .iter()
                .filter_map(|bucket| bucket.iter().map(|slab| slab.gap).min())
                .min();
            let Some(closest_gap) = closest_bucket_gap else {
                continue;
            };

            let mut best_violation: Option<(&Rule, i128, i128, u128)> = None;
            for bucket in buckets {
                if bucket.is_empty() {
                    continue;
                }
                let bucket_min_gap = bucket.iter().map(|slab| slab.gap).min().unwrap();
                // Use the component-wide Euclidean distance only when checking
                // the closest facing direction (so a distant perpendicular face
                // does not pair with a closer gap in the other axis).
                let is_closest_face = bucket_min_gap == closest_gap;
                let effective_dist_sq = if !same_layer && min_dist_sq == 0 {
                    let g = bucket_min_gap as u128;
                    g * g
                } else if is_closest_face {
                    min_dist_sq
                } else {
                    let g = bucket_min_gap as u128;
                    g * g
                };
                let max_bucket_width = bucket.iter().map(|slab| slab.width).max().unwrap();

                for &req in &thresholds {
                    let scaled_req = (req as u128) * (common_scale as u128);
                    let Some(req_sq) = scaled_req.checked_mul(scaled_req) else {
                        continue;
                    };
                    if effective_dist_sq >= req_sq {
                        continue;
                    }
                    let req_i128 = i128::from(req) * i128::from(common_scale);
                    let close_slabs: Vec<&FacingSlab> =
                        bucket.iter().filter(|slab| slab.gap < req_i128).collect();
                    let (run, width) = if close_slabs.is_empty() {
                        if !is_closest_face {
                            continue;
                        }
                        (0, max_bucket_width)
                    } else {
                        let spans = merge_spans(close_slabs.iter().map(|slab| slab.span).collect());
                        let run: i128 = spans
                            .into_iter()
                            .map(|(lo, hi)| i128::from(hi) - i128::from(lo))
                            .sum();
                        let width = close_slabs.iter().map(|slab| slab.width).max().unwrap();
                        (run, width)
                    };
                    let selected = select_spacing_table_cell(cells, run, width, common_scale);
                    if selected.value != req {
                        continue;
                    }
                    let replace = match best_violation {
                        None => true,
                        Some((best_cell, _, _, _)) => {
                            (selected.value, &best_cell.name) > (best_cell.value, &selected.name)
                        }
                    };
                    if replace {
                        best_violation = Some((selected, run, width, effective_dist_sq));
                    }
                    break;
                }
            }

            if let Some((cell, run, width, dist_sq)) = best_violation {
                let marker = spacing_marker(comp_a.bounds, comp_b.bounds, cell.value);
                out.push(Violation {
                    rule: cell.name.clone(),
                    kind: cell.kind,
                    layers: cell.layers.clone(),
                    marker,
                    cell: comp_a.cell.clone(),
                    message: format!(
                        "spacing_table: gap {} DBU is below required {} DBU (cell {}: \
                         run {} DBU at row threshold {} DBU, width {} DBU at column \
                         threshold {} DBU) on layers {} and {}",
                        format_scaled_distance(dist_sq, common_scale),
                        cell.value,
                        cell.name,
                        format_scaled_value(run, common_scale),
                        cell.params[0],
                        format_scaled_value(width, common_scale),
                        cell.params[1],
                        first.name,
                        second.name
                    ),
                });
            }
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

/// `min_area` check: orthogonal connected components by exact union area
/// (mirroring `check_min_width`), non-orthogonal components per shape exactly.
fn check_min_area(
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
        match decompose_orthogonal_component(shapes, &component)? {
            Some((rects, scale)) => {
                let area2 = rect_union_area2(&rects)?;
                let scale2 = i128::from(scale) * i128::from(scale);
                let limit2 = 2 * i128::from(rule.value) * scale2;
                if area2 < limit2 {
                    let marker = if scale == 1 && !rects.is_empty() {
                        union_bounds(&rects)
                    } else {
                        component_bounds(shapes, &component)?
                    };
                    let area_str = if scale == 1 {
                        format_area2(area2)
                    } else {
                        format_fraction(Fraction::new(area2, 2 * scale2)?)
                    };
                    out.push(Violation {
                        rule: rule.name.clone(),
                        kind: rule.kind,
                        layers: vec![spec.clone()],
                        marker,
                        cell: shapes[component[0]].cell.clone(),
                        message: format!(
                            "min_area: merged region of {} shape(s) has area {} DBU^2, \
                             below {} DBU^2",
                            component.len(),
                            area_str,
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
    // Decompose every orthogonal enclosing shape (any mix of rectangles,
    // orthogonal paths, and orthogonal polygons) so a via covered by two
    // abutting metal shapes is checked against their exact union.
    let all_orthogonal = enclosing
        .iter()
        .all(|shape| is_orthogonal_geometry(&shape.geometry));
    let enclosing_rects: Option<(Vec<Rect>, i64)> = if all_orthogonal {
        let scale = if enclosing.iter().any(|shape| {
            matches!(
                &shape.geometry,
                ShapeGeometry::Path(path) if path.width() % 2 != 0
            )
        }) {
            2
        } else {
            1
        };
        let mut rects = Vec::new();
        let mut ok = true;
        for shape in &enclosing {
            match decompose_shape_scaled(&shape.geometry, scale)? {
                Some(mut pieces) => rects.append(&mut pieces),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        ok.then_some((rects, scale))
    } else {
        None
    };
    for shape in shapes.iter().filter(|shape| on(shape, enclosed_spec)) {
        let mut contained = false;
        if let (Some((rects, scale)), ShapeGeometry::Rect(inner)) =
            (&enclosing_rects, &shape.geometry)
            && let Some(scaled_inner) = scale_rect(*inner, *scale)
            && let Some(scaled_margin) = rule.value.checked_mul(*scale)
            && let Ok(expanded) = expand(scaled_inner, scaled_margin)
        {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_layers_stop_at_the_rectangle_budget() {
        assert_eq!(within_budget(1, 2).unwrap(), 3);
        assert!(within_budget(MAX_DERIVED_RECTS, 1).is_err());
    }

    #[test]
    fn a_huge_rule_value_does_not_overflow_the_corner_check() {
        let rect = |x0, y0, x1, y1| Rect {
            min_x: x0,
            min_y: y0,
            max_x: x1,
            max_y: y1,
        };
        let rects = [rect(0, 0, 10, 10), rect(20, 20, 30, 30), rect(0, 20, 5, 30)];
        let limit = 2 * i128::from(i64::MAX);
        assert!(!closer(limit, limit, limit));
        let side = 10_000_000_000_000_000_000;
        assert!(closer(side, side, 15_000_000_000_000_000_000));
        assert!(!closer(side, side, 14_000_000_000_000_000_000));
        assert!(closer(3, 4, 6) && !closer(3, 4, 5));
        union_notch(&rects, limit);
        union_is_narrower(&rects, limit);
    }

    #[test]
    fn decompose_orthogonal_path_handles_bends_and_rejects_diagonal_or_odd() {
        let rects = decompose_orthogonal_path(&[(0, 0), (100, 0), (100, 100)], 60)
            .unwrap()
            .expect("even orthogonal path decomposes");
        assert_eq!(
            rects,
            vec![
                Rect {
                    min_x: -30,
                    min_y: -30,
                    max_x: 130,
                    max_y: 30,
                },
                Rect {
                    min_x: 70,
                    min_y: -30,
                    max_x: 130,
                    max_y: 130,
                },
            ]
        );
        // Zero-length path reduces to a single vertex square.
        assert_eq!(
            decompose_orthogonal_path(&[(10, 20), (10, 20)], 10).unwrap(),
            Some(vec![Rect {
                min_x: 5,
                min_y: 15,
                max_x: 15,
                max_y: 25,
            }])
        );
        // Odd width returns None at 1x scale, exact doubled rects at 2x scale.
        assert_eq!(
            decompose_orthogonal_path(&[(0, 0), (10, 0)], 5).unwrap(),
            None
        );
        assert_eq!(
            decompose_orthogonal_path_scaled(&[(0, 0), (10, 0)], 5, 2).unwrap(),
            Some(vec![Rect {
                min_x: -5,
                min_y: -5,
                max_x: 25,
                max_y: 5,
            }])
        );
        // Diagonal segment returns None.
        assert_eq!(
            decompose_orthogonal_path(&[(0, 0), (10, 10)], 4).unwrap(),
            None
        );
    }

    #[test]
    fn decompose_orthogonal_polygon_partitions_u_shape_into_disjoint_rects() {
        let u_shape = [
            (0, 0),
            (300, 0),
            (300, 300),
            (200, 300),
            (200, 100),
            (100, 100),
            (100, 300),
            (0, 300),
        ];
        let rects = decompose_orthogonal_polygon(&u_shape)
            .unwrap()
            .expect("orthogonal U polygon decomposes");
        assert_eq!(
            rects,
            vec![
                Rect {
                    min_x: 0,
                    min_y: 0,
                    max_x: 300,
                    max_y: 100,
                },
                Rect {
                    min_x: 0,
                    min_y: 100,
                    max_x: 100,
                    max_y: 300,
                },
                Rect {
                    min_x: 200,
                    min_y: 100,
                    max_x: 300,
                    max_y: 300,
                },
            ]
        );
        // Verify pairwise disjoint interiors.
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                assert!(
                    a.max_x <= b.min_x
                        || b.max_x <= a.min_x
                        || a.max_y <= b.min_y
                        || b.max_y <= a.min_y,
                    "rects overlap: {a:?} vs {b:?}"
                );
            }
        }
        // Non-orthogonal edge returns None.
        assert_eq!(
            decompose_orthogonal_polygon(&[(0, 0), (10, 0), (5, 10)]).unwrap(),
            None
        );
    }
}
