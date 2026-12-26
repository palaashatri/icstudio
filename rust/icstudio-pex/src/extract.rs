//! Flattening, net extraction, and parasitic calculation.
//!
//! The hierarchy is walked from the top cell carrying the chain of instance
//! transforms, exactly like the DRC and LVS engines. Rectangles and polygons
//! keep their exact form (polygon vertices are transformed exactly) and paths
//! keep their exact [`PathGeometry`] footprint; the public rectangle-flattening
//! view remains bounding rectangles, documented rather than silently
//! approximate.
//!
//! Connectivity is a union-find over flattened shapes. Shapes on the same
//! layer/datatype merge when they touch or overlap (exact closed-set
//! intersection: rectangle-rectangle, rectangle-polygon, polygon-polygon, and
//! any pair involving a path through its exact footprint distance), and a
//! contact merges every shape it touches, so it bridges the layers it is
//! drawn across. Labels are not connectivity nodes; they name the net they
//! touch.
//!
//! Parasitics are then aggregated per net: conductance-shape resistances are
//! summed (a bounded series-chain convention), ground capacitances are summed,
//! and coupling capacitances between shapes of different nets on declared
//! conductor layer pairs are summed into a symmetric net-to-net map.
//!
//! Bounded conventions over polygons and paths:
//!
//! - Area is exact: the shoelace area is half the absolute `signed_area2` for
//!   polygons, and the exact footprint area of a path (`PathGeometry::area`:
//!   an exact rational union sweep when every segment has an integer length,
//!   otherwise an exact surd sum documented at that method).
//! - Resistance uses the exact area and the longer bounding-box extent as
//!   length; the width is `area / length` (the average width). This is exact
//!   for a rectangle and an approximation for concave or non-rectangular
//!   polygons. A path uses its exact centerline length and its width:
//!   `sheet * length / width`.
//! - Rectangle-polygon coupling overlap is exact: the polygon is clipped to
//!   the rectangle by Sutherland-Hodgman with exact rational vertices, then
//!   measured by the shoelace formula.
//! - Polygon-polygon coupling overlap is exact: the filled intersection area
//!   under the even-odd fill rule is computed with an exact rational y-sweep
//!   trapezoidal decomposition ([`icstudio_geometry::intersection_area`]).
//! - Path coupling overlap is the exact sum over the path's convex pieces:
//!   every piece with a rational offset (every cap and every segment whose
//!   length is an integer) is clipped exactly against the other shape. A
//!   segment whose length is irrational has irrational vertices; its overlap
//!   is not representable in rational arithmetic and is not counted (a
//!   documented bound -- Manhattan paths, the common case, are fully exact).

use std::collections::{BTreeMap, BTreeSet};

use icstudio_geometry::{PathGeometry, Polygon, Rect as ExactRect, intersection_area};
use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::deck::{PexRuleDeck, Role};
use crate::overlap;
use crate::{NetParasitic, PexError, PexResult};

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
    fn bounds(&self) -> Result<Rect, PexError> {
        match self {
            ShapeGeometry::Rect(rect) => Ok(*rect),
            ShapeGeometry::Polygon(polygon) => Ok(project_rect(polygon.bounds())),
            ShapeGeometry::Path(path) => Ok(project_rect(path.bounds()?)),
        }
    }
}

/// One flattened shape with its deck binding.
struct FlatShape {
    spec: usize,
    geometry: ShapeGeometry,
    cell: String,
}

/// Extracts per-net parasitics from `layout` under `deck`.
///
/// The layout is validated first (hierarchy DAG, geometry, names).
pub fn extract(layout: &Layout, deck: &PexRuleDeck) -> Result<PexResult, PexError> {
    layout.validate()?;
    let shapes = flatten(layout, deck)?;
    stop_if_cancelled()?;
    let um_per_dbu = layout.dbu_in_meters * 1e6;
    build(&shapes, deck, um_per_dbu, &layout.name)
}

fn stop_if_cancelled() -> Result<(), PexError> {
    if icstudio_geometry::cancel::requested() {
        return Err(PexError(icstudio_geometry::cancel::CANCELLED.to_string()));
    }
    Ok(())
}

fn flatten(layout: &Layout, deck: &PexRuleDeck) -> Result<Vec<FlatShape>, PexError> {
    let mut shapes = Vec::new();
    let mut chain = Vec::new();
    visit(layout, deck, &layout.top, &mut chain, &mut shapes)?;
    Ok(shapes)
}

/// One flattened layout shape reduced to its bounding rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatRect {
    /// GDSII layer.
    pub layer: u16,
    /// GDSII datatype.
    pub datatype: u16,
    /// Bounding rectangle in top-cell coordinates.
    pub rect: Rect,
}

/// Flattens every shape of `layout` from the top cell to its bounding
/// rectangle in top-cell coordinates, without binding shapes to a deck.
///
/// This is the same hierarchical walk as [`extract`], deliberately reduced to
/// bounding rectangles for the EM surface: paths and polygons are bounded
/// here even though [`extract`] keeps polygons and paths exact.
pub fn flatten_rectangles(layout: &Layout) -> Result<Vec<FlatRect>, PexError> {
    layout.validate()?;
    let mut rectangles = Vec::new();
    let mut chain = Vec::new();
    collect_rectangles(layout, &layout.top, &mut chain, &mut rectangles)?;
    Ok(rectangles)
}

fn collect_rectangles(
    layout: &Layout,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    out: &mut Vec<FlatRect>,
) -> Result<(), PexError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        PexError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        out.push(FlatRect {
            layer: shape.layer,
            datatype: shape.datatype,
            rect: map_rect(bounding_rect(&shape.geometry), chain)?,
        });
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        collect_rectangles(layout, &instance.cell, chain, out)?;
        chain.pop();
    }
    Ok(())
}

fn visit(
    layout: &Layout,
    deck: &PexRuleDeck,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    out: &mut Vec<FlatShape>,
) -> Result<(), PexError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        PexError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        let Some(spec) = deck.spec_index(shape.layer, shape.datatype) else {
            continue;
        };
        out.push(FlatShape {
            spec,
            geometry: map_geometry(&shape.geometry, chain)?,
            cell: cell.name.clone(),
        });
    }
    for instance in &cell.instances {
        stop_if_cancelled()?;
        chain.push((instance.transform, instance.origin));
        visit(layout, deck, &instance.cell, chain, out)?;
        chain.pop();
    }
    Ok(())
}

/// Maps drawn geometry to absolute coordinates, keeping its exact form.
fn map_geometry(
    geometry: &Geometry,
    chain: &[(Transform, (i64, i64))],
) -> Result<ShapeGeometry, PexError> {
    match geometry {
        Geometry::Rectangle(rect) => Ok(ShapeGeometry::Rect(map_rect(*rect, chain)?)),
        Geometry::Path { points, width } => {
            let mapped = points
                .iter()
                .map(|&point| map_point(point, chain))
                .collect::<Result<Vec<_>, _>>()?;
            let path = PathGeometry::new(mapped, *width)
                .map_err(|error| PexError(format!("invalid path: {error}")))?;
            Ok(ShapeGeometry::Path(path))
        }
        Geometry::Polygon(points) => {
            let mapped = points
                .iter()
                .map(|&point| map_point(point, chain))
                .collect::<Result<Vec<_>, _>>()?;
            let polygon = Polygon::new(mapped)
                .map_err(|error| PexError(format!("invalid polygon: {error}")))?;
            Ok(ShapeGeometry::Polygon(polygon))
        }
    }
}

/// Bounding rectangle of the drawn geometry in cell coordinates.
pub(crate) fn bounding_rect(geometry: &Geometry) -> Rect {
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

/// Maps a cell-coordinate rectangle through the instance chain.
pub(crate) fn map_rect(rect: Rect, chain: &[(Transform, (i64, i64))]) -> Result<Rect, PexError> {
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
fn map_point(point: (i64, i64), chain: &[(Transform, (i64, i64))]) -> Result<(i64, i64), PexError> {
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

fn to_i64(value: i128, axis: &str) -> Result<i64, PexError> {
    i64::try_from(value).map_err(|_| {
        PexError(format!(
            "flattened {axis} coordinate {value} does not fit signed 64-bit database units"
        ))
    })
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

/// Closed-rectangle intersection: edge contact counts as touching.
pub(crate) fn touches(a: Rect, b: Rect) -> bool {
    a.min_x <= b.max_x && b.min_x <= a.max_x && a.min_y <= b.max_y && b.min_y <= a.max_y
}

/// Exact closed-set intersection of two flattened shapes.
fn shapes_touch(a: &ShapeGeometry, b: &ShapeGeometry) -> Result<bool, PexError> {
    match (a, b) {
        (ShapeGeometry::Rect(a), ShapeGeometry::Rect(b)) => Ok(touches(*a, *b)),
        (ShapeGeometry::Rect(rect), ShapeGeometry::Polygon(polygon))
        | (ShapeGeometry::Polygon(polygon), ShapeGeometry::Rect(rect)) => {
            Ok(polygon.intersects_rect(&exact_rect(*rect))?)
        }
        (ShapeGeometry::Polygon(a), ShapeGeometry::Polygon(b)) => Ok(a.intersects(b)?),
        (ShapeGeometry::Path(path), ShapeGeometry::Rect(rect))
        | (ShapeGeometry::Rect(rect), ShapeGeometry::Path(path)) => {
            Ok(path.intersects_rect(&exact_rect(*rect))?)
        }
        (ShapeGeometry::Path(path), ShapeGeometry::Polygon(polygon))
        | (ShapeGeometry::Polygon(polygon), ShapeGeometry::Path(path)) => {
            Ok(path.intersects_polygon(polygon)?)
        }
        (ShapeGeometry::Path(a), ShapeGeometry::Path(b)) => Ok(a.intersects_path(b)?),
    }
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

fn extent_x(rect: Rect) -> i128 {
    i128::from(rect.max_x) - i128::from(rect.min_x)
}

fn extent_y(rect: Rect) -> i128 {
    i128::from(rect.max_y) - i128::from(rect.min_y)
}

/// Area of `rect` in square micrometres.
fn area_um2(rect: Rect, um_per_dbu: f64) -> f64 {
    (extent_x(rect) as f64) * (extent_y(rect) as f64) * um_per_dbu * um_per_dbu
}

/// Exact drawn area of a shape in square micrometres.
///
/// A rectangle is its extent product; a polygon is half its absolute shoelace
/// sum (the kernel's `abs_area2` is twice the area); a path is its exact
/// footprint area.
fn geometry_area_um2(geometry: &ShapeGeometry, um_per_dbu: f64) -> Result<f64, PexError> {
    match geometry {
        ShapeGeometry::Rect(rect) => Ok(area_um2(*rect, um_per_dbu)),
        ShapeGeometry::Polygon(polygon) => {
            let area2 = polygon.abs_area2()?;
            Ok((area2 as f64 / 2.0) * um_per_dbu * um_per_dbu)
        }
        ShapeGeometry::Path(path) => Ok(path.area()?.to_f64() * um_per_dbu * um_per_dbu),
    }
}

/// `sheet * length / width` with the longer extent as length.
pub(crate) fn shape_resistance(sheet_ohms: f64, rect: Rect) -> Result<f64, PexError> {
    let (x, y) = (extent_x(rect), extent_y(rect));
    let (length, width) = if x >= y { (x, y) } else { (y, x) };
    if width == 0 {
        return Err(PexError(format!(
            "conductor shape {} has zero width; resistance is undefined",
            rect_text(rect)
        )));
    }
    Ok(sheet_ohms * (length as f64) / (width as f64))
}

/// Resistance of one conductor shape.
///
/// Rectangles use their exact bounds. Polygons use the exact shoelace area and
/// the longer bounding-box extent as length, so the width is `area / length`
/// (the average width): exact for a rectangle, a documented approximation for
/// concave or non-rectangular polygons. A path uses its exact centerline
/// length and its width: `sheet * length / width`.
fn shape_resistance_geometry(sheet_ohms: f64, geometry: &ShapeGeometry) -> Result<f64, PexError> {
    match geometry {
        ShapeGeometry::Rect(rect) => shape_resistance(sheet_ohms, *rect),
        ShapeGeometry::Polygon(polygon) => {
            let bounds = project_rect(polygon.bounds());
            let length = extent_x(bounds).max(extent_y(bounds));
            let zero_width = || {
                PexError(format!(
                    "conductor shape {} has zero width; resistance is undefined",
                    rect_text(bounds)
                ))
            };
            if length == 0 {
                return Err(zero_width());
            }
            let area = polygon.abs_area2()? as f64 / 2.0;
            let width = area / length as f64;
            if width == 0.0 {
                return Err(zero_width());
            }
            Ok(sheet_ohms * length as f64 / width)
        }
        ShapeGeometry::Path(path) => {
            if path.width() == 0 {
                return Err(PexError(format!(
                    "conductor path {} has zero width; resistance is undefined",
                    rect_text(project_rect(path.bounds()?))
                )));
            }
            let length = path.centerline_length()?.to_f64();
            Ok(sheet_ohms * length / path.width() as f64)
        }
    }
}

fn rect_text(rect: Rect) -> String {
    format!(
        "[{},{}..{},{}]",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}

/// Area of the intersection of two shapes in square micrometres, if it has
/// positive area.
///
/// Rectangle-rectangle is the exact box intersection. Rectangle-polygon is
/// exact (Sutherland-Hodgman clipping with rational vertices, then shoelace).
/// Polygon-polygon is the exact filled intersection area under the even-odd
/// fill rule ([`intersection_area`]). A path is handled through its exact
/// convex pieces (see [`path_overlap_area_um2`]).
fn overlap_area_um2(
    a: &ShapeGeometry,
    b: &ShapeGeometry,
    um_per_dbu: f64,
) -> Result<Option<f64>, PexError> {
    match (a, b) {
        (ShapeGeometry::Rect(a), ShapeGeometry::Rect(b)) => {
            Ok(overlap(*a, *b).map(|region| area_um2(region, um_per_dbu)))
        }
        (ShapeGeometry::Rect(rect), ShapeGeometry::Polygon(polygon))
        | (ShapeGeometry::Polygon(polygon), ShapeGeometry::Rect(rect)) => {
            let area2 = overlap::clipped_area2(polygon, *rect)?;
            if area2.is_zero() {
                return Ok(None);
            }
            let area = area2.to_f64().abs() / 2.0;
            Ok(Some(area * um_per_dbu * um_per_dbu))
        }
        (ShapeGeometry::Polygon(a), ShapeGeometry::Polygon(b)) => {
            let area = intersection_area(a, b)?;
            if area.is_zero() {
                return Ok(None);
            }
            Ok(Some(area.to_f64() * um_per_dbu * um_per_dbu))
        }
        (ShapeGeometry::Path(path), other) | (other, ShapeGeometry::Path(path)) => {
            path_overlap_area_um2(path, other, um_per_dbu)
        }
    }
}

/// Exact overlap of a path footprint with another shape, in square
/// micrometres, summed over the path's convex pieces.
///
/// Every cap and every segment with an integer length is a convex rational
/// polygon and is clipped exactly against the other shape. The pieces overlap
/// at joints, so the sum double-counts those overlaps -- documented, like the
/// per-shape series convention. A segment whose length is irrational has
/// irrational vertices and contributes nothing (documented in the module
/// docs); Manhattan paths, the common case, are fully exact.
fn path_overlap_area_um2(
    path: &PathGeometry,
    other: &ShapeGeometry,
    um_per_dbu: f64,
) -> Result<Option<f64>, PexError> {
    let mut total = overlap::Fraction::ZERO;
    for piece in path.pieces() {
        let Some(vertices) = piece.rational_vertices() else {
            continue;
        };
        let vertices: Vec<overlap::RationalPoint> = vertices
            .into_iter()
            .map(|(x, y)| (to_overlap_fraction(x), to_overlap_fraction(y)))
            .collect();
        let area2 = match other {
            ShapeGeometry::Rect(rect) => {
                overlap::convex_intersection_area2(&rect_rational_points(*rect), &vertices)?
            }
            ShapeGeometry::Polygon(polygon) => {
                overlap::convex_intersection_area2(&polygon_rational_points(polygon), &vertices)?
            }
            ShapeGeometry::Path(other_path) => {
                let mut sum = overlap::Fraction::ZERO;
                for other_piece in other_path.pieces() {
                    let Some(other_vertices) = other_piece.rational_vertices() else {
                        continue;
                    };
                    let other_vertices: Vec<overlap::RationalPoint> = other_vertices
                        .into_iter()
                        .map(|(x, y)| (to_overlap_fraction(x), to_overlap_fraction(y)))
                        .collect();
                    sum = sum.add(overlap::convex_intersection_area2(
                        &other_vertices,
                        &vertices,
                    )?)?;
                }
                sum
            }
        };
        total = total.add(area2)?;
    }
    let area2 = overlap::abs(total)?;
    if area2.is_zero() {
        return Ok(None);
    }
    Ok(Some(area2.to_f64() / 2.0 * um_per_dbu * um_per_dbu))
}

fn to_overlap_fraction(value: icstudio_geometry::Fraction) -> overlap::Fraction {
    overlap::Fraction::new(value.numerator(), value.denominator())
        .expect("a reduced fraction has a non-zero denominator")
}

fn rect_rational_points(rect: Rect) -> Vec<overlap::RationalPoint> {
    let x = |value: i64| overlap::Fraction::from_i64(value);
    vec![
        (x(rect.min_x), x(rect.min_y)),
        (x(rect.max_x), x(rect.min_y)),
        (x(rect.max_x), x(rect.max_y)),
        (x(rect.min_x), x(rect.max_y)),
    ]
}

fn polygon_rational_points(polygon: &Polygon) -> Vec<overlap::RationalPoint> {
    polygon
        .points()
        .iter()
        .map(|&(x, y)| {
            (
                overlap::Fraction::from_i64(x),
                overlap::Fraction::from_i64(y),
            )
        })
        .collect()
}

/// Disjoint-set forest with path compression and union by rank.
pub(crate) struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    pub(crate) fn new(count: usize) -> Self {
        UnionFind {
            parent: (0..count).collect(),
            rank: vec![0; count],
        }
    }

    pub(crate) fn find(&mut self, mut value: usize) -> usize {
        while self.parent[value] != value {
            self.parent[value] = self.parent[self.parent[value]];
            value = self.parent[value];
        }
        value
    }

    pub(crate) fn union(&mut self, a: usize, b: usize) {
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

/// One connectivity node: one flattened conductor or contact shape.
struct Node {
    spec: usize,
    geometry: ShapeGeometry,
}

fn build(
    shapes: &[FlatShape],
    deck: &PexRuleDeck,
    um_per_dbu: f64,
    layout_name: &str,
) -> Result<PexResult, PexError> {
    let role_of = |index: usize| deck.layers()[shapes[index].spec].role;
    let labels: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Label)
        .collect();

    // One node per conductor or contact shape; labels name nets but are not
    // connectivity nodes.
    let mut nodes: Vec<Node> = Vec::new();
    for shape in shapes {
        if deck.layers()[shape.spec].role == Role::Label {
            continue;
        }
        nodes.push(Node {
            spec: shape.spec,
            geometry: shape.geometry.clone(),
        });
    }

    let mut union_find = UnionFind::new(nodes.len());
    // Same layer/datatype shapes that touch connect.
    for first in 0..nodes.len() {
        stop_if_cancelled()?;
        for second in first + 1..nodes.len() {
            if nodes[first].spec == nodes[second].spec
                && shapes_touch(&nodes[first].geometry, &nodes[second].geometry)?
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
            if first != second && shapes_touch(&nodes[first].geometry, &nodes[second].geometry)? {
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
    let net_count = net_shapes.len();

    // Attach labels to the nets they touch and diagnose ambiguity.
    let mut conflicts = Vec::new();
    let mut net_labels: Vec<BTreeSet<String>> = vec![BTreeSet::new(); net_count];
    for index in &labels {
        let shape = &shapes[*index];
        let label = &deck.layers()[shape.spec];
        let mut roots: BTreeSet<usize> = BTreeSet::new();
        for (node, entry) in nodes.iter().enumerate() {
            if shapes_touch(&shape.geometry, &entry.geometry)? {
                roots.insert(union_find.find(node));
            }
        }
        if roots.is_empty() {
            conflicts.push(format!(
                "label '{}' touches no extracted shape at {} in cell '{}'",
                label.name,
                rect_text(shape.geometry.bounds()?),
                shape.cell
            ));
            continue;
        }
        if roots.len() > 1 {
            conflicts.push(format!(
                "label '{}' spans {} disconnected nets at {} in cell '{}'",
                label.name,
                roots.len(),
                rect_text(shape.geometry.bounds()?),
                shape.cell
            ));
        }
        let net = *root_to_net
            .get(roots.first().expect("non-empty roots"))
            .expect("net");
        net_labels[net].insert(label.name.clone());
    }

    let mut names = Vec::with_capacity(net_count);
    for (id, labels) in net_labels.iter().enumerate() {
        let name = match labels.len() {
            0 => format!("N${id}"),
            1 => labels.iter().next().expect("one label").clone(),
            _ => {
                let names: Vec<&str> = labels.iter().map(String::as_str).collect();
                conflicts.push(format!(
                    "net N${id} carries conflicting labels {}",
                    names.join(", ")
                ));
                names[0].to_string()
            }
        };
        names.push(name);
    }

    // Per-net resistance and ground capacitance, summed over conductor
    // shapes. Contacts carry no parasitics.
    let mut resistance = vec![0.0f64; net_count];
    let mut ground = vec![0.0f64; net_count];
    for (index, node) in nodes.iter().enumerate() {
        let spec = &deck.layers()[node.spec];
        let Some(properties) = spec.conductor else {
            continue;
        };
        let net = net_of_node[index];
        resistance[net] += shape_resistance_geometry(properties.sheet_ohms, &node.geometry)?;
        ground[net] +=
            properties.area_cap_ff_per_um2 * geometry_area_um2(&node.geometry, um_per_dbu)?;
    }

    // Mutual coupling between shapes of different nets on declared pairs.
    let mut pairs: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for rule in deck.couplings() {
        for (first, a) in nodes.iter().enumerate() {
            stop_if_cancelled()?;
            if a.spec != rule.layer_a {
                continue;
            }
            for (second, b) in nodes.iter().enumerate() {
                if b.spec != rule.layer_b {
                    continue;
                }
                // A same-spec pair is visited twice; keep one ordering.
                if rule.layer_a == rule.layer_b && second <= first {
                    continue;
                }
                let net_a = net_of_node[first];
                let net_b = net_of_node[second];
                if net_a == net_b {
                    continue;
                }
                let Some(area) = overlap_area_um2(&a.geometry, &b.geometry, um_per_dbu)? else {
                    continue;
                };
                let capacitance = rule.ff_per_um2 * area;
                if capacitance == 0.0 {
                    continue;
                }
                let key = if net_a < net_b {
                    (net_a, net_b)
                } else {
                    (net_b, net_a)
                };
                *pairs.entry(key).or_default() += capacitance;
            }
        }
    }

    // A mutual capacitance is listed under both nets.
    let mut coupling: Vec<BTreeMap<String, f64>> = vec![BTreeMap::new(); net_count];
    for ((a, b), capacitance) in &pairs {
        coupling[*a].insert(names[*b].clone(), *capacitance);
        coupling[*b].insert(names[*a].clone(), *capacitance);
    }

    let nets = names
        .into_iter()
        .enumerate()
        .map(|(id, net)| NetParasitic {
            net,
            resistance: resistance[id],
            ground_capacitance: ground[id],
            coupling: std::mem::take(&mut coupling[id]),
            shapes: net_shapes[id],
        })
        .collect();

    Ok(PexResult {
        layout: layout_name.to_string(),
        nets,
        conflicts,
    })
}
