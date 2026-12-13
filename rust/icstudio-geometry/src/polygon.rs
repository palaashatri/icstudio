//! Exact integer polygon geometry in signed 64-bit database units.
//!
//! Polygons follow the even-odd fill rule and boundary points count as inside.
//! Every predicate and measure uses checked 128-bit intermediates: extreme
//! `i64` coordinates either produce an exact answer or an explicit
//! [`GeometryError::PolygonCoordinateOverflow`], they never wrap silently.

use std::cmp::Ordering;

use crate::{GeometryError, Rect};

/// Maximum number of vertices accepted by [`Polygon::new`].
///
/// The bound keeps validation, even-odd queries and pairwise intersection
/// tests within predictable memory and time. It is far above the vertex counts
/// of real layout polygons.
pub const MAX_POLYGON_VERTICES: usize = 1 << 20;

/// Exact filled polygon in signed 64-bit database units.
///
/// The closing edge from the last vertex back to the first is implicit: the
/// first vertex must not be repeated. Self-intersecting polygons are allowed
/// and interpreted with the even-odd fill rule by [`Polygon::contains_point`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Polygon {
    points: Vec<(i64, i64)>,
}

impl Polygon {
    /// Validate and construct.
    ///
    /// Rejects fewer than three vertices, more than [`MAX_POLYGON_VERTICES`],
    /// and consecutive duplicate vertices, including the implicit closing pair
    /// `last -> first`. Zero-area (e.g. collinear) polygons are structurally
    /// valid; their area is simply zero.
    pub fn new(points: Vec<(i64, i64)>) -> Result<Self, GeometryError> {
        if points.len() < 3 {
            return Err(GeometryError::TooFewPolygonVertices {
                count: points.len(),
            });
        }
        if points.len() > MAX_POLYGON_VERTICES {
            return Err(GeometryError::TooManyPolygonVertices {
                count: points.len(),
                max: MAX_POLYGON_VERTICES,
            });
        }
        let count = points.len();
        for index in 0..count {
            let next = (index + 1) % count;
            if points[index] == points[next] {
                return Err(GeometryError::DuplicatePolygonVertex {
                    index,
                    x: points[index].0,
                    y: points[index].1,
                });
            }
        }
        Ok(Polygon { points })
    }

    /// Vertices in insertion order, without a repeated closing vertex.
    pub fn points(&self) -> &[(i64, i64)] {
        &self.points
    }

    /// Consume the polygon and return its vertices.
    pub fn into_points(self) -> Vec<(i64, i64)> {
        self.points
    }

    pub fn vertex_count(&self) -> usize {
        self.points.len()
    }

    /// Edges in vertex order, including the implicit closing edge.
    pub fn edges(&self) -> impl Iterator<Item = ((i64, i64), (i64, i64))> + '_ {
        let count = self.points.len();
        (0..count).map(move |index| (self.points[index], self.points[(index + 1) % count]))
    }

    /// Vertices followed by the repeated first vertex, e.g. for GDSII
    /// `BOUNDARY` output.
    pub fn closed_points(&self) -> impl Iterator<Item = (i64, i64)> + '_ {
        self.points
            .iter()
            .copied()
            .chain(std::iter::once(self.points[0]))
    }

    /// Exact bounding rectangle of all vertices.
    pub fn bounds(&self) -> Rect {
        let (mut min_x, mut min_y) = self.points[0];
        let (mut max_x, mut max_y) = self.points[0];
        for &(x, y) in &self.points[1..] {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
        Rect::new(min_x, min_y, max_x, max_y).expect("polygon bounds are ordered")
    }

    /// Shoelace sum: twice the signed area in database-unit squares.
    ///
    /// Positive for counter-clockwise vertex order, negative for clockwise
    /// (with Y pointing up), zero for a degenerate polygon. The area itself is
    /// half this value.
    pub fn signed_area2(&self) -> Result<i128, GeometryError> {
        let mut sum: i128 = 0;
        for ((x1, y1), (x2, y2)) in self.edges() {
            let (x1, y1, x2, y2) = (x1 as i128, y1 as i128, x2 as i128, y2 as i128);
            let term = x1
                .checked_mul(y2)
                .and_then(|first| {
                    x2.checked_mul(y1)
                        .and_then(|second| first.checked_sub(second))
                })
                .ok_or(GeometryError::PolygonCoordinateOverflow)?;
            sum = sum
                .checked_add(term)
                .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        }
        Ok(sum)
    }

    /// Twice the absolute area; the area is half this value.
    pub fn abs_area2(&self) -> Result<i128, GeometryError> {
        self.signed_area2()?
            .checked_abs()
            .ok_or(GeometryError::PolygonCoordinateOverflow)
    }

    /// Even-odd point containment, with boundary points counting as inside.
    ///
    /// A horizontal ray is cast to the right; an edge flips the parity exactly
    /// when it crosses the ray. Collinear on-segment points are detected first
    /// and reported as inside, so edges and vertices are included.
    pub fn contains_point(&self, point: (i64, i64)) -> Result<bool, GeometryError> {
        let (px, py) = (point.0 as i128, point.1 as i128);
        let mut inside = false;
        for ((ax, ay), (bx, by)) in self.edges() {
            let (ax, ay, bx, by) = (ax as i128, ay as i128, bx as i128, by as i128);
            let cross = (bx - ax)
                .checked_mul(py - ay)
                .and_then(|first| {
                    (by - ay)
                        .checked_mul(px - ax)
                        .and_then(|second| first.checked_sub(second))
                })
                .ok_or(GeometryError::PolygonCoordinateOverflow)?;
            if cross == 0
                && (ax.min(bx)..=ax.max(bx)).contains(&px)
                && (ay.min(by)..=ay.max(by)).contains(&py)
            {
                return Ok(true);
            }
            if (ay > py) != (by > py) && (cross > 0) == (by > ay) {
                inside = !inside;
            }
        }
        Ok(inside)
    }

    /// Exact closed-set intersection with an axis-aligned rectangle.
    ///
    /// True when the filled polygon and the rectangle share any point,
    /// including a single touching corner or edge. The test is exact for the
    /// disjoint, partial-overlap, containment (either direction) and touching
    /// cases: it checks polygon vertices against the rectangle, rectangle
    /// corners against the polygon, and polygon edges against rectangle edges,
    /// which together cover every way two closed sets can meet.
    pub fn intersects_rect(&self, rect: &Rect) -> Result<bool, GeometryError> {
        if self.points.iter().any(|&point| rect_contains(rect, point)) {
            return Ok(true);
        }
        for corner in rect_corners(rect) {
            if self.contains_point(corner)? {
                return Ok(true);
            }
        }
        for (a, b) in self.edges() {
            for (c, d) in rect_edges(rect) {
                if segments_intersect(a, b, c, d)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Exact closed-set intersection with another polygon under the even-odd
    /// fill rule.
    ///
    /// Algorithm: any pair of edges (including the implicit closing edges)
    /// intersecting means the filled regions touch. Otherwise the boundaries
    /// are disjoint, so the polygons intersect exactly when one contains a
    /// vertex of the other. Touching boundaries count as intersecting.
    ///
    /// Limits: O(n*m) edge pairs; self-intersecting polygons follow the
    /// even-odd rule of [`Polygon::contains_point`]; coordinates whose products
    /// overflow 128 bits return [`GeometryError::PolygonCoordinateOverflow`].
    /// Use [`crate::intersection_area`] for the exact overlap area.
    pub fn intersects(&self, other: &Polygon) -> Result<bool, GeometryError> {
        for (a, b) in self.edges() {
            for (c, d) in other.edges() {
                if segments_intersect(a, b, c, d)? {
                    return Ok(true);
                }
            }
        }
        Ok(self.contains_point(other.points[0])? || other.contains_point(self.points[0])?)
    }

    /// Minimum exact squared Euclidean distance between the filled polygon and
    /// `rect`: zero when they intersect or touch, otherwise the minimum over
    /// all edges ([`edge_rect_min_squared_distance`]).
    pub fn min_squared_distance_to_rect(
        &self,
        rect: &Rect,
    ) -> Result<SquaredDistance, GeometryError> {
        if self.intersects_rect(rect)? {
            return Ok(SquaredDistance::ZERO);
        }
        let mut best: Option<SquaredDistance> = None;
        for (a, b) in self.edges() {
            let distance = edge_rect_min_squared_distance(a, b, rect)?;
            best = Some(match best {
                Some(current) => current.min(distance),
                None => distance,
            });
        }
        Ok(best.expect("a validated polygon has at least one edge"))
    }
}

/// Exact non-negative squared Euclidean distance, stored as a reduced
/// fraction `numerator / denominator`.
///
/// Squared distances between integer points and edges are rational in general
/// (a rectangle corner can project into the interior of a diagonal edge), so an
/// exact value needs both parts. Use [`SquaredDistance::as_i128`] for the
/// common integral case. Values are canonical: the denominator is positive and
/// `gcd(numerator, denominator) == 1`, so equality matches numeric equality and
/// ordering is exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SquaredDistance {
    numerator: i128,
    denominator: i128,
}

impl SquaredDistance {
    /// Exact zero.
    pub const ZERO: Self = SquaredDistance {
        numerator: 0,
        denominator: 1,
    };

    fn from_integer(value: i128) -> Self {
        debug_assert!(value >= 0);
        SquaredDistance {
            numerator: value,
            denominator: 1,
        }
    }

    pub(crate) fn from_fraction(numerator: i128, denominator: i128) -> Self {
        debug_assert!(numerator >= 0 && denominator > 0);
        let divisor = gcd(numerator, denominator);
        SquaredDistance {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        }
    }

    pub fn numerator(&self) -> i128 {
        self.numerator
    }

    pub fn denominator(&self) -> i128 {
        self.denominator
    }

    pub fn is_zero(&self) -> bool {
        self.numerator == 0
    }

    pub fn is_integral(&self) -> bool {
        self.denominator == 1
    }

    /// The exact value when it is integral, otherwise `None`.
    pub fn as_i128(&self) -> Option<i128> {
        (self.denominator == 1).then_some(self.numerator)
    }

    /// Lossy floating-point view for display only; never authoritative.
    pub fn to_f64(&self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
}

impl std::fmt::Display for SquaredDistance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.denominator == 1 {
            write!(f, "{}", self.numerator)
        } else {
            write!(f, "{}/{}", self.numerator, self.denominator)
        }
    }
}

impl Ord for SquaredDistance {
    fn cmp(&self, other: &Self) -> Ordering {
        // a/b vs c/d is a*d vs c*b; the operands are non-negative.
        cmp_products(
            self.numerator,
            other.denominator,
            other.numerator,
            self.denominator,
        )
    }
}

impl PartialOrd for SquaredDistance {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Exact minimum squared Euclidean distance between the edge `a`-`b` and
/// `rect`.
///
/// Returns exactly zero when the edge intersects or touches the rectangle (a
/// closed-set distance). The result is a reduced fraction because the closest
/// point of a rectangle corner can fall in the interior of a diagonal edge,
/// where the squared distance is rational.
///
/// For two disjoint convex sets the minimum is attained at a vertex of one set
/// against the other (an interior-interior pair of parallel edges is captured
/// by a corner-to-edge term), so it is the minimum of: both edge endpoints
/// against the rectangle, and all four rectangle corners against the edge.
pub fn edge_rect_min_squared_distance(
    a: (i64, i64),
    b: (i64, i64),
    rect: &Rect,
) -> Result<SquaredDistance, GeometryError> {
    if segment_intersects_rect(a, b, rect)? {
        return Ok(SquaredDistance::ZERO);
    }
    let mut best = SquaredDistance::from_integer(point_rect_squared_distance(a, rect)?);
    best = best.min(SquaredDistance::from_integer(point_rect_squared_distance(
        b, rect,
    )?));
    for corner in rect_corners(rect) {
        best = best.min(point_segment_squared_distance(corner, a, b)?);
    }
    Ok(best)
}

fn rect_contains(rect: &Rect, point: (i64, i64)) -> bool {
    (rect.min_x..=rect.max_x).contains(&point.0) && (rect.min_y..=rect.max_y).contains(&point.1)
}

fn rect_corners(rect: &Rect) -> [(i64, i64); 4] {
    [
        (rect.min_x, rect.min_y),
        (rect.max_x, rect.min_y),
        (rect.max_x, rect.max_y),
        (rect.min_x, rect.max_y),
    ]
}

fn rect_edges(rect: &Rect) -> [((i64, i64), (i64, i64)); 4] {
    let corners = rect_corners(rect);
    [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[3]),
        (corners[3], corners[0]),
    ]
}

fn segment_intersects_rect(
    a: (i64, i64),
    b: (i64, i64),
    rect: &Rect,
) -> Result<bool, GeometryError> {
    if rect_contains(rect, a) || rect_contains(rect, b) {
        return Ok(true);
    }
    for (c, d) in rect_edges(rect) {
        if segments_intersect(a, b, c, d)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Squared distance from a point to an axis-aligned rectangle: clamp the point
/// per axis and square the gaps. Always integral.
fn point_rect_squared_distance(point: (i64, i64), rect: &Rect) -> Result<i128, GeometryError> {
    let dx = axis_gap(point.0, rect.min_x, rect.max_x);
    let dy = axis_gap(point.1, rect.min_y, rect.max_y);
    squared_norm(dx, dy)
}

fn axis_gap(value: i64, min: i64, max: i64) -> i128 {
    if value < min {
        min as i128 - value as i128
    } else if value > max {
        value as i128 - max as i128
    } else {
        0
    }
}

fn squared_norm(x: i128, y: i128) -> Result<i128, GeometryError> {
    x.checked_mul(x)
        .and_then(|a| y.checked_mul(y).and_then(|b| a.checked_add(b)))
        .ok_or(GeometryError::PolygonCoordinateOverflow)
}

/// Exact squared distance between the closed segments `a`-`b` and `c`-`d`.
///
/// Zero when the segments intersect or touch. Otherwise the minimum is
/// attained at an endpoint of one segment against the other, so it is the
/// minimum of the four exact endpoint-to-segment distances.
pub fn segment_segment_squared_distance(
    a: (i64, i64),
    b: (i64, i64),
    c: (i64, i64),
    d: (i64, i64),
) -> Result<SquaredDistance, GeometryError> {
    if segments_intersect(a, b, c, d)? {
        return Ok(SquaredDistance::ZERO);
    }
    let mut best = point_segment_squared_distance(a, c, d)?;
    best = best.min(point_segment_squared_distance(b, c, d)?);
    best = best.min(point_segment_squared_distance(c, a, b)?);
    best = best.min(point_segment_squared_distance(d, a, b)?);
    Ok(best)
}

/// Exact squared distance from a point to the segment `a`-`b`.
///
/// Integer when the nearest point is an endpoint; the exact fraction
/// `cross^2 / |b-a|^2` when the projection falls strictly inside the segment.
pub fn point_segment_squared_distance(
    point: (i64, i64),
    a: (i64, i64),
    b: (i64, i64),
) -> Result<SquaredDistance, GeometryError> {
    let (px, py) = (point.0 as i128, point.1 as i128);
    let (ax, ay) = (a.0 as i128, a.1 as i128);
    let dx = b.0 as i128 - ax;
    let dy = b.1 as i128 - ay;
    let qx = px - ax;
    let qy = py - ay;
    let len2 = dx
        .checked_mul(dx)
        .and_then(|x| dy.checked_mul(dy).and_then(|y| x.checked_add(y)))
        .ok_or(GeometryError::PolygonCoordinateOverflow)?;
    if len2 == 0 {
        return Ok(SquaredDistance::from_integer(squared_norm(qx, qy)?));
    }
    let dot = qx
        .checked_mul(dx)
        .and_then(|x| qy.checked_mul(dy).and_then(|y| x.checked_add(y)))
        .ok_or(GeometryError::PolygonCoordinateOverflow)?;
    if dot <= 0 {
        return Ok(SquaredDistance::from_integer(squared_norm(qx, qy)?));
    }
    if dot >= len2 {
        return Ok(SquaredDistance::from_integer(squared_norm(
            px - b.0 as i128,
            py - b.1 as i128,
        )?));
    }
    let cross = dx
        .checked_mul(qy)
        .and_then(|x| dy.checked_mul(qx).and_then(|y| x.checked_sub(y)))
        .ok_or(GeometryError::PolygonCoordinateOverflow)?;
    let numerator = cross
        .checked_mul(cross)
        .ok_or(GeometryError::PolygonCoordinateOverflow)?;
    Ok(SquaredDistance::from_fraction(numerator, len2))
}

/// Exact orientation of `c` relative to the directed line `a -> b`: positive
/// left, negative right, zero collinear.
fn orientation(a: (i64, i64), b: (i64, i64), c: (i64, i64)) -> Result<i128, GeometryError> {
    let abx = b.0 as i128 - a.0 as i128;
    let aby = b.1 as i128 - a.1 as i128;
    let acx = c.0 as i128 - a.0 as i128;
    let acy = c.1 as i128 - a.1 as i128;
    abx.checked_mul(acy)
        .and_then(|first| {
            aby.checked_mul(acx)
                .and_then(|second| first.checked_sub(second))
        })
        .ok_or(GeometryError::PolygonCoordinateOverflow)
}

fn value_between(a: i64, b: i64, value: i64) -> bool {
    (a.min(b)..=a.max(b)).contains(&value)
}

/// Whether `point` lies on the segment `a`-`b`, given its already computed
/// orientation.
fn point_on_segment(a: (i64, i64), b: (i64, i64), point: (i64, i64), orientation: i128) -> bool {
    orientation == 0 && value_between(a.0, b.0, point.0) && value_between(a.1, b.1, point.1)
}

/// Exact closed segment intersection: true when the segments cross or touch.
fn segments_intersect(
    a: (i64, i64),
    b: (i64, i64),
    c: (i64, i64),
    d: (i64, i64),
) -> Result<bool, GeometryError> {
    let o1 = orientation(a, b, c)?;
    let o2 = orientation(a, b, d)?;
    let o3 = orientation(c, d, a)?;
    let o4 = orientation(c, d, b)?;
    if ((o1 > 0 && o2 < 0) || (o1 < 0 && o2 > 0)) && ((o3 > 0 && o4 < 0) || (o3 < 0 && o4 > 0)) {
        return Ok(true);
    }
    if point_on_segment(a, b, c, o1)
        || point_on_segment(a, b, d, o2)
        || point_on_segment(c, d, a, o3)
        || point_on_segment(c, d, b, o4)
    {
        return Ok(true);
    }
    Ok(false)
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

/// Exact comparison of the non-negative products `a * b` and `c * d`.
fn cmp_products(a: i128, b: i128, c: i128, d: i128) -> Ordering {
    debug_assert!(a >= 0 && b >= 0 && c >= 0 && d >= 0);
    cmp_limbs(
        wide_mul(a as u128, b as u128),
        wide_mul(c as u128, d as u128),
    )
}

pub(crate) fn cmp_limbs(a: [u64; 4], b: [u64; 4]) -> Ordering {
    for index in (0..4).rev() {
        match a[index].cmp(&b[index]) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

/// Exact 256-bit product of two 128-bit values as base-2^64 limbs, least
/// significant limb first.
pub(crate) fn wide_mul(a: u128, b: u128) -> [u64; 4] {
    let a_limbs = [a as u64, (a >> 64) as u64];
    let b_limbs = [b as u64, (b >> 64) as u64];
    let mut out = [0u64; 4];
    for i in 0..2 {
        let mut carry = 0u128;
        for j in 0..2 {
            let value = (a_limbs[i] as u128) * (b_limbs[j] as u128) + (out[i + j] as u128) + carry;
            out[i + j] = value as u64;
            carry = value >> 64;
        }
        out[i + 2] = carry as u64;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(points: &[(i64, i64)]) -> Polygon {
        Polygon::new(points.to_vec()).expect("valid polygon")
    }

    #[test]
    fn unit_square_has_area_one() {
        let square = polygon(&[(0, 0), (1, 0), (1, 1), (0, 1)]);
        assert_eq!(square.signed_area2(), Ok(2));
        assert_eq!(square.abs_area2(), Ok(2));
    }

    #[test]
    fn right_triangle_has_half_area() {
        let triangle = polygon(&[(0, 0), (1, 0), (0, 1)]);
        assert_eq!(triangle.signed_area2(), Ok(1));
        assert_eq!(triangle.abs_area2(), Ok(1));
    }

    #[test]
    fn clockwise_order_flips_the_signed_area() {
        let clockwise = polygon(&[(0, 0), (0, 1), (1, 1), (1, 0)]);
        assert_eq!(clockwise.signed_area2(), Ok(-2));
        assert_eq!(clockwise.abs_area2(), Ok(2));
    }

    #[test]
    fn concave_l_shape_area() {
        let l_shape = polygon(&[(0, 0), (2, 0), (2, 1), (1, 1), (1, 2), (0, 2)]);
        assert_eq!(l_shape.abs_area2(), Ok(6)); // area 3
    }

    #[test]
    fn bounds_cover_all_vertices() {
        let triangle = polygon(&[(0, -1), (3, 0), (2, 4)]);
        assert_eq!(triangle.bounds(), Rect::new(0, -1, 3, 4).unwrap());
    }

    #[test]
    fn point_in_square_interior_boundary_and_outside() {
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        assert_eq!(square.contains_point((2, 2)), Ok(true)); // interior
        assert_eq!(square.contains_point((0, 2)), Ok(true)); // edge
        assert_eq!(square.contains_point((4, 4)), Ok(true)); // corner
        assert_eq!(square.contains_point((5, 2)), Ok(false)); // right
        assert_eq!(square.contains_point((-1, 2)), Ok(false)); // left
        assert_eq!(square.contains_point((2, 5)), Ok(false)); // above
        assert_eq!(square.contains_point((2, -1)), Ok(false)); // below
    }

    #[test]
    fn point_in_concave_l_shape_respects_the_notch() {
        let l_shape = polygon(&[(0, 0), (4, 0), (4, 2), (2, 2), (2, 4), (0, 4)]);
        assert_eq!(l_shape.contains_point((1, 1)), Ok(true));
        assert_eq!(l_shape.contains_point((1, 3)), Ok(true));
        assert_eq!(l_shape.contains_point((3, 3)), Ok(false)); // notch
        assert_eq!(l_shape.contains_point((2, 2)), Ok(true)); // reflex corner
        assert_eq!(l_shape.contains_point((4, 1)), Ok(true)); // edge
    }

    #[test]
    fn rectangle_inside_outside_crossing_and_touching() {
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        assert_eq!(
            square.intersects_rect(&Rect::new(1, 1, 3, 3).unwrap()),
            Ok(true) // rectangle inside polygon
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(-1, -1, 5, 5).unwrap()),
            Ok(true) // polygon inside rectangle
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(10, 10, 20, 20).unwrap()),
            Ok(false) // disjoint
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(2, -1, 6, 2).unwrap()),
            Ok(true) // crossing
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(4, 4, 8, 8).unwrap()),
            Ok(true) // touching corner
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(4, 1, 8, 3).unwrap()),
            Ok(true) // touching edge
        );
        assert_eq!(
            square.intersects_rect(&Rect::new(5, 0, 8, 4).unwrap()),
            Ok(false) // separated by one unit
        );
    }

    #[test]
    fn rectangle_in_concave_notch_is_disjoint() {
        let l_shape = polygon(&[(0, 0), (4, 0), (4, 2), (2, 2), (2, 4), (0, 4)]);
        assert_eq!(
            l_shape.intersects_rect(&Rect::new(3, 3, 4, 4).unwrap()),
            Ok(false)
        );
        assert_eq!(
            l_shape.intersects_rect(&Rect::new(1, 1, 3, 3).unwrap()),
            Ok(true)
        );
    }

    #[test]
    fn edge_crossing_rectangle_without_contained_vertices_or_corners() {
        let triangle = polygon(&[(0, 0), (10, 1), (10, -1)]);
        // Degenerate (zero-width) rectangle: only the edge-crossing test can
        // report the intersection.
        assert_eq!(
            triangle.intersects_rect(&Rect::new(4, -5, 4, 5).unwrap()),
            Ok(true)
        );
        assert_eq!(
            triangle.intersects_rect(&Rect::new(11, -5, 11, 5).unwrap()),
            Ok(false)
        );
    }

    #[test]
    fn polygon_intersection_overlap_disjoint_nested_touching() {
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        let overlapping = polygon(&[(2, 2), (6, 2), (6, 6), (2, 6)]);
        let disjoint = polygon(&[(10, 10), (14, 10), (14, 14), (10, 14)]);
        let nested = polygon(&[(1, 1), (3, 1), (3, 3), (1, 3)]);
        let touching_edge = polygon(&[(4, 0), (8, 0), (8, 4), (4, 4)]);
        let touching_corner = polygon(&[(4, 4), (8, 4), (8, 8), (4, 8)]);
        assert_eq!(square.intersects(&overlapping), Ok(true));
        assert_eq!(square.intersects(&disjoint), Ok(false));
        assert_eq!(square.intersects(&nested), Ok(true)); // no shared edge
        assert_eq!(square.intersects(&touching_edge), Ok(true));
        assert_eq!(square.intersects(&touching_corner), Ok(true));
    }

    #[test]
    fn parallel_edge_rectangle_distance() {
        let rect = Rect::new(0, 0, 4, 4).unwrap();
        let distance = edge_rect_min_squared_distance((10, 1), (10, 3), &rect).unwrap();
        assert_eq!(distance.as_i128(), Some(36)); // horizontal gap 6
        assert_eq!(distance.to_string(), "36");
    }

    #[test]
    fn diagonal_edge_rectangle_distance_is_exact_rational() {
        let rect = Rect::new(0, 0, 2, 2).unwrap();
        // x + y = 5 clears the rectangle; the closest corner (2,2) projects
        // into the segment interior, giving the exact squared distance 1/2.
        let distance = edge_rect_min_squared_distance((5, 0), (0, 5), &rect).unwrap();
        assert_eq!(distance.numerator(), 1);
        assert_eq!(distance.denominator(), 2);
        assert_eq!(distance.to_string(), "1/2");
        assert_eq!(distance.as_i128(), None);
    }

    #[test]
    fn edge_touching_or_near_rectangle_distance() {
        let rect = Rect::new(0, 0, 4, 4).unwrap();
        assert_eq!(
            edge_rect_min_squared_distance((4, 1), (4, 3), &rect).unwrap(),
            SquaredDistance::ZERO
        );
        assert_eq!(
            edge_rect_min_squared_distance((3, 3), (5, 5), &rect).unwrap(),
            SquaredDistance::ZERO // starts inside
        );
        assert_eq!(
            edge_rect_min_squared_distance((5, 1), (5, 3), &rect)
                .unwrap()
                .as_i128(),
            Some(1)
        );
    }

    #[test]
    fn polygon_to_rectangle_distance_uses_the_nearest_edge() {
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        let distance = square
            .min_squared_distance_to_rect(&Rect::new(10, 0, 12, 4).unwrap())
            .unwrap();
        assert_eq!(distance.as_i128(), Some(36));
        assert_eq!(
            square
                .min_squared_distance_to_rect(&Rect::new(1, 1, 2, 2).unwrap())
                .unwrap(),
            SquaredDistance::ZERO
        );
    }

    #[test]
    fn squared_distance_ordering_is_exact() {
        assert!(SquaredDistance::from_fraction(1, 3) < SquaredDistance::from_fraction(1, 2));
        assert!(SquaredDistance::from_fraction(1, 2) < SquaredDistance::from_integer(1));
        assert_eq!(
            SquaredDistance::from_fraction(2, 4),
            SquaredDistance::from_fraction(1, 2)
        );
        assert_eq!(SquaredDistance::from_fraction(1, 2).to_string(), "1/2");
    }

    #[test]
    fn wide_products_compare_exactly() {
        // i128::MAX * i128::MAX overflows i128 but must compare exactly.
        assert_eq!(
            cmp_products(i128::MAX, i128::MAX, i128::MAX, i128::MAX),
            Ordering::Equal
        );
        assert_eq!(cmp_products(i128::MAX, 2, i128::MAX, 3), Ordering::Less);
        assert_eq!(cmp_products(i128::MAX, i128::MAX, 1, 1), Ordering::Greater);
        assert_eq!(cmp_products(0, i128::MAX, 0, 1), Ordering::Equal);
    }

    #[test]
    fn near_max_coordinates_are_exact() {
        let a = i64::MAX - 1;
        let square = polygon(&[(a - 1, a - 1), (a, a - 1), (a, a), (a - 1, a)]);
        assert_eq!(square.abs_area2(), Ok(2)); // unit square
        assert_eq!(square.bounds(), Rect::new(a - 1, a - 1, a, a).unwrap());
        assert_eq!(square.contains_point((a, a - 1)), Ok(true)); // edge
        assert_eq!(square.contains_point((a - 1, a - 1)), Ok(true)); // corner
        assert_eq!(square.contains_point((a + 1, a - 1)), Ok(false)); // outside
    }

    #[test]
    fn huge_spans_report_overflow_instead_of_wrapping() {
        let huge = polygon(&[
            (i64::MIN, i64::MIN),
            (i64::MAX, i64::MIN),
            (i64::MAX, i64::MAX),
            (i64::MIN, i64::MAX),
        ]);
        assert_eq!(
            huge.signed_area2(),
            Err(GeometryError::PolygonCoordinateOverflow)
        );
        let diagonal = polygon(&[
            (i64::MIN, i64::MIN),
            (i64::MAX, i64::MAX),
            (i64::MAX, i64::MIN),
        ]);
        assert_eq!(
            diagonal.contains_point((i64::MIN, i64::MAX)),
            Err(GeometryError::PolygonCoordinateOverflow)
        );
    }

    #[test]
    fn degenerate_polygons_are_rejected() {
        assert_eq!(
            Polygon::new(vec![]),
            Err(GeometryError::TooFewPolygonVertices { count: 0 })
        );
        assert_eq!(
            Polygon::new(vec![(0, 0)]),
            Err(GeometryError::TooFewPolygonVertices { count: 1 })
        );
        assert_eq!(
            Polygon::new(vec![(0, 0), (1, 1)]),
            Err(GeometryError::TooFewPolygonVertices { count: 2 })
        );
        assert_eq!(
            Polygon::new(vec![(0, 0), (0, 0), (1, 1)]),
            Err(GeometryError::DuplicatePolygonVertex {
                index: 0,
                x: 0,
                y: 0
            })
        );
        // The closing edge is implicit, so repeating the first vertex is also
        // a consecutive duplicate.
        assert_eq!(
            Polygon::new(vec![(0, 0), (1, 0), (0, 0)]),
            Err(GeometryError::DuplicatePolygonVertex {
                index: 2,
                x: 0,
                y: 0
            })
        );
    }

    #[test]
    fn excessive_vertex_counts_are_rejected() {
        let points: Vec<(i64, i64)> = (0..=MAX_POLYGON_VERTICES as i64)
            .map(|index| (index, 0))
            .collect();
        assert_eq!(
            Polygon::new(points),
            Err(GeometryError::TooManyPolygonVertices {
                count: MAX_POLYGON_VERTICES + 1,
                max: MAX_POLYGON_VERTICES
            })
        );
    }

    #[test]
    fn collinear_polygon_is_structurally_valid_with_zero_area() {
        let collinear = polygon(&[(0, 0), (1, 0), (2, 0)]);
        assert_eq!(collinear.abs_area2(), Ok(0));
    }

    #[test]
    fn closed_points_repeat_the_first_vertex() {
        let triangle = polygon(&[(0, 0), (2, 0), (0, 2)]);
        assert_eq!(
            triangle.closed_points().collect::<Vec<_>>(),
            vec![(0, 0), (2, 0), (0, 2), (0, 0)]
        );
        assert_eq!(triangle.edges().count(), 3);
        assert_eq!(triangle.vertex_count(), 3);
        assert_eq!(triangle.points().len(), 3);
    }
}
