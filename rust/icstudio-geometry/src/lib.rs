//! Exact axis-aligned rectangle, integer polygon, and stroked-path geometry in
//! signed 64-bit database units.
//!
//! Rust port of `dev.icstudio.geometry` per ADR-0002, conformance-first against
//! the recorded `oracle/geometry` baseline. Integer-only authoritative
//! geometry: no floating point ever enters persisted coordinates. No `unsafe`.
//!
//! - [`Rect`] is the exact axis-aligned rectangle.
//! - [`polygon`] is the exact integer polygon kernel (even-odd fill rule,
//!   checked 128-bit intermediates).
//! - [`path`] is the exact stroked-path footprint: half-width segment quads
//!   plus square vertex caps, with exact integer predicates for every segment
//!   and exact rational measures whenever the offset is rational.

use icstudio_project::ObjectId;

pub mod cancel;
pub mod intersection;
pub mod path;
pub mod polygon;

pub use intersection::{ExactArea, intersection_area};
pub use path::{
    Fraction, PathCap, PathDistance, PathGeometry, PathPiece, PathSegment, Surd, SurdSum,
};
pub use polygon::{
    MAX_POLYGON_VERTICES, Polygon, SquaredDistance, edge_rect_min_squared_distance,
    point_segment_squared_distance, segment_segment_squared_distance,
};

/// Exact axis-aligned rectangle in signed 64-bit database units.
///
/// Translation is overflow-checked: an overflowing transform is rejected rather
/// than wrapped, so authoritative coordinates never change silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rect {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

/// Error raised by exact geometry operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeometryError {
    /// `invalid rectangle [minX,minY]..[maxX,maxY]`.
    InvalidRectangle {
        min_x: i64,
        min_y: i64,
        max_x: i64,
        max_y: i64,
    },
    /// `rectangle X translation overflow`.
    XTranslationOverflow,
    /// `rectangle Y translation overflow`.
    YTranslationOverflow,
    /// `polygon has {count} vertices, fewer than the required 3`.
    TooFewPolygonVertices { count: usize },
    /// `polygon has {count} vertices, exceeding the maximum of {max}`.
    TooManyPolygonVertices { count: usize, max: usize },
    /// `polygon vertex {index} duplicates the following vertex ({x},{y})`;
    /// the closing edge is implicit, so the last vertex is compared to the
    /// first.
    DuplicatePolygonVertex { index: usize, x: i64, y: i64 },
    /// A 128-bit intermediate product or sum overflowed during an exact
    /// polygon operation. The operation is rejected rather than wrapped.
    PolygonCoordinateOverflow,
    /// A rational value was constructed with a zero denominator.
    ZeroDenominator,
    /// `path has {count} points, fewer than the required 2`.
    TooFewPathPoints { count: usize },
    /// `path width must be non-negative, found {width}`.
    NegativePathWidth { width: i64 },
    /// A path segment with identical start and end points.
    DegeneratePathSegment,
}

impl std::fmt::Display for GeometryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GeometryError::InvalidRectangle {
                min_x,
                min_y,
                max_x,
                max_y,
            } => write!(f, "invalid rectangle [{min_x},{min_y}]..[{max_x},{max_y}]"),
            GeometryError::XTranslationOverflow => write!(f, "rectangle X translation overflow"),
            GeometryError::YTranslationOverflow => write!(f, "rectangle Y translation overflow"),
            GeometryError::TooFewPolygonVertices { count } => {
                write!(f, "polygon has {count} vertices, fewer than the required 3")
            }
            GeometryError::TooManyPolygonVertices { count, max } => {
                write!(
                    f,
                    "polygon has {count} vertices, exceeding the maximum of {max}"
                )
            }
            GeometryError::DuplicatePolygonVertex { index, x, y } => write!(
                f,
                "polygon vertex {index} duplicates the following vertex ({x},{y})"
            ),
            GeometryError::PolygonCoordinateOverflow => {
                write!(
                    f,
                    "polygon coordinate arithmetic overflowed 128-bit intermediates"
                )
            }
            GeometryError::ZeroDenominator => write!(f, "rational denominator must be non-zero"),
            GeometryError::TooFewPathPoints { count } => {
                write!(f, "path has {count} points, fewer than the required 2")
            }
            GeometryError::NegativePathWidth { width } => {
                write!(f, "path width must be non-negative, found {width}")
            }
            GeometryError::DegeneratePathSegment => {
                write!(f, "path segment endpoints must differ")
            }
        }
    }
}

impl std::error::Error for GeometryError {}

impl Rect {
    /// Validate and construct. Rejects inverted extents.
    pub fn new(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Result<Self, GeometryError> {
        if min_x > max_x || min_y > max_y {
            return Err(GeometryError::InvalidRectangle {
                min_x,
                min_y,
                max_x,
                max_y,
            });
        }
        Ok(Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    /// Inclusive intersection, so rectangles that only touch along an edge intersect.
    pub fn intersects(&self, other: &Rect) -> bool {
        self.min_x <= other.max_x
            && self.max_x >= other.min_x
            && self.min_y <= other.max_y
            && self.max_y >= other.min_y
    }

    /// Overflow-checked translation.
    pub fn translated(&self, delta_x: i64, delta_y: i64) -> Result<Rect, GeometryError> {
        let min_x = self
            .min_x
            .checked_add(delta_x)
            .ok_or(GeometryError::XTranslationOverflow)?;
        let max_x = self
            .max_x
            .checked_add(delta_x)
            .ok_or(GeometryError::XTranslationOverflow)?;
        let min_y = self
            .min_y
            .checked_add(delta_y)
            .ok_or(GeometryError::YTranslationOverflow)?;
        let max_y = self
            .max_y
            .checked_add(delta_y)
            .ok_or(GeometryError::YTranslationOverflow)?;
        Ok(Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }
}

/// Stable 128-bit identity of a geometric shape, ordered as an unsigned integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ShapeId(pub ObjectId);

impl ShapeId {
    pub fn of(index: i64) -> Self {
        ShapeId(ObjectId::new(0, index as u64))
    }
}

/// A shape identity bound to its exact bounding rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub id: ShapeId,
    pub bounds: Rect,
}

impl Shape {
    pub fn new(id: ShapeId, bounds: Rect) -> Self {
        Shape { id, bounds }
    }
}

/// Deterministic reference spatial index.
///
/// Shapes are ordered by minimum X and filtered by exact rectangle
/// intersection. Results are returned in stable identity order. This is the
/// auditable baseline the accepted M1 kernel used; a faster index may replace
/// it only with identical query semantics.
#[derive(Debug, Clone)]
pub struct ReferenceSpatialIndex {
    shapes: Vec<Shape>,
    by_min_x: Vec<Shape>,
}

impl ReferenceSpatialIndex {
    /// Build the index from a shape list. Ordering is deterministic.
    pub fn build(shapes: Vec<Shape>) -> Self {
        let mut sorted = shapes.clone();
        sorted.sort_by(|a, b| {
            (a.bounds.min_x, a.bounds.min_y, a.id).cmp(&(b.bounds.min_x, b.bounds.min_y, b.id))
        });
        ReferenceSpatialIndex {
            shapes,
            by_min_x: sorted,
        }
    }

    pub fn size(&self) -> usize {
        self.shapes.len()
    }

    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// Query exact rectangle intersection in stable identity order.
    pub fn query(&self, area: &Rect) -> Vec<Shape> {
        let upper = self.first_index_with_min_x_above(area.max_x);
        let mut matches: Vec<Shape> = self.by_min_x[..upper]
            .iter()
            .copied()
            .filter(|shape| shape.bounds.intersects(area))
            .collect();
        matches.sort_by_key(|a| a.id);
        matches
    }

    fn first_index_with_min_x_above(&self, limit: i64) -> usize {
        let mut low = 0usize;
        let mut high = self.by_min_x.len();
        while low < high {
            let middle = (low + high) / 2;
            if self.by_min_x[middle].bounds.min_x <= limit {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }
}

/// Deterministic one-million-shape reference corpus shared by the baseline test and evidence.
pub struct MillionShapeBaseline;

impl MillionShapeBaseline {
    pub const SHAPE_COUNT: usize = 1_000_000;

    /// The deterministic corpus: shape `i` is `[4i,0]..[4i+2,2]` with identity `i`.
    pub fn shapes() -> Vec<Shape> {
        let mut shapes = Vec::with_capacity(Self::SHAPE_COUNT);
        for index in 0..Self::SHAPE_COUNT {
            let x = (index as i64)
                .checked_mul(4)
                .expect("million-shape baseline X overflow");
            shapes.push(Shape::new(
                ShapeId::of(index as i64),
                Rect::new(x, 0, x + 2, 2).expect("valid baseline rectangle"),
            ));
        }
        shapes
    }

    pub fn query_area() -> Rect {
        Rect::new(400, 0, 438, 2).expect("valid query area")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangle_arithmetic_rejects_overflow() {
        let rect = Rect::new(i64::MAX - 1, 0, i64::MAX, 1).unwrap();
        assert_eq!(
            rect.translated(2, 0),
            Err(GeometryError::XTranslationOverflow)
        );
        assert_eq!(
            Rect::new(i64::MAX, 0, i64::MAX, 1)
                .unwrap()
                .translated(1, 0),
            Err(GeometryError::XTranslationOverflow)
        );
        assert_eq!(
            Rect::new(0, i64::MAX, 1, i64::MAX)
                .unwrap()
                .translated(0, 1),
            Err(GeometryError::YTranslationOverflow)
        );
    }

    #[test]
    fn touching_rectangles_intersect_and_separated_ones_do_not() {
        let original = Rect::new(-10, -5, 10, 5).unwrap();
        assert!(original.intersects(&Rect::new(10, 5, 20, 10).unwrap()));
        assert!(!original.intersects(&Rect::new(11, 6, 20, 10).unwrap()));
    }

    #[test]
    fn invalid_rectangles_are_rejected() {
        assert_eq!(
            Rect::new(2, 0, 1, 1),
            Err(GeometryError::InvalidRectangle {
                min_x: 2,
                min_y: 0,
                max_x: 1,
                max_y: 1
            })
        );
        assert_eq!(
            Rect::new(2, 0, 1, 1).unwrap_err().to_string(),
            "invalid rectangle [2,0]..[1,1]"
        );
    }

    #[test]
    fn index_returns_identity_ordered_matches() {
        let shapes = vec![
            Shape::new(
                ShapeId(ObjectId::new(0, 9)),
                Rect::new(20, 20, 30, 30).unwrap(),
            ),
            Shape::new(
                ShapeId(ObjectId::new(0, 2)),
                Rect::new(0, 0, 10, 10).unwrap(),
            ),
            Shape::new(
                ShapeId(ObjectId::new(0, 7)),
                Rect::new(5, 5, 15, 15).unwrap(),
            ),
        ];
        let matches = ReferenceSpatialIndex::build(shapes).query(&Rect::new(8, 8, 25, 25).unwrap());
        let ids: Vec<u64> = matches.iter().map(|shape| shape.id.0.low).collect();
        assert_eq!(ids, vec![2, 7, 9]);
    }

    #[test]
    fn touching_shapes_match_and_separate_shapes_do_not_in_identity_order() {
        let shapes = vec![
            Shape::new(ShapeId::of(2), Rect::new(20, 0, 30, 10).unwrap()),
            Shape::new(ShapeId::of(0), Rect::new(0, 0, 10, 10).unwrap()),
            Shape::new(ShapeId::of(1), Rect::new(10, 0, 20, 10).unwrap()),
        ];
        let matches =
            ReferenceSpatialIndex::build(shapes).query(&Rect::new(10, 0, 19, 10).unwrap());
        let ids: Vec<u64> = matches.iter().map(|shape| shape.id.0.low).collect();
        assert_eq!(ids, vec![0, 1]);
    }

    #[test]
    fn translation_is_exact() {
        let moved = Rect::new(-10, -5, 10, 5)
            .unwrap()
            .translated(20, 30)
            .unwrap();
        assert_eq!(moved, Rect::new(10, 25, 30, 35).unwrap());
    }

    /// Recorded Rust/Java M1 baseline: 1,000,000 shapes, 10 matches, ids 100..=109.
    #[test]
    fn one_million_shape_query_matches_the_baseline() {
        let index = ReferenceSpatialIndex::build(MillionShapeBaseline::shapes());
        let matches = index.query(&MillionShapeBaseline::query_area());
        assert_eq!(index.size(), 1_000_000);
        assert_eq!(matches.len(), 10);
        let ids: Vec<u64> = matches.iter().map(|shape| shape.id.0.low).collect();
        assert_eq!(ids, (100..=109).collect::<Vec<u64>>());
    }
}
