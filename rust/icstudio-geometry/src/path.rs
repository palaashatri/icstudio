//! Exact stroked-path (polyline + width) footprint geometry.
//!
//! A GDSII `PATH` is an open polyline with a total width. This module models
//! its footprint as an exact union of convex pieces:
//!
//! - one half-width offset quad per non-degenerate segment: the segment swept
//!   perpendicular to its own direction, and
//! - one axis-aligned square of side `width` centred on every polyline vertex:
//!   the square end caps at the two endpoints and the square joints between
//!   consecutive segments.
//!
//! For an axis-aligned (Manhattan) path the union is exactly the GDSII stroked
//! footprint: the vertex squares close the joints and extend the ends, so the
//! footprint is the polyline's bounding box expanded by half a width. For a
//! diagonal segment the body quad is the exact perpendicular offset and the
//! cap is the axis-aligned square centred on the vertex (its exact integer
//! enclosure), a documented stroke convention rather than a bounding-box
//! shortcut.
//!
//! # Exactness
//!
//! Layout coordinates are integers, but the body quad of a diagonal segment
//! has vertices `endpoint + half_width * (-dy, dx) / sqrt(dx^2 + dy^2)`, which
//! are irrational unless the segment length is an integer. This module keeps
//! every operation exact in one of two ways:
//!
//! - **Predicates and squared distances** are exact for every segment, using
//!   only integer arithmetic: point containment in a body quad compares
//!   `4 * cross^2` with `width^2 * length_squared` (and the analogous
//!   projection bounds), and distances are the exact centerline distance
//!   shifted by the half width, compared against a threshold by squaring.
//! - **Measures** (area, polygon vertices, bounding extent) are exact whenever
//!   the offset is rational: axis-aligned segments, and diagonal segments whose
//!   length is an integer. The area is then the exact union area of the pieces
//!   (an exact rational y-sweep, so joint overlaps are handled, not
//!   double-counted). For a segment whose length is irrational, the area is
//!   still carried exactly as a quadratic surd `p + q*sqrt(D)` (a [`SurdSum`]),
//!   but joint overlaps between distinct segments are not subtracted because
//!   their intersection lives in a biquadratic field -- documented below.
//!
//! Nothing here is floating point except the explicitly lossy
//! [`SurdSum::to_f64`] / [`PathDistance::to_f64`] views used by electrical
//! consumers.
//!
//! # Bounded cases (documented)
//!
//! - [`PathGeometry::bounds`] returns the tightest integer rectangle that
//!   contains the footprint. It is the exact footprint bounding box for
//!   axis-aligned paths; for a diagonal segment the true extent is irrational
//!   and is enclosed by rounding outward (computed exactly with integer square
//!   roots).
//! - The exact union area is computed when every segment has an integer
//!   length. Otherwise [`PathGeometry::area`] sums the exact per-piece areas
//!   as surds and does not subtract the (biquadratic) joint overlaps.
//! - Cap squares are axis-aligned, as stated above.

use std::cmp::Ordering;

use crate::polygon::{
    SquaredDistance, cmp_limbs, edge_rect_min_squared_distance, segment_segment_squared_distance,
    wide_mul,
};
use crate::{GeometryError, Polygon, Rect};

/// One boundary edge as its two endpoints.
type Edge = ((i64, i64), (i64, i64));

/// Exact reduced fraction with a positive denominator.
///
/// The representation is canonical (`gcd(|numerator|, denominator) == 1`), so
/// equality is numeric equality and ordering is exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Fraction {
    numerator: i128,
    denominator: i128,
}

// The arithmetic is fallible and returns `Result`, so the infallible
// `std::ops` traits do not apply; the method names stay arithmetic.
#[allow(clippy::should_implement_trait)]
impl Fraction {
    /// Exact zero.
    pub const ZERO: Fraction = Fraction {
        numerator: 0,
        denominator: 1,
    };
    /// Exact one.
    pub const ONE: Fraction = Fraction {
        numerator: 1,
        denominator: 1,
    };
    /// Exact two.
    pub const TWO: Fraction = Fraction {
        numerator: 2,
        denominator: 1,
    };

    /// Reduce `numerator / denominator`. A zero denominator is rejected.
    pub fn new(numerator: i128, denominator: i128) -> Result<Self, GeometryError> {
        if denominator == 0 {
            return Err(GeometryError::ZeroDenominator);
        }
        let (numerator, denominator) = if denominator < 0 {
            (
                numerator.checked_neg().ok_or_else(overflow)?,
                denominator.checked_neg().ok_or_else(overflow)?,
            )
        } else {
            (numerator, denominator)
        };
        let divisor = gcd(numerator.unsigned_abs(), denominator as u128) as i128;
        Ok(Fraction {
            numerator: numerator / divisor,
            denominator: denominator / divisor,
        })
    }

    /// One exact integer.
    pub fn from_integer(value: i64) -> Self {
        Fraction {
            numerator: i128::from(value),
            denominator: 1,
        }
    }

    /// One exact integer from an `i128`.
    pub fn from_i128(value: i128) -> Self {
        Fraction {
            numerator: value,
            denominator: 1,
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

    pub fn is_negative(&self) -> bool {
        self.numerator < 0
    }

    pub fn negate(self) -> Result<Self, GeometryError> {
        Ok(Fraction {
            numerator: self.numerator.checked_neg().ok_or_else(overflow)?,
            denominator: self.denominator,
        })
    }

    pub fn add(self, other: Self) -> Result<Self, GeometryError> {
        let divisor = gcd(self.denominator as u128, other.denominator as u128) as i128;
        let left = self.denominator / divisor;
        let right = other.denominator / divisor;
        let numerator = self
            .numerator
            .checked_mul(right)
            .and_then(|first| {
                other
                    .numerator
                    .checked_mul(left)
                    .and_then(|second| first.checked_add(second))
            })
            .ok_or_else(overflow)?;
        let denominator = self.denominator.checked_mul(right).ok_or_else(overflow)?;
        Fraction::new(numerator, denominator)
    }

    pub fn sub(self, other: Self) -> Result<Self, GeometryError> {
        self.add(other.negate()?)
    }

    pub fn mul(self, other: Self) -> Result<Self, GeometryError> {
        // Cancel cross factors first so the products stay small.
        let left = gcd(self.numerator.unsigned_abs(), other.denominator as u128) as i128;
        let right = gcd(other.numerator.unsigned_abs(), self.denominator as u128) as i128;
        let numerator = (self.numerator / left)
            .checked_mul(other.numerator / right)
            .ok_or_else(overflow)?;
        let denominator = (self.denominator / right)
            .checked_mul(other.denominator / left)
            .ok_or_else(overflow)?;
        Ok(Fraction {
            numerator,
            denominator,
        })
    }

    pub fn div(self, other: Self) -> Result<Self, GeometryError> {
        if other.numerator == 0 {
            return Err(GeometryError::ZeroDenominator);
        }
        // Normalize the divisor's sign so the result stays canonical.
        let (numerator, denominator) = if other.numerator < 0 {
            (
                other.denominator.checked_neg().ok_or_else(overflow)?,
                other.numerator.checked_neg().ok_or_else(overflow)?,
            )
        } else {
            (other.denominator, other.numerator)
        };
        self.mul(Fraction {
            numerator,
            denominator,
        })
    }

    fn cmp_exact(self, other: Self) -> Ordering {
        // Both denominators are positive: compare a*d with c*b via 256-bit
        // products, so the comparison never overflows.
        let left = wide_mul(self.numerator.unsigned_abs(), other.denominator as u128);
        let right = wide_mul(other.numerator.unsigned_abs(), self.denominator as u128);
        let magnitude = cmp_limbs(left, right);
        let left_sign = self.numerator.signum();
        let right_sign = other.numerator.signum();
        if left_sign != right_sign {
            left_sign.cmp(&right_sign)
        } else if left_sign < 0 {
            magnitude.reverse()
        } else {
            magnitude
        }
    }

    /// Largest integer not above the value (saturating at the `i64` range).
    pub fn floor(&self) -> i64 {
        let quotient = self.numerator / self.denominator;
        let remainder = self.numerator % self.denominator;
        let value = if remainder < 0 {
            quotient - 1
        } else {
            quotient
        };
        i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
    }

    /// Smallest integer not below the value (saturating at the `i64` range).
    pub fn ceil(&self) -> i64 {
        let quotient = self.numerator / self.denominator;
        let remainder = self.numerator % self.denominator;
        let value = if remainder > 0 {
            quotient + 1
        } else {
            quotient
        };
        i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
    }

    /// Lossy floating-point view for display only; never authoritative.
    pub fn to_f64(&self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
}

impl Ord for Fraction {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_exact(*other)
    }
}

impl PartialOrd for Fraction {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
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

fn overflow() -> GeometryError {
    GeometryError::PolygonCoordinateOverflow
}

/// Exact number `rational + radical * sqrt(radicand)`.
///
/// A radicand that is a perfect square is folded into the rational part, so a
/// purely rational value always has radicand 1. Distinct non-square radicands
/// are kept as separate terms by [`SurdSum`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surd {
    rational: Fraction,
    radical: Fraction,
    radicand: u128,
}

impl Surd {
    /// One exact rational.
    pub fn rational(value: Fraction) -> Self {
        Surd {
            rational: value,
            radical: Fraction::ZERO,
            radicand: 1,
        }
    }

    /// The exact square root of a non-negative integer.
    pub fn sqrt(value: u128) -> Surd {
        let root = value.isqrt();
        if root * root == value {
            Surd::rational(Fraction::from_i128(root as i128))
        } else {
            Surd {
                rational: Fraction::ZERO,
                radical: Fraction::ONE,
                radicand: value,
            }
        }
    }

    /// `coefficient * sqrt(radicand)`, with perfect-square radicands folded
    /// into the rational part.
    pub fn radical(coefficient: Fraction, radicand: u128) -> Result<Surd, GeometryError> {
        let root = radicand.isqrt();
        if root * root == radicand {
            let root = i128::try_from(root).map_err(|_| overflow())?;
            return Ok(Surd::rational(coefficient.mul(Fraction::from_i128(root))?));
        }
        Ok(Surd {
            rational: Fraction::ZERO,
            radical: coefficient,
            radicand,
        })
    }

    pub fn rational_value(&self) -> Fraction {
        self.rational
    }

    pub fn radical_coefficient(&self) -> Fraction {
        self.radical
    }

    pub fn radicand(&self) -> u128 {
        self.radicand
    }

    pub fn is_zero(&self) -> bool {
        self.rational.is_zero() && (self.radical.is_zero() || self.radicand == 0)
    }

    pub fn is_rational(&self) -> bool {
        self.radical.is_zero() || self.radicand == 1
    }

    /// Add two surds of the same field (equal radicand after reduction).
    fn add(self, other: Self) -> Result<Self, GeometryError> {
        debug_assert_eq!(self.radicand, other.radicand, "surds must share a field");
        Ok(Surd {
            rational: self.rational.add(other.rational)?,
            radical: self.radical.add(other.radical)?,
            radicand: self.radicand,
        })
    }

    /// Lossy floating-point view for display and electrical consumers only.
    pub fn to_f64(&self) -> f64 {
        self.rational.to_f64() + self.radical.to_f64() * (self.radicand as f64).sqrt()
    }
}

impl std::fmt::Display for Surd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_rational() {
            write!(f, "{}", self.rational.to_f64())
        } else {
            write!(
                f,
                "{} + {}*sqrt({})",
                self.rational.to_f64(),
                self.radical.to_f64(),
                self.radicand
            )
        }
    }
}

/// Exact sum of [`Surd`] terms with pairwise distinct radicands.
///
/// Used for path footprint areas and centerline lengths. All terms produced by
/// this module are non-negative, so [`SurdSum::is_zero`] is exact even though
/// terms with different radicands are never merged.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SurdSum {
    terms: Vec<Surd>,
}

impl SurdSum {
    /// One rational value.
    pub fn from_fraction(value: Fraction) -> Self {
        let mut sum = SurdSum::default();
        sum.terms.push(Surd::rational(value));
        sum
    }

    /// Add `term`, combining it with an equal-radicand term when present.
    pub fn add_term(&mut self, term: Surd) -> Result<(), GeometryError> {
        if term.is_zero() {
            return Ok(());
        }
        for existing in &mut self.terms {
            if existing.radicand == term.radicand {
                *existing = existing.add(term)?;
                return Ok(());
            }
        }
        self.terms.push(term);
        Ok(())
    }

    pub fn terms(&self) -> &[Surd] {
        &self.terms
    }

    pub fn is_zero(&self) -> bool {
        self.terms.iter().all(Surd::is_zero)
    }

    pub fn is_rational(&self) -> bool {
        self.terms.iter().all(Surd::is_rational)
    }

    /// The exact value when it is rational, otherwise `None`.
    pub fn as_fraction(&self) -> Option<Fraction> {
        let mut total = Fraction::ZERO;
        for term in &self.terms {
            if !term.is_rational() {
                return None;
            }
            total = total.add(term.rational).ok()?;
        }
        Some(total)
    }

    /// Lossy floating-point view for display and electrical consumers only.
    pub fn to_f64(&self) -> f64 {
        self.terms.iter().map(Surd::to_f64).sum()
    }
}

impl std::fmt::Display for SurdSum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.terms.is_empty() {
            return write!(f, "0");
        }
        for (index, term) in self.terms.iter().enumerate() {
            if index > 0 {
                write!(f, " + ")?;
            }
            write!(f, "{term}")?;
        }
        Ok(())
    }
}

/// One exact distance term of a [`PathDistance`].
#[derive(Debug, Clone, Copy)]
enum DistanceTerm {
    /// `sqrt(squared) - half_width`, clamped at zero, where `half_width =
    /// two_half_width / 2`.
    Body {
        squared: SquaredDistance,
        two_half_width: u128,
    },
    /// Exact rational squared distance of an axis-aligned cap square.
    Cap(SquaredDistance),
}

/// Exact distance from a path footprint to a target shape.
///
/// The footprint distance is the minimum over the exact convex pieces: a body
/// term is `sqrt(centerline_squared_distance) - half_width` (clamped at zero)
/// and a cap term is an exact rational squared distance. Comparisons against a
/// threshold are exact; [`PathDistance::to_f64`] is a lossy view.
#[derive(Debug, Clone)]
pub struct PathDistance {
    terms: Vec<DistanceTerm>,
}

impl PathDistance {
    fn from_terms(terms: Vec<DistanceTerm>) -> Self {
        PathDistance { terms }
    }

    /// Whether the footprint touches the target (distance exactly zero).
    pub fn is_zero(&self) -> Result<bool, GeometryError> {
        for term in &self.terms {
            let zero = match term {
                DistanceTerm::Body {
                    squared,
                    two_half_width,
                } => {
                    // sqrt(S) <= h  <=>  4n <= two_h^2 * d
                    four_times_cmp(squared.numerator(), squared.denominator(), *two_half_width)?
                        != Ordering::Greater
                }
                DistanceTerm::Cap(squared) => squared.is_zero(),
            };
            if zero {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Exact `footprint_distance < value`.
    ///
    /// For `value <= 0` this is always false: a distance is never negative.
    pub fn closer_than(&self, value: i64) -> Result<bool, GeometryError> {
        if value <= 0 {
            return Ok(false);
        }
        for term in &self.terms {
            let closer = match term {
                DistanceTerm::Body {
                    squared,
                    two_half_width,
                } => {
                    // sqrt(S) - h < v  <=>  S < (v + h)^2  <=>
                    // 4n < (2v + two_h)^2 * d.
                    let threshold = 2 * (value as u128) + *two_half_width;
                    four_times_cmp(squared.numerator(), squared.denominator(), threshold)?
                        == Ordering::Less
                }
                DistanceTerm::Cap(squared) => {
                    let value = (value as u128) * (value as u128);
                    let left = wide_mul(squared.numerator().unsigned_abs(), 1);
                    let right = wide_mul(value, squared.denominator() as u128);
                    cmp_limbs(left, right) == Ordering::Less
                }
            };
            if closer {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Lossy floating-point view for display and electrical consumers only.
    pub fn to_f64(&self) -> f64 {
        self.terms
            .iter()
            .map(|term| match term {
                DistanceTerm::Body {
                    squared,
                    two_half_width,
                } => (squared.to_f64().sqrt() - (*two_half_width as f64) / 2.0).max(0.0),
                DistanceTerm::Cap(squared) => squared.to_f64().sqrt(),
            })
            .fold(f64::INFINITY, f64::min)
            .min(f64::MAX)
    }
}

/// Exact comparison `4 * numerator / denominator` against `threshold^2`.
fn four_times_cmp(
    numerator: i128,
    denominator: i128,
    threshold: u128,
) -> Result<Ordering, GeometryError> {
    debug_assert!(numerator >= 0 && denominator > 0);
    let left = wide_mul(numerator.unsigned_abs(), 4);
    let threshold_squared = wide_mul(threshold, threshold);
    let right = mul_wide_by_u128(threshold_squared, denominator as u128)?;
    Ok(cmp_wide6([left[0], left[1], left[2], left[3], 0, 0], right))
}

/// Exact comparison of two six-limb little-endian unsigned values.
fn cmp_wide6(a: [u64; 6], b: [u64; 6]) -> Ordering {
    for index in (0..6).rev() {
        match a[index].cmp(&b[index]) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

/// Multiply a 256-bit value by a 128-bit value, giving a 384-bit value as six
/// base-2^64 limbs (least significant first).
fn mul_wide_by_u128(value: [u64; 4], factor: u128) -> Result<[u64; 6], GeometryError> {
    let factor_limbs = [factor as u64, (factor >> 64) as u64];
    let mut out = [0u64; 6];
    for (i, &limb) in value.iter().enumerate() {
        let mut carry: u128 = 0;
        for (j, &factor_limb) in factor_limbs.iter().enumerate() {
            let position = i + j;
            if position >= 6 {
                if limb != 0 && factor_limb != 0 {
                    return Err(overflow());
                }
                continue;
            }
            let product = (limb as u128) * (factor_limb as u128) + (out[position] as u128) + carry;
            out[position] = product as u64;
            carry = product >> 64;
        }
        let mut position = i + 2;
        while carry != 0 {
            if position >= 6 {
                return Err(overflow());
            }
            let sum = (out[position] as u128) + carry;
            out[position] = sum as u64;
            carry = sum >> 64;
            position += 1;
        }
    }
    Ok(out)
}

/// The exact length of one segment: `sqrt(dx^2 + dy^2)` as a surd.
fn segment_length_squared(start: (i64, i64), end: (i64, i64)) -> Result<u128, GeometryError> {
    let dx = (i128::from(end.0) - i128::from(start.0)).unsigned_abs();
    let dy = (i128::from(end.1) - i128::from(start.1)).unsigned_abs();
    dx.checked_mul(dx)
        .and_then(|x| dy.checked_mul(dy).and_then(|y| x.checked_add(y)))
        .ok_or_else(overflow)
}

/// One stroked segment body: the half-width offset quad of `start`-`end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathSegment {
    start: (i64, i64),
    end: (i64, i64),
    width: i64,
}

impl PathSegment {
    pub fn new(start: (i64, i64), end: (i64, i64), width: i64) -> Result<Self, GeometryError> {
        if start == end {
            return Err(GeometryError::DegeneratePathSegment);
        }
        if width < 0 {
            return Err(GeometryError::NegativePathWidth { width });
        }
        Ok(PathSegment { start, end, width })
    }

    pub fn start(&self) -> (i64, i64) {
        self.start
    }

    pub fn end(&self) -> (i64, i64) {
        self.end
    }

    pub fn width(&self) -> i64 {
        self.width
    }

    /// `|end - start|^2`, exact.
    pub fn length_squared(&self) -> Result<u128, GeometryError> {
        segment_length_squared(self.start, self.end)
    }

    /// Exact segment length as a surd.
    pub fn length(&self) -> Result<Surd, GeometryError> {
        Ok(Surd::sqrt(self.length_squared()?))
    }

    /// Exact quad area `width * length`.
    pub fn area(&self) -> Result<Surd, GeometryError> {
        Surd::radical(Fraction::from_integer(self.width), self.length_squared()?)
    }

    /// Whether the perpendicular offset is rational, i.e. the segment length
    /// is an integer.
    pub fn has_rational_offset(&self) -> bool {
        match self.length_squared() {
            Ok(length) => {
                let root = length.isqrt();
                root * root == length
            }
            Err(_) => false,
        }
    }

    /// Exact quad vertices (in segment order) when the offset is rational.
    ///
    /// The quad is the plain perpendicular offset: `start + h*n`,
    /// `end + h*n`, `end - h*n`, `start - h*n` with `n = (-dy, dx)/|d|` the
    /// left normal. End caps are separate axis-aligned squares.
    pub fn rational_vertices(&self) -> Option<Vec<(Fraction, Fraction)>> {
        let length = self.length_squared().ok()?;
        let root = length.isqrt();
        if root * root != length || root == 0 {
            return None;
        }
        let root = root as i128;
        let dx = i128::from(self.end.0) - i128::from(self.start.0);
        let dy = i128::from(self.end.1) - i128::from(self.start.1);
        let width = i128::from(self.width);
        let denominator = 2 * root;
        // h*n = width*(-dy,dx)/(2|d|).
        let nx = Fraction::new(width.checked_mul(-dy)?, denominator).ok()?;
        let ny = Fraction::new(width.checked_mul(dx)?, denominator).ok()?;
        let corner = |x: i64, y: i64, sign: i32| -> Option<(Fraction, Fraction)> {
            let signed = |value: Fraction, sign: i32| -> Option<Fraction> {
                if sign < 0 {
                    value.negate().ok()
                } else {
                    Some(value)
                }
            };
            Some((
                Fraction::from_integer(x).add(signed(nx, sign)?).ok()?,
                Fraction::from_integer(y).add(signed(ny, sign)?).ok()?,
            ))
        };
        Some(vec![
            corner(self.start.0, self.start.1, 1)?,
            corner(self.end.0, self.end.1, 1)?,
            corner(self.end.0, self.end.1, -1)?,
            corner(self.start.0, self.start.1, -1)?,
        ])
    }

    /// Exact closed-set containment in the body quad.
    pub fn contains_point(&self, point: (i64, i64)) -> Result<bool, GeometryError> {
        let dx = i128::from(self.end.0) - i128::from(self.start.0);
        let dy = i128::from(self.end.1) - i128::from(self.start.1);
        let length = self.length_squared()?;
        let qx = i128::from(point.0) - i128::from(self.start.0);
        let qy = i128::from(point.1) - i128::from(self.start.1);
        let cross = dx
            .checked_mul(qy)
            .and_then(|first| {
                dy.checked_mul(qx)
                    .and_then(|second| first.checked_sub(second))
            })
            .ok_or_else(overflow)?;
        let dot = dx
            .checked_mul(qx)
            .and_then(|first| {
                dy.checked_mul(qy)
                    .and_then(|second| first.checked_add(second))
            })
            .ok_or_else(overflow)?;
        let width = self.width as u128;
        // |cross| <= h*|d|  <=>  4*cross^2 <= width^2 * |d|^2
        if !quarter_square_at_most(cross, width, length)? {
            return Ok(false);
        }
        // -h*|d| <= dot <= |d|^2 + h*|d|
        if dot < 0 && !quarter_square_at_most(dot, width, length)? {
            return Ok(false);
        }
        if dot > 0 {
            let dot = dot as u128;
            if dot > length {
                let beyond = dot - length;
                // beyond <= dot <= i128::MAX.
                if !quarter_square_at_most(beyond as i128, width, length)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Exact squared distance from the segment centerline to `rect`.
    pub fn min_squared_distance_to_rect(
        &self,
        rect: &Rect,
    ) -> Result<SquaredDistance, GeometryError> {
        edge_rect_min_squared_distance(self.start, self.end, rect)
    }

    /// Exact squared distance from the segment centerline to the filled
    /// `polygon`.
    pub fn min_squared_distance_to_polygon(
        &self,
        polygon: &Polygon,
    ) -> Result<SquaredDistance, GeometryError> {
        if polygon.contains_point(self.start)? || polygon.contains_point(self.end)? {
            return Ok(SquaredDistance::ZERO);
        }
        let mut best: Option<SquaredDistance> = None;
        for (c, d) in polygon.edges() {
            best = Some(merge(
                best,
                segment_segment_squared_distance(self.start, self.end, c, d)?,
            ));
        }
        Ok(best.expect("a validated polygon has at least one edge"))
    }

    /// Exact squared distance between two segment centerlines.
    pub fn min_squared_distance_to_segment(
        &self,
        other: &PathSegment,
    ) -> Result<SquaredDistance, GeometryError> {
        segment_segment_squared_distance(self.start, self.end, other.start, other.end)
    }
}

/// One axis-aligned square cap/joint of side `width` centred on a vertex.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathCap {
    center: (i64, i64),
    width: i64,
}

impl PathCap {
    pub fn new(center: (i64, i64), width: i64) -> Result<Self, GeometryError> {
        if width < 0 {
            return Err(GeometryError::NegativePathWidth { width });
        }
        Ok(PathCap { center, width })
    }

    pub fn center(&self) -> (i64, i64) {
        self.center
    }

    pub fn width(&self) -> i64 {
        self.width
    }

    /// Exact rational corner vertices (counter-clockwise).
    pub fn vertices(&self) -> Vec<(Fraction, Fraction)> {
        let half = Fraction::new(i128::from(self.width), 2).expect("two is non-zero");
        let (x, y) = (
            Fraction::from_integer(self.center.0),
            Fraction::from_integer(self.center.1),
        );
        let (left, right) = (
            x.sub(half).expect("in-range"),
            x.add(half).expect("in-range"),
        );
        let (bottom, top) = (
            y.sub(half).expect("in-range"),
            y.add(half).expect("in-range"),
        );
        vec![(left, bottom), (right, bottom), (right, top), (left, top)]
    }

    /// Tightest integer rectangle containing the square.
    pub fn bounds(&self) -> Result<Rect, GeometryError> {
        // Ceiling of width/2 (width is non-negative).
        let reach = self.width / 2 + self.width % 2;
        Ok(Rect {
            min_x: self.center.0.checked_sub(reach).ok_or_else(overflow)?,
            min_y: self.center.1.checked_sub(reach).ok_or_else(overflow)?,
            max_x: self.center.0.checked_add(reach).ok_or_else(overflow)?,
            max_y: self.center.1.checked_add(reach).ok_or_else(overflow)?,
        })
    }

    /// Exact containment, boundary included.
    pub fn contains_point(&self, point: (i64, i64)) -> bool {
        let dx = (i128::from(point.0) - i128::from(self.center.0)).unsigned_abs();
        let dy = (i128::from(point.1) - i128::from(self.center.1)).unsigned_abs();
        dx * 2 <= self.width as u128 && dy * 2 <= self.width as u128
    }

    /// Exact square area.
    pub fn area(&self) -> Fraction {
        let width = self.width as u128;
        Fraction::from_i128((width * width) as i128)
    }

    /// Exact squared distance from the cap square to `rect`.
    pub fn min_squared_distance_to_rect(&self, rect: &Rect) -> SquaredDistance {
        // Work in doubled coordinates: the cap is [2x-w,2x+w] x [2y-w,2y+w],
        // an integer rectangle, so the gap is an integer and the squared
        // distance is that gap squared over four.
        let (min_x, min_y) = (
            2 * i128::from(self.center.0) - i128::from(self.width),
            2 * i128::from(self.center.1) - i128::from(self.width),
        );
        let (max_x, max_y) = (
            2 * i128::from(self.center.0) + i128::from(self.width),
            2 * i128::from(self.center.1) + i128::from(self.width),
        );
        let dx = (2 * i128::from(rect.min_x) - max_x)
            .max(min_x - 2 * i128::from(rect.max_x))
            .max(0);
        let dy = (2 * i128::from(rect.min_y) - max_y)
            .max(min_y - 2 * i128::from(rect.max_y))
            .max(0);
        let squared = dx * dx + dy * dy;
        SquaredDistance::from_fraction(squared, 4)
    }

    /// Exact squared distance from the cap square to the closed segment
    /// `a`-`b`.
    pub fn min_squared_distance_to_segment(
        &self,
        a: (i64, i64),
        b: (i64, i64),
    ) -> Result<SquaredDistance, GeometryError> {
        // Work in doubled coordinates: the cap is the integer rectangle
        // [2x-w,2x+w] x [2y-w,2y+w] and the segment is scaled by two, so the
        // squared distance there is four times the true squared distance.
        let rect = self.doubled_rect()?;
        let a = (
            a.0.checked_mul(2).ok_or_else(overflow)?,
            a.1.checked_mul(2).ok_or_else(overflow)?,
        );
        let b = (
            b.0.checked_mul(2).ok_or_else(overflow)?,
            b.1.checked_mul(2).ok_or_else(overflow)?,
        );
        let squared = edge_rect_min_squared_distance(a, b, &rect)?;
        Ok(SquaredDistance::from_fraction(
            squared.numerator(),
            squared.denominator().checked_mul(4).ok_or_else(overflow)?,
        ))
    }

    /// The cap as an integer rectangle in doubled coordinates.
    fn doubled_rect(&self) -> Result<Rect, GeometryError> {
        let width = i128::from(self.width);
        let (x, y) = (i128::from(self.center.0), i128::from(self.center.1));
        Ok(Rect {
            min_x: i64::try_from(2 * x - width).map_err(|_| overflow())?,
            min_y: i64::try_from(2 * y - width).map_err(|_| overflow())?,
            max_x: i64::try_from(2 * x + width).map_err(|_| overflow())?,
            max_y: i64::try_from(2 * y + width).map_err(|_| overflow())?,
        })
    }

    /// Exact squared distance from the cap square to the filled `polygon`.
    pub fn min_squared_distance_to_polygon(
        &self,
        polygon: &Polygon,
    ) -> Result<SquaredDistance, GeometryError> {
        if polygon.contains_point(self.center)? {
            return Ok(SquaredDistance::ZERO);
        }
        let rect = self.doubled_rect()?;
        // A polygon entirely inside the cap has no edge crossing the cap
        // boundary, so its vertices are tested directly.
        if polygon.points().iter().any(|&point| {
            (i128::from(rect.min_x)..=i128::from(rect.max_x)).contains(&(2 * i128::from(point.0)))
                && (i128::from(rect.min_y)..=i128::from(rect.max_y))
                    .contains(&(2 * i128::from(point.1)))
        }) {
            return Ok(SquaredDistance::ZERO);
        }
        let mut best: Option<SquaredDistance> = None;
        for (c, d) in polygon.edges() {
            best = Some(merge(best, self.min_squared_distance_to_segment(c, d)?));
        }
        Ok(best.expect("a validated polygon has at least one edge"))
    }

    /// Exact squared distance between two cap squares.
    pub fn min_squared_distance_to_cap(
        &self,
        other: &PathCap,
    ) -> Result<SquaredDistance, GeometryError> {
        let first = self.doubled_rect()?;
        let second = other.doubled_rect()?;
        let dx = (i128::from(second.min_x) - i128::from(first.max_x))
            .max(i128::from(first.min_x) - i128::from(second.max_x))
            .max(0);
        let dy = (i128::from(second.min_y) - i128::from(first.max_y))
            .max(i128::from(first.min_y) - i128::from(second.max_y))
            .max(0);
        Ok(SquaredDistance::from_fraction(
            dx.checked_mul(dx)
                .and_then(|x| dy.checked_mul(dy).and_then(|y| x.checked_add(y)))
                .ok_or_else(overflow)?,
            4,
        ))
    }
}

/// One convex piece of a path footprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathPiece {
    /// The half-width offset quad of one segment.
    Body(PathSegment),
    /// The axis-aligned square of side `width` on one polyline vertex.
    Cap(PathCap),
}

impl PathPiece {
    /// Exact convex vertices when the piece has a rational offset (always for
    /// a cap; for a body only when the segment length is an integer).
    pub fn rational_vertices(&self) -> Option<Vec<(Fraction, Fraction)>> {
        match self {
            PathPiece::Body(segment) => segment.rational_vertices(),
            PathPiece::Cap(cap) => Some(cap.vertices()),
        }
    }

    /// Exact piece area as a surd: `width * length` for a body, `width^2` for
    /// a cap.
    pub fn area(&self) -> Result<Surd, GeometryError> {
        match self {
            PathPiece::Body(segment) => segment.area(),
            PathPiece::Cap(cap) => Ok(Surd::rational(cap.area())),
        }
    }

    /// Tightest integer rectangle containing the piece.
    pub fn bounds(&self) -> Result<Rect, GeometryError> {
        match self {
            PathPiece::Body(segment) => segment_bounds(*segment),
            PathPiece::Cap(cap) => cap.bounds(),
        }
    }

    /// Exact closed-set containment.
    pub fn contains_point(&self, point: (i64, i64)) -> Result<bool, GeometryError> {
        match self {
            PathPiece::Body(segment) => segment.contains_point(point),
            PathPiece::Cap(cap) => Ok(cap.contains_point(point)),
        }
    }
}

fn merge(best: Option<SquaredDistance>, candidate: SquaredDistance) -> SquaredDistance {
    match best {
        Some(current) => current.min(candidate),
        None => candidate,
    }
}

/// Exact test `value^2 * 4 <= width^2 * length` for a signed `value`.
fn quarter_square_at_most(value: i128, width: u128, length: u128) -> Result<bool, GeometryError> {
    let width_squared = width.checked_mul(width).ok_or_else(overflow)?;
    let left = wide_mul(value.unsigned_abs(), value.unsigned_abs());
    let left = shift_left(left, 2)?;
    let right = wide_mul(width_squared, length);
    Ok(cmp_limbs(left, right) != Ordering::Greater)
}

/// Shift a 256-bit value left, rejecting an overflow out of 256 bits.
fn shift_left(value: [u64; 4], bits: u32) -> Result<[u64; 4], GeometryError> {
    if bits == 0 {
        return Ok(value);
    }
    if bits >= 64 {
        return Err(overflow());
    }
    let mut out = [0u64; 4];
    let mut carry = 0u64;
    for index in 0..4 {
        out[index] = (value[index] << bits) | carry;
        carry = value[index] >> (64 - bits);
    }
    if carry != 0 {
        return Err(overflow());
    }
    Ok(out)
}

/// Tightest integer rectangle containing a body quad.
///
/// The quad extends beyond the segment's coordinate range by
/// `half_width * (|dx| + |dy|) / length` on both axes (the perpendicular and
/// the along-direction offsets). That extent is irrational for a diagonal
/// segment; the smallest integer that encloses it is found exactly by a
/// binary search over integer square comparisons.
pub fn segment_integer_extent(
    start: (i64, i64),
    end: (i64, i64),
    width: i64,
) -> Result<u128, GeometryError> {
    if width == 0 {
        return Ok(0);
    }
    let length = segment_length_squared(start, end)?;
    if length == 0 {
        return Ok(0);
    }
    let dx = (i128::from(end.0) - i128::from(start.0)).unsigned_abs();
    let dy = (i128::from(end.1) - i128::from(start.1)).unsigned_abs();
    let span = dx.checked_add(dy).ok_or_else(overflow)?;
    let width = width as u128;
    let width_squared = width.checked_mul(width).ok_or_else(overflow)?;
    // Smallest e with 4*e^2*length >= width^2*span^2.
    let mut low = 0u128;
    let mut high = width; // e <= ceil(width*sqrt(2)/2) < width for width >= 1
    while low < high {
        let middle = low + (high - low) / 2;
        let middle_squared = middle.checked_mul(middle).ok_or_else(overflow)?;
        let left = middle_squared
            .checked_mul(4)
            .and_then(|v| v.checked_mul(length));
        let right = width_squared.checked_mul(span.checked_mul(span).ok_or_else(overflow)?);
        let (Some(left), Some(right)) = (left, right) else {
            return Err(overflow());
        };
        if left >= right {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Ok(low)
}

fn segment_bounds(segment: PathSegment) -> Result<Rect, GeometryError> {
    let extent = segment_integer_extent(segment.start, segment.end, segment.width)?;
    let extent = i64::try_from(extent).map_err(|_| overflow())?;
    let min_x = segment
        .start
        .0
        .min(segment.end.0)
        .checked_sub(extent)
        .ok_or_else(overflow)?;
    let min_y = segment
        .start
        .1
        .min(segment.end.1)
        .checked_sub(extent)
        .ok_or_else(overflow)?;
    let max_x = segment
        .start
        .0
        .max(segment.end.0)
        .checked_add(extent)
        .ok_or_else(overflow)?;
    let max_y = segment
        .start
        .1
        .max(segment.end.1)
        .checked_add(extent)
        .ok_or_else(overflow)?;
    Ok(Rect {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

/// Exact stroked polyline: integer vertices plus one total width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathGeometry {
    points: Vec<(i64, i64)>,
    width: i64,
}

impl PathGeometry {
    /// Validate and construct. Needs at least two points and a non-negative
    /// width (a zero-width path is its centerline).
    pub fn new(points: Vec<(i64, i64)>, width: i64) -> Result<Self, GeometryError> {
        if points.len() < 2 {
            return Err(GeometryError::TooFewPathPoints {
                count: points.len(),
            });
        }
        if width < 0 {
            return Err(GeometryError::NegativePathWidth { width });
        }
        Ok(PathGeometry { points, width })
    }

    pub fn points(&self) -> &[(i64, i64)] {
        &self.points
    }

    pub fn width(&self) -> i64 {
        self.width
    }

    /// Exact half width `width / 2`.
    pub fn half_width(&self) -> Fraction {
        Fraction::new(i128::from(self.width), 2).expect("two is non-zero")
    }

    /// Non-degenerate segments in polyline order.
    pub fn segments(&self) -> Vec<PathSegment> {
        self.points
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .map(|pair| PathSegment {
                start: pair[0],
                end: pair[1],
                width: self.width,
            })
            .collect()
    }

    /// Vertex squares (joints and end caps), one per distinct consecutive
    /// polyline vertex.
    pub fn caps(&self) -> Vec<PathCap> {
        let mut caps = Vec::new();
        for &point in &self.points {
            if caps.last().map(|cap: &PathCap| cap.center) != Some(point) {
                caps.push(PathCap {
                    center: point,
                    width: self.width,
                });
            }
        }
        caps
    }

    /// The exact footprint as a list of convex pieces: one body quad per
    /// segment plus one square cap per vertex.
    pub fn pieces(&self) -> Vec<PathPiece> {
        let mut pieces: Vec<PathPiece> = self.segments().into_iter().map(PathPiece::Body).collect();
        pieces.extend(self.caps().into_iter().map(PathPiece::Cap));
        pieces
    }

    /// Tightest integer rectangle containing the footprint.
    ///
    /// Exact for axis-aligned paths (the polyline's bounding box expanded by
    /// half a width); for a diagonal segment the true extent is irrational and
    /// is enclosed exactly by rounding outward.
    pub fn bounds(&self) -> Result<Rect, GeometryError> {
        let mut bounds: Option<Rect> = None;
        for piece in self.pieces() {
            let piece = piece.bounds()?;
            bounds = Some(match bounds {
                None => piece,
                Some(current) => Rect {
                    min_x: current.min_x.min(piece.min_x),
                    min_y: current.min_y.min(piece.min_y),
                    max_x: current.max_x.max(piece.max_x),
                    max_y: current.max_y.max(piece.max_y),
                },
            });
        }
        bounds.ok_or(GeometryError::TooFewPathPoints { count: 0 })
    }

    /// Exact closed-set containment in the footprint.
    pub fn contains_point(&self, point: (i64, i64)) -> Result<bool, GeometryError> {
        for segment in self.segments() {
            if segment.contains_point(point)? {
                return Ok(true);
            }
        }
        Ok(self.caps().iter().any(|cap| cap.contains_point(point)))
    }

    /// Exact distance from the footprint to the filled `rect`.
    pub fn min_distance_to_rect(&self, rect: &Rect) -> Result<PathDistance, GeometryError> {
        let mut terms = Vec::new();
        for segment in self.segments() {
            terms.push(DistanceTerm::Body {
                squared: segment.min_squared_distance_to_rect(rect)?,
                two_half_width: segment.width as u128,
            });
        }
        for cap in self.caps() {
            terms.push(DistanceTerm::Cap(cap.min_squared_distance_to_rect(rect)));
        }
        Ok(PathDistance::from_terms(terms))
    }

    /// Exact distance from the footprint to the filled `polygon`.
    pub fn min_distance_to_polygon(
        &self,
        polygon: &Polygon,
    ) -> Result<PathDistance, GeometryError> {
        let mut terms = Vec::new();
        for segment in self.segments() {
            terms.push(DistanceTerm::Body {
                squared: segment.min_squared_distance_to_polygon(polygon)?,
                two_half_width: segment.width as u128,
            });
        }
        for cap in self.caps() {
            terms.push(DistanceTerm::Cap(
                cap.min_squared_distance_to_polygon(polygon)?,
            ));
        }
        Ok(PathDistance::from_terms(terms))
    }

    /// Exact distance from the footprint to another path footprint.
    pub fn min_distance_to_path(
        &self,
        other: &PathGeometry,
    ) -> Result<PathDistance, GeometryError> {
        let mut terms = Vec::new();
        let first_segments = self.segments();
        let second_segments = other.segments();
        for a in &first_segments {
            for b in &second_segments {
                terms.push(DistanceTerm::Body {
                    squared: a.min_squared_distance_to_segment(b)?,
                    two_half_width: (a.width as u128) + (b.width as u128),
                });
            }
        }
        let first_caps = self.caps();
        let second_caps = other.caps();
        for cap in &first_caps {
            for segment in &second_segments {
                terms.push(DistanceTerm::Body {
                    squared: cap.min_squared_distance_to_segment(segment.start, segment.end)?,
                    two_half_width: segment.width as u128,
                });
            }
        }
        for cap in &second_caps {
            for segment in &first_segments {
                terms.push(DistanceTerm::Body {
                    squared: cap.min_squared_distance_to_segment(segment.start, segment.end)?,
                    two_half_width: segment.width as u128,
                });
            }
        }
        for a in &first_caps {
            for b in &second_caps {
                terms.push(DistanceTerm::Cap(a.min_squared_distance_to_cap(b)?));
            }
        }
        Ok(PathDistance::from_terms(terms))
    }

    /// Exact distance from the footprint boundary to the boundary of `rect`.
    pub fn min_distance_to_rect_boundary(
        &self,
        rect: &Rect,
    ) -> Result<PathDistance, GeometryError> {
        let corners = [
            (rect.min_x, rect.min_y),
            (rect.max_x, rect.min_y),
            (rect.max_x, rect.max_y),
            (rect.min_x, rect.max_y),
        ];
        let edges: Vec<Edge> = (0..4).map(|i| (corners[i], corners[(i + 1) % 4])).collect();
        self.min_squared_distance_to_edges(&edges)
    }

    /// Exact distance from the footprint boundary to the boundary of
    /// `polygon`.
    pub fn min_distance_to_polygon_boundary(
        &self,
        polygon: &Polygon,
    ) -> Result<PathDistance, GeometryError> {
        let edges: Vec<Edge> = polygon.edges().collect();
        self.min_squared_distance_to_edges(&edges)
    }

    fn min_squared_distance_to_edges(&self, edges: &[Edge]) -> Result<PathDistance, GeometryError> {
        let mut terms = Vec::new();
        for segment in self.segments() {
            let mut best: Option<SquaredDistance> = None;
            for &(c, d) in edges {
                best = Some(merge(
                    best,
                    segment_segment_squared_distance(segment.start, segment.end, c, d)?,
                ));
            }
            terms.push(DistanceTerm::Body {
                squared: best.expect("at least one boundary edge"),
                two_half_width: segment.width as u128,
            });
        }
        for cap in self.caps() {
            let mut best: Option<SquaredDistance> = None;
            for &(c, d) in edges {
                best = Some(merge(best, cap.min_squared_distance_to_segment(c, d)?));
            }
            terms.push(DistanceTerm::Cap(best.expect("at least one boundary edge")));
        }
        Ok(PathDistance::from_terms(terms))
    }

    /// Exact squared distance from `point` to the centerline.
    pub fn min_squared_distance_to_point(
        &self,
        point: (i64, i64),
    ) -> Result<SquaredDistance, GeometryError> {
        let mut best: Option<SquaredDistance> = None;
        for segment in self.segments() {
            best = Some(merge(
                best,
                crate::polygon::point_segment_squared_distance(point, segment.start, segment.end)?,
            ));
        }
        Ok(best.unwrap_or(SquaredDistance::ZERO))
    }

    /// Exact intersection with the closed `rect`.
    pub fn intersects_rect(&self, rect: &Rect) -> Result<bool, GeometryError> {
        self.min_distance_to_rect(rect)?.is_zero()
    }

    /// Exact intersection with the closed filled `polygon`.
    pub fn intersects_polygon(&self, polygon: &Polygon) -> Result<bool, GeometryError> {
        self.min_distance_to_polygon(polygon)?.is_zero()
    }

    /// Exact intersection with another path footprint.
    pub fn intersects_path(&self, other: &PathGeometry) -> Result<bool, GeometryError> {
        self.min_distance_to_path(other)?.is_zero()
    }

    /// Exact centerline length as a sum of square roots.
    pub fn centerline_length(&self) -> Result<SurdSum, GeometryError> {
        let mut sum = SurdSum::default();
        for segment in self.segments() {
            sum.add_term(segment.length()?)?;
        }
        Ok(sum)
    }

    /// Exact footprint area.
    ///
    /// When every segment has an integer length (every axis-aligned segment
    /// does) this is the exact union area of the pieces, computed by an exact
    /// rational y-sweep, so joint overlaps are handled rather than
    /// double-counted. Otherwise it is the exact sum of the per-piece areas as
    /// surds; overlaps between pieces of different segments are then not
    /// subtracted (their intersection is biquadratic) -- documented above.
    pub fn area(&self) -> Result<SurdSum, GeometryError> {
        let pieces = self.pieces();
        let rational: Option<Vec<Vec<(Fraction, Fraction)>>> =
            pieces.iter().map(PathPiece::rational_vertices).collect();
        if let Some(quads) = rational {
            return Ok(SurdSum::from_fraction(rational_union_area(&quads)?));
        }
        let mut sum = SurdSum::default();
        for piece in &pieces {
            sum.add_term(piece.area()?)?;
        }
        Ok(sum)
    }

    /// Exact minimum width check helper: whether the footprint is narrower
    /// than `value` anywhere.
    ///
    /// A segment body is exactly `width` wide by construction and every cap is
    /// a `width` square, so the footprint is only narrower where the path
    /// pinches: two non-adjacent segment bodies approach each other. That is
    /// measured exactly as `centerline_distance - width` between segment
    /// pairs. Cap corners are not separately measured against non-incident
    /// bodies (documented bounded case).
    pub fn narrower_than(&self, value: i64) -> Result<bool, GeometryError> {
        if self.width < value {
            return Ok(true);
        }
        let segments = self.segments();
        for (index, a) in segments.iter().enumerate() {
            for b in segments.iter().skip(index + 2) {
                let squared = a.min_squared_distance_to_segment(b)?;
                let distance = PathDistance::from_terms(vec![DistanceTerm::Body {
                    squared,
                    two_half_width: (a.width as u128) + (b.width as u128),
                }]);
                if distance.closer_than(value)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

// --- Exact rational union area ---------------------------------------------

/// Affine crossing `x(y) = slope * y + intercept`.
#[derive(Debug, Clone, Copy)]
struct CrossingLine {
    slope: Fraction,
    intercept: Fraction,
}

impl CrossingLine {
    fn x_at(self, y: Fraction) -> Result<Fraction, GeometryError> {
        self.slope.mul(y)?.add(self.intercept)
    }
}

/// Exact union area of convex polygons with rational vertices.
///
/// A y-slab trapezoidal decomposition, the same construction as the exact
/// intersection area in [`crate::intersection`]: every vertex height is a slab
/// boundary, slab crossings are split where two lines exchange order, and at a
/// fixed height the union of the even-odd intervals of every polygon has a
/// length that is linear in `y` inside each sub-slab, so the trapezoid rule is
/// exact.
fn rational_union_area(quads: &[Vec<(Fraction, Fraction)>]) -> Result<Fraction, GeometryError> {
    let mut heights: Vec<Fraction> = quads.iter().flatten().map(|point| point.1).collect();
    heights.sort();
    heights.dedup();
    let mut total = Fraction::ZERO;
    for window in heights.windows(2) {
        let (low, high) = (window[0], window[1]);
        if low == high {
            continue;
        }
        let mut lines: Vec<Vec<CrossingLine>> = Vec::with_capacity(quads.len());
        for quad in quads {
            lines.push(slab_crossings(quad, low, high)?);
        }
        if lines.iter().all(Vec::is_empty) {
            continue;
        }
        let all: Vec<CrossingLine> = lines.iter().flatten().copied().collect();
        let mut cuts = vec![low, high];
        for (index, first) in all.iter().enumerate() {
            for second in &all[index + 1..] {
                if let Some(y) = crossing_y(*first, *second)?
                    && y > low
                    && y < high
                {
                    cuts.push(y);
                }
            }
        }
        cuts.sort();
        cuts.dedup();
        for window in cuts.windows(2) {
            let (ya, yb) = (window[0], window[1]);
            if ya == yb {
                continue;
            }
            let midpoint = ya.add(yb)?.div(Fraction::TWO)?;
            let mut intervals: Vec<(Fraction, CrossingLine, CrossingLine)> = Vec::new();
            for piece_lines in &lines {
                let mut crossed: Vec<(Fraction, CrossingLine)> = Vec::new();
                for &line in piece_lines {
                    crossed.push((line.x_at(midpoint)?, line));
                }
                crossed.sort_by_key(|crossed| crossed.0);
                for pair in crossed.as_chunks::<2>().0 {
                    intervals.push((pair[0].0, pair[0].1, pair[1].1));
                }
            }
            intervals.sort_by_key(|interval| interval.0);
            let mut length_at_ya = Fraction::ZERO;
            let mut length_at_yb = Fraction::ZERO;
            let mut accumulate =
                |low: CrossingLine, high: CrossingLine| -> Result<(), GeometryError> {
                    length_at_ya = length_at_ya.add(high.x_at(ya)?.sub(low.x_at(ya)?)?)?;
                    length_at_yb = length_at_yb.add(high.x_at(yb)?.sub(low.x_at(yb)?)?)?;
                    Ok(())
                };
            let mut current: Option<(CrossingLine, CrossingLine)> = None;
            for (low_value, low_line, high_line) in intervals {
                match current {
                    None => current = Some((low_line, high_line)),
                    Some((current_low, current_high)) => {
                        if low_value <= current_high.x_at(midpoint)? {
                            if high_line.x_at(midpoint)? > current_high.x_at(midpoint)? {
                                current = Some((current_low, high_line));
                            }
                        } else {
                            accumulate(current_low, current_high)?;
                            current = Some((low_line, high_line));
                        }
                    }
                }
            }
            if let Some((current_low, current_high)) = current {
                accumulate(current_low, current_high)?;
            }
            let mean = length_at_ya.add(length_at_yb)?;
            let height = yb.sub(ya)?;
            total = total.add(height.mul(mean)?.div(Fraction::TWO)?)?;
        }
    }
    Ok(total)
}

/// Non-horizontal polygon edges spanning the open slab `(low, high)`.
fn slab_crossings(
    quad: &[(Fraction, Fraction)],
    low: Fraction,
    high: Fraction,
) -> Result<Vec<CrossingLine>, GeometryError> {
    let mut lines = Vec::new();
    for index in 0..quad.len() {
        let a = quad[index];
        let b = quad[(index + 1) % quad.len()];
        if a.1 == b.1 {
            continue;
        }
        if a.1.min(b.1) <= low && a.1.max(b.1) >= high {
            let slope = b.0.sub(a.0)?.div(b.1.sub(a.1)?)?;
            let intercept = a.0.sub(slope.mul(a.1)?)?;
            lines.push(CrossingLine { slope, intercept });
        }
    }
    Ok(lines)
}

/// Height where two crossings coincide; `None` when they are parallel.
fn crossing_y(
    first: CrossingLine,
    second: CrossingLine,
) -> Result<Option<Fraction>, GeometryError> {
    let slope_difference = first.slope.sub(second.slope)?;
    if slope_difference.is_zero() {
        return Ok(None);
    }
    Ok(Some(
        second
            .intercept
            .sub(first.intercept)?
            .div(slope_difference)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_reduce_and_order_exactly() {
        assert_eq!(Fraction::new(2, 4).unwrap(), Fraction::new(1, 2).unwrap());
        assert_eq!(Fraction::new(-1, -2).unwrap(), Fraction::new(1, 2).unwrap());
        assert_eq!(Fraction::new(1, -2).unwrap(), Fraction::new(-1, 2).unwrap());
        assert!(Fraction::new(1, 3).unwrap() < Fraction::new(1, 2).unwrap());
        assert!(Fraction::new(-1, 2).unwrap() < Fraction::ZERO);
        assert_eq!(Fraction::new(1, 0), Err(GeometryError::ZeroDenominator));
        assert_eq!(Fraction::new(3, 2).unwrap().floor(), 1);
        assert_eq!(Fraction::new(3, 2).unwrap().ceil(), 2);
        assert_eq!(Fraction::new(-3, 2).unwrap().floor(), -2);
        assert_eq!(Fraction::new(-3, 2).unwrap().ceil(), -1);
        assert_eq!(Fraction::new(4, 2).unwrap().floor(), 2);
    }

    #[test]
    fn surds_fold_perfect_squares_and_sum() {
        let root = Surd::sqrt(16);
        assert_eq!(root.rational_value(), Fraction::from_integer(4));
        assert!(root.is_rational());
        let irrational = Surd::sqrt(2);
        assert_eq!(irrational.radicand(), 2);
        assert!(!irrational.is_rational());
        let mut sum = SurdSum::default();
        sum.add_term(irrational).unwrap();
        sum.add_term(Surd::sqrt(8)).unwrap();
        // 8 is not a perfect square, so sqrt(8) stays a separate term with
        // radicand 8 (equal fields with different radicands are not merged).
        assert_eq!(sum.terms().len(), 2);
        let mut combined = SurdSum::default();
        combined.add_term(Surd::sqrt(2)).unwrap();
        combined.add_term(Surd::sqrt(2)).unwrap();
        assert_eq!(combined.terms().len(), 1);
        assert!((combined.to_f64() - 2.0 * 2f64.sqrt()).abs() < 1e-12);
    }

    fn path(points: &[(i64, i64)], width: i64) -> PathGeometry {
        PathGeometry::new(points.to_vec(), width).expect("valid path")
    }

    #[test]
    fn a_straight_path_equals_its_rectangle_exactly() {
        let path = path(&[(0, 0), (10, 0)], 2);
        let rect = Rect::new(-1, -1, 11, 1).unwrap();
        assert_eq!(path.bounds().unwrap(), rect);
        assert_eq!(
            path.area().unwrap().as_fraction(),
            Some(Fraction::from_integer(24))
        );
        // Every rectangle point is inside and a point just outside is not.
        assert!(path.contains_point((-1, -1)).unwrap());
        assert!(path.contains_point((11, 1)).unwrap());
        assert!(path.contains_point((11, 0)).unwrap());
        assert!(!path.contains_point((12, 0)).unwrap());
        assert!(!path.contains_point((0, 2)).unwrap());
        // Distance to the rectangle is zero; one unit to the right of the
        // end cap is one.
        assert!(path.min_distance_to_rect(&rect).unwrap().is_zero().unwrap());
        let nearby = Rect::new(12, -1, 13, 1).unwrap();
        let distance = path.min_distance_to_rect(&nearby).unwrap();
        assert_eq!(distance.to_f64(), 1.0);
    }

    #[test]
    fn l_shaped_path_area_handles_the_joint_overlap() {
        // The footprint is the union of two 12 x 2 rectangles overlapping in
        // a 2 x 2 square: 24 + 24 - 4 = 44. The piece areas alone would
        // double-count the joint (bodies 20 + 20 plus caps 4 + 4 + 4 = 52).
        let path = path(&[(0, 0), (10, 0), (10, 10)], 2);
        assert_eq!(
            path.area().unwrap().as_fraction(),
            Some(Fraction::from_integer(44))
        );
        let horizontal = Rect::new(-1, -1, 11, 1).unwrap();
        let vertical = Rect::new(9, -1, 11, 11).unwrap();
        let union = (i128::from(horizontal.max_x - horizontal.min_x)
            * i128::from(horizontal.max_y - horizontal.min_y))
            + (i128::from(vertical.max_x - vertical.min_x)
                * i128::from(vertical.max_y - vertical.min_y))
            - 4;
        assert_eq!(union, 44);
    }

    #[test]
    fn diagonal_footprint_contains_the_centerline_and_rejects_beyond_half_width() {
        // A 3-4-5 diagonal has a rational offset; use a non-Pythagorean one to
        // exercise the exact integer predicate.
        let path = path(&[(0, 0), (10, 10)], 2);
        for point in [(0, 0), (1, 1), (5, 5), (10, 10)] {
            assert!(path.contains_point(point).unwrap(), "{point:?}");
        }
        // The perpendicular half width is 1; (6, 4) is 2/sqrt(2) = 1.414 away
        // from the centerline and must be outside.
        assert!(!path.contains_point((6, 4)).unwrap());
        assert!(!path.contains_point((4, 6)).unwrap());
        // (5, 6) is 1/sqrt(2) below the half width: inside.
        assert!(path.contains_point((5, 6)).unwrap());
        // (5, 7) is 2/sqrt(2) away: outside.
        assert!(!path.contains_point((5, 7)).unwrap());
    }

    #[test]
    fn spacing_to_a_nearby_rect_is_measured_from_the_edge() {
        // Vertical path x = 0, width 4: edge at x = 2. A rectangle starting at
        // x = 7 is 5 away from the edge; the bounding box would agree here,
        // but a rectangle beside the drawn part of a bent path differs.
        let path = path(&[(0, 0), (0, 100)], 4);
        let rect = Rect::new(7, 0, 9, 10).unwrap();
        let distance = path.min_distance_to_rect(&rect).unwrap();
        assert_eq!(distance.to_f64(), 5.0);
        assert!(!distance.closer_than(5).unwrap());
        assert!(distance.closer_than(6).unwrap());
    }

    #[test]
    fn path_bbox_discriminates_a_bent_path() {
        // An L path: its bounding box corner (12, 12) is far from the drawn
        // geometry, which stays within 1 of the arms.
        let path = path(&[(0, 0), (10, 0), (10, 10)], 2);
        let near_corner = Rect::new(12, 12, 13, 13).unwrap();
        let distance = path.min_distance_to_rect(&near_corner).unwrap();
        // Nearest point is the end cap corner (11, 11): distance sqrt(2).
        assert!((distance.to_f64() - 2f64.sqrt()).abs() < 1e-12);
        assert!(!distance.closer_than(1).unwrap());
        assert!(distance.closer_than(2).unwrap());
    }

    #[test]
    fn caps_cover_the_path_ends() {
        let path = path(&[(0, 0), (10, 0)], 2);
        // The end cap corner (11, 1) is inside even though the body quad ends
        // at x = 10.
        assert!(path.contains_point((11, 1)).unwrap());
        assert!(path.contains_point((11, -1)).unwrap());
        assert!(!path.contains_point((12, 1)).unwrap());
    }

    #[test]
    fn centerline_length_sums_exactly() {
        let path = path(&[(0, 0), (3, 4), (3, 4), (3, 14)], 1);
        let length = path.centerline_length().unwrap();
        assert_eq!(length.to_f64(), 15.0);
        assert_eq!(length.as_fraction(), Some(Fraction::from_integer(15)));
    }

    #[test]
    fn path_to_path_distance_is_exact() {
        let first = path(&[(0, 0), (10, 0)], 2);
        let second = path(&[(0, 5), (10, 5)], 2);
        // Centerlines are 5 apart; edges are 5 - 1 - 1 = 3 apart.
        let distance = first.min_distance_to_path(&second).unwrap();
        assert_eq!(distance.to_f64(), 3.0);
        assert!(distance.closer_than(4).unwrap());
        assert!(!distance.closer_than(3).unwrap());
    }

    #[test]
    fn narrower_than_measures_the_width_by_construction() {
        let path = path(&[(0, 0), (100, 0)], 4);
        assert!(!path.narrower_than(4).unwrap());
        assert!(path.narrower_than(5).unwrap());
    }

    #[test]
    fn a_pinch_between_non_adjacent_segments_is_detected() {
        // A spiral: the last arm runs 6 DBU above the first one and the width
        // is 4, so the footprint edges are 6 - 4 = 2 apart -- narrower than the
        // 4 DBU body.
        let path = path(&[(0, 0), (100, 0), (100, 10), (0, 10), (0, 6)], 4);
        assert!(path.narrower_than(4).unwrap());
        assert!(path.narrower_than(3).unwrap());
        assert!(!path.narrower_than(2).unwrap());
    }

    #[test]
    fn pythagorean_diagonal_pieces_are_rational() {
        // 3-4-5: every offset is rational, so the exact union area is
        // computed by the sweep.
        let path = path(&[(0, 0), (3, 4)], 1);
        assert!(
            path.pieces()
                .iter()
                .all(|piece| piece.rational_vertices().is_some())
        );
        let area = path.area().unwrap();
        let value = area.as_fraction().expect("rational area");
        // Body 5, two 1x1 caps, minus their overlaps with the body.
        assert!(value > Fraction::from_integer(5));
        assert!(value < Fraction::from_integer(7));
        assert_eq!(path.centerline_length().unwrap().to_f64(), 5.0);
    }

    #[test]
    fn invalid_paths_are_rejected() {
        assert_eq!(
            PathGeometry::new(vec![(0, 0)], 1),
            Err(GeometryError::TooFewPathPoints { count: 1 })
        );
        assert_eq!(
            PathGeometry::new(vec![(0, 0), (1, 1)], -1),
            Err(GeometryError::NegativePathWidth { width: -1 })
        );
        assert_eq!(
            PathSegment::new((0, 0), (0, 0), 1),
            Err(GeometryError::DegeneratePathSegment)
        );
    }
}
