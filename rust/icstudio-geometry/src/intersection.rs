//! Exact polygon-polygon intersection area.
//!
//! [`intersection_area`] computes the exact area of the intersection of two
//! [`Polygon`]s under the even-odd fill rule (the rule used by
//! [`Polygon::contains_point`]) by a y-sweep trapezoidal decomposition:
//!
//! 1. Every vertex y-coordinate of either polygon is a slab boundary. No
//!    vertex lies strictly inside a slab, so every non-horizontal edge either
//!    spans a slab completely or misses it, and the x-coordinate where an edge
//!    crosses the horizontal line at height `y` is an affine function of `y`.
//! 2. Every height where two such affine crossings coincide is added as an
//!    extra boundary. In each resulting sub-slab the sorted order of all
//!    crossings is fixed.
//! 3. At a fixed height a polygon's cross-section is the union of intervals
//!    formed by pairing sorted crossings under the even-odd rule. On a
//!    sub-slab the length `L(y)` of the intersection of the two polygons'
//!    cross-sections is linear in `y`, so the exact sub-slab area is the exact
//!    integral of a linear function: the trapezoid
//!    `(y1 - y0) * (L(y0) + L(y1)) / 2`.
//! 4. All trapezoids are summed as exact rationals.
//!
//! # Supported inputs and degeneracies
//!
//! Every [`Polygon`] accepted by [`Polygon::new`] is supported:
//!
//! - Self-intersecting polygons follow the even-odd fill rule, exactly like
//!   [`Polygon::contains_point`]; they are not rejected.
//! - Shared edges, collinear edge overlaps, and vertices lying on edges are
//!   handled exactly; a shared boundary has zero area and contributes nothing.
//! - Disjoint, edge-touching, and corner-touching polygons have area exactly
//!   zero; a contained polygon contributes exactly its own even-odd area; two
//!   identical polygons return their even-odd area.
//! - Zero-area (e.g. collinear) polygons intersect in zero area.
//!
//! Exact rational intermediates use checked 128-bit arithmetic. A coordinate
//! range whose products exceed that returns
//! [`GeometryError::PolygonCoordinateOverflow`]; the function never returns a
//! silently rounded area. The sweep is polynomial in the vertex counts and is
//! intended for layout-sized polygons.

use std::cmp::Ordering;

use crate::GeometryError;
use crate::polygon::{Polygon, cmp_limbs, wide_mul};

/// Exact non-negative area in database-unit squares, stored as a reduced
/// fraction `numerator / denominator`.
///
/// Polygon intersection areas are rational in general (edges meet at rational
/// points), so both parts are kept. The representation is canonical -- the
/// denominator is positive and `gcd(numerator, denominator) == 1` -- so
/// equality is numeric equality and ordering is exact. [`ExactArea::to_f64`]
/// is a lossy view for reporting only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExactArea {
    numerator: i128,
    denominator: i128,
}

impl ExactArea {
    /// Exact zero.
    pub const ZERO: ExactArea = ExactArea {
        numerator: 0,
        denominator: 1,
    };

    fn from_rational(value: Rational) -> Self {
        debug_assert!(value.numerator >= 0 && value.denominator > 0);
        ExactArea {
            numerator: value.numerator,
            denominator: value.denominator,
        }
    }

    /// Numerator of the reduced fraction.
    pub fn numerator(&self) -> i128 {
        self.numerator
    }

    /// Denominator of the reduced fraction; always positive.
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

impl std::fmt::Display for ExactArea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.denominator == 1 {
            write!(f, "{}", self.numerator)
        } else {
            write!(f, "{}/{}", self.numerator, self.denominator)
        }
    }
}

impl Ord for ExactArea {
    fn cmp(&self, other: &Self) -> Ordering {
        // Both values are non-negative: a/b vs c/d is a*d vs c*b.
        cmp_magnitudes(
            self.numerator.unsigned_abs(),
            other.denominator as u128,
            other.numerator.unsigned_abs(),
            self.denominator as u128,
        )
    }
}

impl PartialOrd for ExactArea {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Exact area of the intersection of two polygons under the even-odd fill
/// rule.
///
/// See the [module documentation](self) for the algorithm, the supported
/// degeneracies, and the overflow contract.
pub fn intersection_area(a: &Polygon, b: &Polygon) -> Result<ExactArea, GeometryError> {
    let mut heights: Vec<i64> = a
        .points()
        .iter()
        .chain(b.points().iter())
        .map(|&(_, y)| y)
        .collect();
    heights.sort_unstable();
    heights.dedup();
    let mut total = Rational::ZERO;
    for window in heights.windows(2) {
        let (low, high) = (window[0], window[1]);
        let lines_a = spanning_crossings(a, low, high)?;
        let lines_b = spanning_crossings(b, low, high)?;
        if lines_a.is_empty() && lines_b.is_empty() {
            continue;
        }
        total = total.add(slab_area(
            &lines_a,
            &lines_b,
            Rational::from_i64(low),
            Rational::from_i64(high),
        )?)?;
    }
    Ok(ExactArea::from_rational(total))
}

/// Non-horizontal edges of `polygon` spanning the open slab `(low, high)`,
/// where `low` and `high` are consecutive vertex y-coordinates.
fn spanning_crossings(
    polygon: &Polygon,
    low: i64,
    high: i64,
) -> Result<Vec<Crossing>, GeometryError> {
    let mut lines = Vec::new();
    for (start, end) in polygon.edges() {
        if start.1.min(end.1) <= low
            && start.1.max(end.1) >= high
            && let Some(line) = Crossing::from_edge(start, end)?
        {
            lines.push(line);
        }
    }
    Ok(lines)
}

/// Exact area of the intersection of two polygons within the slab between
/// `y0` and `y1`, assuming `y0 < y1` and no vertex y lies strictly inside.
fn slab_area(
    lines_a: &[Crossing],
    lines_b: &[Crossing],
    y0: Rational,
    y1: Rational,
) -> Result<Rational, GeometryError> {
    let mut all: Vec<Crossing> = Vec::with_capacity(lines_a.len() + lines_b.len());
    all.extend_from_slice(lines_a);
    all.extend_from_slice(lines_b);

    // Split the slab where any two crossings exchange order, so the sorted
    // order is fixed inside every sub-slab.
    let mut cuts = vec![y0, y1];
    for (index, &first) in all.iter().enumerate() {
        for &second in &all[index + 1..] {
            if let Some(y) = crossing_y(first, second)?
                && y.cmp(y0) == Ordering::Greater
                && y.cmp(y1) == Ordering::Less
            {
                cuts.push(y);
            }
        }
    }
    cuts.sort_by(|left, right| left.cmp(*right));
    cuts.dedup();

    let mut area = Rational::ZERO;
    for window in cuts.windows(2) {
        let (ya, yb) = (window[0], window[1]);
        if ya == yb {
            continue;
        }
        let midpoint = ya.add(yb)?.div(Rational::TWO)?;
        let intervals_a = even_odd_intervals(&sorted_crossings(lines_a, midpoint)?);
        let intervals_b = even_odd_intervals(&sorted_crossings(lines_b, midpoint)?);
        // On this sub-slab every crossing keeps its order, so each overlapping
        // interval pair has fixed affine endpoints: accumulate the linear
        // length function at both sub-slab ends and integrate it exactly.
        let mut length_at_ya = Rational::ZERO;
        let mut length_at_yb = Rational::ZERO;
        for interval_a in &intervals_a {
            for interval_b in &intervals_b {
                let low = if interval_a.low.value.cmp(interval_b.low.value) == Ordering::Greater {
                    interval_a.low
                } else {
                    interval_b.low
                };
                let high = if interval_a.high.value.cmp(interval_b.high.value) == Ordering::Less {
                    interval_a.high
                } else {
                    interval_b.high
                };
                if low.value.cmp(high.value) == Ordering::Less {
                    length_at_ya =
                        length_at_ya.add(high.line.x_at(ya)?.sub(low.line.x_at(ya)?)?)?;
                    length_at_yb =
                        length_at_yb.add(high.line.x_at(yb)?.sub(low.line.x_at(yb)?)?)?;
                }
            }
        }
        // Trapezoid rule is exact for a linear function.
        let mean_length = length_at_ya.add(length_at_yb)?;
        area = area.add(yb.sub(ya)?.mul(mean_length)?.div(Rational::TWO)?)?;
    }
    Ok(area)
}

/// Height where two affine crossings coincide; `None` when the lines are
/// parallel (identical lines coincide everywhere and need no boundary).
fn crossing_y(first: Crossing, second: Crossing) -> Result<Option<Rational>, GeometryError> {
    let slope_difference = first.slope.sub(second.slope)?;
    if slope_difference.is_zero() {
        return Ok(None);
    }
    // slope1*y + intercept1 = slope2*y + intercept2
    Ok(Some(
        second
            .intercept
            .sub(first.intercept)?
            .div(slope_difference)?,
    ))
}

/// All crossings of `lines` at height `y`, sorted by x.
fn sorted_crossings(lines: &[Crossing], y: Rational) -> Result<Vec<Crossed>, GeometryError> {
    let mut crossed: Vec<Crossed> = Vec::with_capacity(lines.len());
    for &line in lines {
        crossed.push(Crossed {
            value: line.x_at(y)?,
            line,
        });
    }
    crossed.sort_by(|left, right| left.value.cmp(right.value));
    Ok(crossed)
}

/// Even-odd inside intervals: pair consecutive sorted crossings.
fn even_odd_intervals(crossings: &[Crossed]) -> Vec<Interval> {
    debug_assert!(
        crossings.len().is_multiple_of(2),
        "a closed polygon crosses a generic horizontal line an even number of times"
    );
    crossings
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Interval {
            low: pair[0],
            high: pair[1],
        })
        .collect()
}

/// Affine x-coordinate of one polygon edge on a horizontal line:
/// `x(y) = slope * y + intercept`.
#[derive(Debug, Clone, Copy)]
struct Crossing {
    slope: Rational,
    intercept: Rational,
}

impl Crossing {
    /// The crossing of the non-horizontal edge `a`-`b`, or `None` for a
    /// horizontal edge (which only lies on slab boundaries).
    fn from_edge(a: (i64, i64), b: (i64, i64)) -> Result<Option<Self>, GeometryError> {
        let dy = i128::from(b.1) - i128::from(a.1);
        if dy == 0 {
            return Ok(None);
        }
        let dx = i128::from(b.0) - i128::from(a.0);
        let slope = Rational::new(dx, dy)?;
        let intercept = Rational::from_i64(a.0).sub(slope.mul(Rational::from_i64(a.1))?)?;
        Ok(Some(Crossing { slope, intercept }))
    }

    fn x_at(self, y: Rational) -> Result<Rational, GeometryError> {
        self.slope.mul(y)?.add(self.intercept)
    }
}

/// A crossing evaluated at one height, with the line that produced it.
#[derive(Debug, Clone, Copy)]
struct Crossed {
    value: Rational,
    line: Crossing,
}

/// One inside interval at a fixed height, bounded by two crossings.
#[derive(Debug, Clone, Copy)]
struct Interval {
    low: Crossed,
    high: Crossed,
}

/// Exact rational number in canonical form: positive denominator and
/// `gcd(|numerator|, denominator) == 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rational {
    numerator: i128,
    denominator: i128,
}

impl Rational {
    const ZERO: Rational = Rational {
        numerator: 0,
        denominator: 1,
    };
    const TWO: Rational = Rational {
        numerator: 2,
        denominator: 1,
    };

    fn from_i64(value: i64) -> Self {
        Rational {
            numerator: i128::from(value),
            denominator: 1,
        }
    }

    fn new(numerator: i128, denominator: i128) -> Result<Self, GeometryError> {
        if denominator == 0 {
            return Err(GeometryError::PolygonCoordinateOverflow);
        }
        let (numerator, denominator) = if denominator < 0 {
            (
                numerator
                    .checked_neg()
                    .ok_or(GeometryError::PolygonCoordinateOverflow)?,
                denominator
                    .checked_neg()
                    .ok_or(GeometryError::PolygonCoordinateOverflow)?,
            )
        } else {
            (numerator, denominator)
        };
        let divisor = gcd(numerator.unsigned_abs(), denominator as u128) as i128;
        Ok(Rational {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }

    fn is_zero(self) -> bool {
        self.numerator == 0
    }

    fn add(self, other: Self) -> Result<Self, GeometryError> {
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .and_then(|left| {
                other
                    .numerator
                    .checked_mul(self.denominator)
                    .and_then(|right| left.checked_add(right))
            })
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        Self::new(numerator, denominator)
    }

    fn sub(self, other: Self) -> Result<Self, GeometryError> {
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .and_then(|left| {
                other
                    .numerator
                    .checked_mul(self.denominator)
                    .and_then(|right| left.checked_sub(right))
            })
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        Self::new(numerator, denominator)
    }

    fn mul(self, other: Self) -> Result<Self, GeometryError> {
        let numerator = self
            .numerator
            .checked_mul(other.numerator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.denominator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        Self::new(numerator, denominator)
    }

    /// Exact division. A zero divisor is an internal invariant violation (the
    /// sweep only divides by non-zero slopes and by two), reported as
    /// overflow rather than panicking.
    fn div(self, other: Self) -> Result<Self, GeometryError> {
        if other.numerator == 0 {
            return Err(GeometryError::PolygonCoordinateOverflow);
        }
        let numerator = self
            .numerator
            .checked_mul(other.denominator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        let denominator = self
            .denominator
            .checked_mul(other.numerator)
            .ok_or(GeometryError::PolygonCoordinateOverflow)?;
        Self::new(numerator, denominator)
    }

    /// Exact comparison, sign first then 256-bit cross products, so it never
    /// overflows.
    fn cmp(self, other: Self) -> Ordering {
        let left_sign = self.numerator.signum();
        let right_sign = other.numerator.signum();
        if left_sign != right_sign {
            return left_sign.cmp(&right_sign);
        }
        let magnitude = cmp_magnitudes(
            self.numerator.unsigned_abs(),
            other.denominator as u128,
            other.numerator.unsigned_abs(),
            self.denominator as u128,
        );
        if left_sign < 0 {
            magnitude.reverse()
        } else {
            magnitude
        }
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

/// Exact comparison of the non-negative products `a * b` and `c * d`: the
/// products are formed as 256-bit values, so this never overflows.
fn cmp_magnitudes(a: u128, b: u128, c: u128, d: u128) -> Ordering {
    cmp_limbs(wide_mul(a, b), wide_mul(c, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(points: &[(i64, i64)]) -> Polygon {
        Polygon::new(points.to_vec()).expect("valid polygon")
    }

    fn area(a: &Polygon, b: &Polygon) -> ExactArea {
        intersection_area(a, b).expect("exact area")
    }

    fn assert_area(numerator: i128, denominator: i128, actual: ExactArea) {
        assert_eq!(actual.numerator(), numerator);
        assert_eq!(actual.denominator(), denominator);
    }

    #[test]
    fn overlapping_squares() {
        let a = polygon(&[(0, 0), (2, 0), (2, 2), (0, 2)]);
        let b = polygon(&[(1, 1), (3, 1), (3, 3), (1, 3)]);
        assert_area(1, 1, area(&a, &b));
        // Commutative.
        assert_eq!(area(&a, &b), area(&b, &a));
    }

    #[test]
    fn triangle_and_square() {
        // x + y <= 4 inside [1,3] x [1,3]: a right triangle with legs 2.
        let triangle = polygon(&[(0, 0), (4, 0), (0, 4)]);
        let square = polygon(&[(1, 1), (3, 1), (3, 3), (1, 3)]);
        assert_area(2, 1, area(&triangle, &square));
        assert_area(2, 1, area(&square, &triangle));
    }

    #[test]
    fn triangle_and_square_rational_overlap() {
        // Triangle 3x + 5y <= 15 inside [0,4] x [0,2]: exact area 191/30.
        let triangle = polygon(&[(0, 0), (5, 0), (0, 3)]);
        let square = polygon(&[(0, 0), (4, 0), (4, 2), (0, 2)]);
        assert_area(191, 30, area(&triangle, &square));
    }

    #[test]
    fn disjoint_polygons_have_zero_area() {
        let a = polygon(&[(0, 0), (2, 0), (2, 2), (0, 2)]);
        let b = polygon(&[(10, 10), (12, 10), (12, 12), (10, 12)]);
        assert_eq!(area(&a, &b), ExactArea::ZERO);
        assert_eq!(area(&b, &a), ExactArea::ZERO);
    }

    #[test]
    fn containment_returns_the_inner_area() {
        let outer = polygon(&[(0, 0), (10, 0), (10, 10), (0, 10)]);
        let inner = polygon(&[(2, 3), (5, 3), (5, 6), (2, 6)]);
        assert_area(9, 1, area(&outer, &inner));
        assert_area(9, 1, area(&inner, &outer));
    }

    #[test]
    fn identical_polygons_return_their_area() {
        let rectangle = polygon(&[(0, 0), (3, 0), (3, 1), (0, 1)]);
        assert_area(3, 1, area(&rectangle, &rectangle));
    }

    #[test]
    fn identical_self_intersecting_polygons_use_even_odd_area() {
        // Bowtie: the even-odd fill is two triangles of area 1 each, while the
        // shoelace sum over the vertex order is zero.
        let bowtie = polygon(&[(0, 0), (2, 2), (2, 0), (0, 2)]);
        assert_area(2, 1, area(&bowtie, &bowtie));
        // A big square covering the bowtie sees the same even-odd area.
        let box_square = polygon(&[(-1, -1), (3, -1), (3, 3), (-1, 3)]);
        assert_area(2, 1, area(&bowtie, &box_square));
    }

    #[test]
    fn touching_polygons_have_zero_area() {
        let a = polygon(&[(0, 0), (2, 0), (2, 2), (0, 2)]);
        let shared_edge = polygon(&[(2, 0), (4, 0), (4, 2), (2, 2)]);
        let shared_corner = polygon(&[(2, 2), (4, 2), (4, 4), (2, 4)]);
        let partial_edge = polygon(&[(1, 2), (3, 2), (3, 4), (1, 4)]);
        assert_eq!(area(&a, &shared_edge), ExactArea::ZERO);
        assert_eq!(area(&a, &shared_corner), ExactArea::ZERO);
        assert_eq!(area(&a, &partial_edge), ExactArea::ZERO);
    }

    #[test]
    fn concave_overlaps() {
        // L shape (area 12) against a square straddling the notch: the square
        // is 4, minus the 1x1 corner inside the notch, so 3.
        let l_shape = polygon(&[(0, 0), (4, 0), (4, 2), (2, 2), (2, 4), (0, 4)]);
        let square = polygon(&[(1, 1), (3, 1), (3, 3), (1, 3)]);
        assert_area(3, 1, area(&l_shape, &square));
        // A square entirely inside the notch touches only the boundary.
        let notch = polygon(&[(2, 2), (4, 2), (4, 4), (2, 4)]);
        assert_eq!(area(&l_shape, &notch), ExactArea::ZERO);
        // Two L shapes offset by (1,1): [1,4]^2 minus (2,4]x(2,4], area 5.
        let other_l = polygon(&[(1, 1), (5, 1), (5, 3), (3, 3), (3, 5), (1, 5)]);
        assert_area(5, 1, area(&l_shape, &other_l));
    }

    #[test]
    fn rotated_and_irregular_pairs() {
        // Diamond |x-2| + |y-2| <= 2 against [1,5] x [1,2]: the length at
        // height y is 1 + y, so the area is the integral from 1 to 2, 5/2.
        let diamond = polygon(&[(0, 2), (2, 4), (4, 2), (2, 0)]);
        let square = polygon(&[(1, 1), (5, 1), (5, 2), (1, 2)]);
        assert_area(5, 2, area(&diamond, &square));
        // Two irregular triangles sharing only their start vertex: the
        // intersection is the triangle (0,0), (18/7,24/7), (24/7,18/7), with
        // exact area 18/7.
        let a = polygon(&[(0, 0), (6, 0), (0, 6)]);
        let b = polygon(&[(0, 0), (3, 4), (4, 3)]);
        assert_area(18, 7, area(&a, &b));
    }

    #[test]
    fn vertex_on_edge_is_exact() {
        // The triangle lies inside the square and touches its right edge at
        // (2, 1): area 1.
        let square = polygon(&[(0, 0), (2, 0), (2, 2), (0, 2)]);
        let triangle = polygon(&[(1, 0), (2, 1), (1, 2)]);
        assert_area(1, 1, area(&square, &triangle));
    }

    #[test]
    fn degenerate_polygons_have_zero_area() {
        let collinear = polygon(&[(0, 0), (1, 0), (2, 0)]);
        let square = polygon(&[(0, 0), (4, 0), (4, 4), (0, 4)]);
        assert_eq!(area(&collinear, &square), ExactArea::ZERO);
        assert_eq!(area(&square, &collinear), ExactArea::ZERO);
        assert_eq!(area(&collinear, &collinear), ExactArea::ZERO);
    }

    #[test]
    fn huge_coordinates_report_overflow() {
        let huge = polygon(&[
            (i64::MIN, i64::MIN),
            (i64::MAX, i64::MIN),
            (i64::MAX, i64::MAX),
            (i64::MIN, i64::MAX),
        ]);
        assert_eq!(
            intersection_area(&huge, &huge),
            Err(GeometryError::PolygonCoordinateOverflow)
        );
    }

    #[test]
    fn exact_area_is_canonical_and_ordered() {
        assert_eq!(ExactArea::ZERO.to_string(), "0");
        assert_eq!(
            ExactArea {
                numerator: 1,
                denominator: 2
            }
            .to_string(),
            "1/2"
        );
        assert_eq!(
            ExactArea::from_rational(Rational::new(2, 4).unwrap()),
            ExactArea::from_rational(Rational::new(1, 2).unwrap())
        );
        assert!(
            ExactArea {
                numerator: 1,
                denominator: 3
            } < ExactArea {
                numerator: 1,
                denominator: 2
            }
        );
        assert_eq!(
            ExactArea {
                numerator: 3,
                denominator: 1
            }
            .as_i128(),
            Some(3)
        );
        assert_eq!(
            ExactArea {
                numerator: 3,
                denominator: 2
            }
            .as_i128(),
            None
        );
    }
}
