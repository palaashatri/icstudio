//! Exact overlap area between a polygon and an axis-aligned rectangle.
//!
//! The polygon is clipped against the rectangle with Sutherland-Hodgman. The
//! clip boundaries are axis-aligned lines, so every produced vertex is a
//! rational number; vertices are kept as exact reduced fractions and the area
//! of the clipped polygon is the exact shoelace sum. The value is converted to
//! `f64` only once, for the capacitance product.
//!
//! Bounded: rational intermediates use checked 128-bit arithmetic and an
//! overflow is reported as a [`PexError`] instead of wrapping. Sutherland-
//! Hodgman assumes a simple subject polygon, so for a self-intersecting input
//! the clipped area follows the vertex sequence rather than the even-odd fill
//! rule (a documented approximation; the layout model allows such polygons).

use std::cmp::Ordering;

use icstudio_geometry::Polygon;
use icstudio_project::Rect;

use crate::PexError;

/// Exact rational number as a reduced fraction with a positive denominator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fraction {
    numerator: i128,
    denominator: i128,
}

impl Fraction {
    pub(crate) const ZERO: Fraction = Fraction {
        numerator: 0,
        denominator: 1,
    };

    pub(crate) fn from_i64(value: i64) -> Self {
        Fraction {
            numerator: i128::from(value),
            denominator: 1,
        }
    }

    pub(crate) fn new(numerator: i128, denominator: i128) -> Result<Self, PexError> {
        if denominator == 0 {
            return Err(PexError("overlap clipping divided by zero".to_string()));
        }
        let (numerator, denominator) = if denominator < 0 {
            (
                numerator.checked_neg().ok_or_else(overflow)?,
                denominator.checked_neg().ok_or_else(overflow)?,
            )
        } else {
            (numerator, denominator)
        };
        let divisor = gcd(numerator.unsigned_abs(), denominator.unsigned_abs()) as i128;
        Ok(Fraction {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }

    pub(crate) fn is_zero(self) -> bool {
        self.numerator == 0
    }

    /// Lossy floating-point view; the exact value is the fraction itself.
    pub(crate) fn to_f64(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }

    pub(crate) fn add(self, other: Self) -> Result<Self, PexError> {
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .and_then(|left| {
                other
                    .numerator
                    .checked_mul(self.denominator)
                    .and_then(|right| left.checked_add(right))
            })
            .ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        Self::new(numerator, denominator)
    }

    fn sub(self, other: Self) -> Result<Self, PexError> {
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .and_then(|left| {
                other
                    .numerator
                    .checked_mul(self.denominator)
                    .and_then(|right| left.checked_sub(right))
            })
            .ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        Self::new(numerator, denominator)
    }

    fn mul(self, other: Self) -> Result<Self, PexError> {
        let numerator = self
            .numerator
            .checked_mul(other.numerator)
            .ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        Self::new(numerator, denominator)
    }

    fn div(self, other: Self) -> Result<Self, PexError> {
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.numerator)
            .ok_or_else(overflow)?;
        Self::new(numerator, denominator)
    }

    fn cmp(self, other: Self) -> Result<Ordering, PexError> {
        // Both denominators are positive, so cross products keep the sign.
        let left = self
            .numerator
            .checked_mul(other.denominator)
            .ok_or_else(overflow)?;
        let right = other
            .numerator
            .checked_mul(self.denominator)
            .ok_or_else(overflow)?;
        Ok(left.cmp(&right))
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

fn overflow() -> PexError {
    PexError("overlap clipping overflowed 128-bit rational intermediates".to_string())
}

/// Exact twice-area (shoelace sum) of `polygon` clipped to `rect`, in
/// database-unit squares. The geometric area is half its absolute value.
pub(crate) fn clipped_area2(polygon: &Polygon, rect: Rect) -> Result<Fraction, PexError> {
    let mut points: Vec<Point> = polygon
        .points()
        .iter()
        .map(|&(x, y)| (Fraction::from_i64(x), Fraction::from_i64(y)))
        .collect();
    points = clip(points, Axis::X, Fraction::from_i64(rect.min_x), true)?;
    points = clip(points, Axis::X, Fraction::from_i64(rect.max_x), false)?;
    points = clip(points, Axis::Y, Fraction::from_i64(rect.min_y), true)?;
    points = clip(points, Axis::Y, Fraction::from_i64(rect.max_y), false)?;
    shoelace(&points)
}

/// One exact rational vertex.
type Point = (Fraction, Fraction);

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn coordinate(self, point: Point) -> Fraction {
        match self {
            Axis::X => point.0,
            Axis::Y => point.1,
        }
    }

    fn set(self, point: &mut Point, value: Fraction) {
        match self {
            Axis::X => point.0 = value,
            Axis::Y => point.1 = value,
        }
    }
}

/// One Sutherland-Hodgman pass keeping the half-plane
/// `coordinate >= bound` (or `<= bound` when `keep_greater` is false).
fn clip(
    points: Vec<Point>,
    axis: Axis,
    bound: Fraction,
    keep_greater: bool,
) -> Result<Vec<Point>, PexError> {
    if points.is_empty() {
        return Ok(points);
    }
    let inside = |point: Point| -> Result<bool, PexError> {
        let ordering = axis.coordinate(point).cmp(bound)?;
        Ok(if keep_greater {
            ordering != Ordering::Less
        } else {
            ordering != Ordering::Greater
        })
    };
    let mut out = Vec::with_capacity(points.len() + 1);
    let mut previous = *points.last().expect("non-empty points");
    let mut previous_inside = inside(previous)?;
    for &current in &points {
        let current_inside = inside(current)?;
        if current_inside {
            if !previous_inside {
                out.push(intersection(previous, current, axis, bound)?);
            }
            out.push(current);
        } else if previous_inside {
            out.push(intersection(previous, current, axis, bound)?);
        }
        previous = current;
        previous_inside = current_inside;
    }
    Ok(out)
}

/// Intersection of the segment `a`-`b` with the clip line, given that the
/// endpoints are on opposite sides (so the segment is not parallel to it).
fn intersection(a: Point, b: Point, axis: Axis, bound: Fraction) -> Result<Point, PexError> {
    let a_value = axis.coordinate(a);
    let b_value = axis.coordinate(b);
    // t = (bound - a) / (b - a); the point is a + t * (b - a).
    let t = bound.sub(a_value)?.div(b_value.sub(a_value)?)?;
    let mut point = (
        a.0.add(b.0.sub(a.0)?.mul(t)?)?,
        a.1.add(b.1.sub(a.1)?.mul(t)?)?,
    );
    // The clipped coordinate is exactly the boundary.
    axis.set(&mut point, bound);
    Ok(point)
}

/// Shoelace sum of a vertex sequence: twice the signed enclosed area.
fn shoelace(points: &[Point]) -> Result<Fraction, PexError> {
    if points.len() < 3 {
        return Ok(Fraction::ZERO);
    }
    let mut sum = Fraction::ZERO;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let term = a.0.mul(b.1)?.sub(b.0.mul(a.1)?)?;
        sum = sum.add(term)?;
    }
    Ok(sum)
}

/// One exact rational vertex.
pub(crate) type RationalPoint = (Fraction, Fraction);

/// Exact twice-area of the intersection of a polygon and a convex polygon.
///
/// `subject` is clipped against every edge half-plane of `clip` with
/// Sutherland-Hodgman (all vertices stay exact reduced fractions) and the
/// result is measured by the shoelace formula. The subject may be any simple
/// polygon; `clip` must be convex (the path kernel emits convex quads and
/// squares). A self-intersecting subject follows its vertex sequence, exactly
/// like [`clipped_area2`].
pub(crate) fn convex_intersection_area2(
    subject: &[RationalPoint],
    clip: &[RationalPoint],
) -> Result<Fraction, PexError> {
    if subject.len() < 3 || clip.len() < 3 {
        return Ok(Fraction::ZERO);
    }
    // Orient the clip polygon counter-clockwise so "inside" is the left
    // half-plane of every directed edge.
    let mut clip_points = clip.to_vec();
    let mut signed = Fraction::ZERO;
    for index in 0..clip_points.len() {
        let a = clip_points[index];
        let b = clip_points[(index + 1) % clip_points.len()];
        signed = signed.add(a.0.mul(b.1)?.sub(b.0.mul(a.1)?)?)?;
    }
    if signed.cmp(Fraction::ZERO)? == Ordering::Less {
        clip_points.reverse();
    }
    let mut points = subject.to_vec();
    for index in 0..clip_points.len() {
        if points.is_empty() {
            break;
        }
        let a = clip_points[index];
        let b = clip_points[(index + 1) % clip_points.len()];
        points = clip_left(points, a, b)?;
    }
    let mut sum = Fraction::ZERO;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        sum = sum.add(a.0.mul(b.1)?.sub(b.0.mul(a.1)?)?)?;
    }
    Ok(sum)
}

/// Exact absolute value.
pub(crate) fn abs(value: Fraction) -> Result<Fraction, PexError> {
    if value.cmp(Fraction::ZERO)? == Ordering::Less {
        Fraction::ZERO.sub(value)
    } else {
        Ok(value)
    }
}

/// Twice the signed area of the triangle `origin, a, b`.
fn cross(origin: RationalPoint, a: RationalPoint, b: RationalPoint) -> Result<Fraction, PexError> {
    a.0.sub(origin.0)?
        .mul(b.1.sub(origin.1)?)?
        .sub(a.1.sub(origin.1)?.mul(b.0.sub(origin.0)?)?)
}

/// One Sutherland-Hodgman pass keeping the left half-plane of `a -> b`.
fn clip_left(
    points: Vec<RationalPoint>,
    a: RationalPoint,
    b: RationalPoint,
) -> Result<Vec<RationalPoint>, PexError> {
    let mut out = Vec::with_capacity(points.len() + 1);
    let mut previous = *points.last().expect("non-empty");
    let mut previous_side = cross(a, b, previous)?;
    let mut previous_inside = previous_side.cmp(Fraction::ZERO)? != Ordering::Less;
    for &current in &points {
        let current_side = cross(a, b, current)?;
        let current_inside = current_side.cmp(Fraction::ZERO)? != Ordering::Less;
        if current_inside {
            if !previous_inside {
                out.push(line_intersection(
                    previous,
                    current,
                    previous_side,
                    current_side,
                )?);
            }
            out.push(current);
        } else if previous_inside {
            out.push(line_intersection(
                previous,
                current,
                previous_side,
                current_side,
            )?);
        }
        previous = current;
        previous_side = current_side;
        previous_inside = current_inside;
    }
    Ok(out)
}

/// Intersection of the segment `u`-`v` with a line, given the signed cross
/// products `side_u`, `side_v` of the endpoints against that line.
fn line_intersection(
    u: RationalPoint,
    v: RationalPoint,
    side_u: Fraction,
    side_v: Fraction,
) -> Result<RationalPoint, PexError> {
    // The side is affine along the segment: t = side_u / (side_u - side_v).
    let t = side_u.div(side_u.sub(side_v)?)?;
    Ok((
        u.0.add(v.0.sub(u.0)?.mul(t)?)?,
        u.1.add(v.1.sub(u.1)?.mul(t)?)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(points: &[(i64, i64)]) -> Polygon {
        Polygon::new(points.to_vec()).expect("valid polygon")
    }

    fn area(polygon: &Polygon, rect: Rect) -> f64 {
        clipped_area2(polygon, rect)
            .expect("exact area")
            .to_f64()
            .abs()
            / 2.0
    }

    #[test]
    fn rectangle_polygon_clipped_by_a_rectangle() {
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        assert_eq!(area(&square, Rect::new(0, 0, 2, 4).unwrap()), 8.0);
        assert_eq!(area(&square, Rect::new(1, 1, 3, 3).unwrap()), 4.0);
        assert_eq!(area(&square, Rect::new(-5, -5, 10, 10).unwrap()), 16.0);
        assert_eq!(area(&square, Rect::new(10, 10, 20, 20).unwrap()), 0.0);
    }

    #[test]
    fn diagonal_edge_clipped_at_a_rational_point() {
        // Triangle x + y <= 6 clipped by [2,4] x [2,4]: the result is the
        // right triangle with legs 2, area 2.
        let triangle = polygon(&[(0, 0), (6, 0), (0, 6)]);
        assert_eq!(area(&triangle, Rect::new(2, 2, 4, 4).unwrap()), 2.0);
    }

    #[test]
    fn rational_clip_vertices_stay_exact() {
        // Triangle 3x + 5y <= 15 clipped by [0,4] x [0,2]: the slanted edge
        // meets y = 2 at x = 5/3 and x = 4 at y = 3/5, so the exact area is
        // 191/30 and the shoelace sum is 191/15.
        let triangle = polygon(&[(0, 0), (5, 0), (0, 3)]);
        let sum = clipped_area2(&triangle, Rect::new(0, 0, 4, 2).unwrap()).unwrap();
        assert_eq!(sum.numerator, 191);
        assert_eq!(sum.denominator, 15);
    }

    #[test]
    fn half_open_clip_is_exact() {
        // Triangle (0,0),(3,0),(0,3) inside [1,3] x [0,2]: the clip removes
        // x < 1 and y > 2, leaving area 2 exactly.
        let triangle = polygon(&[(0, 0), (3, 0), (0, 3)]);
        assert_eq!(area(&triangle, Rect::new(1, 0, 3, 2).unwrap()), 2.0);
    }

    #[test]
    fn fractions_reduce_and_compare_exactly() {
        assert_eq!(Fraction::new(2, 4).unwrap(), Fraction::new(1, 2).unwrap());
        assert_eq!(Fraction::new(-1, -2).unwrap(), Fraction::new(1, 2).unwrap());
        assert_eq!(
            Fraction::new(1, 3)
                .unwrap()
                .cmp(Fraction::new(1, 2).unwrap()),
            Ok(Ordering::Less)
        );
        assert_eq!(Fraction::new(1, 2).unwrap().to_f64(), 0.5);
    }

    #[test]
    fn zero_denominator_is_rejected() {
        assert!(Fraction::new(1, 0).is_err());
        assert!(
            Fraction::new(1, 0)
                .unwrap_err()
                .0
                .contains("divided by zero")
        );
    }
}
