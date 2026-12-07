//! Flattening and geometric checks.
//!
//! The hierarchy is walked from the top cell, carrying the chain of instance
//! transforms. A leaf shape is mapped to absolute coordinates by applying the
//! chain from the innermost instance outwards. Every check then works on
//! absolute [`Rect`]s.
//!
//! Bounded reference implementation: paths and polygons are reduced to their
//! bounding rectangles (a path's extent includes half its width on each side),
//! so concave polygons are checked as if filled. Edge-to-edge spacing is the
//! exact rectangle-expansion test: two shapes violate when expanding one by
//! the rule value intersects the other.

use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::deck::{LayerSpec, Rule, RuleDeck, RuleKind};
use crate::{DrcError, DrcReport, Violation};

/// One absolute shape produced by flattening.
#[derive(Debug, Clone)]
struct FlatShape {
    layer: u16,
    datatype: u16,
    rect: Rect,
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
            RuleKind::MinWidth => check_min_width(rule, &shapes, &mut violations),
            RuleKind::MinSpacing => check_min_spacing(rule, &shapes, &mut violations),
            RuleKind::Enclosure => check_enclosure(rule, &shapes, &mut violations),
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
        let rect = map_rect(bounding_rect(&shape.geometry), chain)?;
        out.push(FlatShape {
            layer: shape.layer,
            datatype: shape.datatype,
            rect,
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

/// Bounding rectangle of the drawn geometry in cell coordinates.
fn bounding_rect(geometry: &Geometry) -> Rect {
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

fn check_min_width(rule: &Rule, shapes: &[FlatShape], out: &mut Vec<Violation>) {
    let spec = &rule.layers[0];
    for shape in shapes.iter().filter(|shape| on(shape, spec)) {
        let width = i128::from(shape.rect.max_x) - i128::from(shape.rect.min_x);
        let height = i128::from(shape.rect.max_y) - i128::from(shape.rect.min_y);
        if width < i128::from(rule.value) || height < i128::from(rule.value) {
            out.push(Violation {
                rule: rule.name.clone(),
                kind: rule.kind,
                layers: vec![spec.clone()],
                marker: shape.rect,
                cell: shape.cell.clone(),
                message: format!(
                    "min_width: shape is {width} x {height} DBU, below {} DBU",
                    rule.value
                ),
            });
        }
    }
}

fn check_min_spacing(rule: &Rule, shapes: &[FlatShape], out: &mut Vec<Violation>) {
    let first = &rule.layers[0];
    let second = &rule.layers[1];
    for (index, a) in shapes.iter().enumerate() {
        for b in &shapes[index + 1..] {
            let matches = (on(a, first) && on(b, second)) || (on(a, second) && on(b, first));
            if !matches {
                continue;
            }
            let gap_x = (i128::from(b.rect.min_x) - i128::from(a.rect.max_x))
                .max(i128::from(a.rect.min_x) - i128::from(b.rect.max_x));
            let gap_y = (i128::from(b.rect.min_y) - i128::from(a.rect.max_y))
                .max(i128::from(a.rect.min_y) - i128::from(b.rect.max_y));
            // Expand `a` by the rule value: it intersects `b` exactly when both
            // axis gaps are strictly below the value.
            if gap_x < i128::from(rule.value) && gap_y < i128::from(rule.value) {
                out.push(Violation {
                    rule: rule.name.clone(),
                    kind: rule.kind,
                    layers: vec![first.clone(), second.clone()],
                    marker: spacing_marker(a.rect, b.rect, rule.value),
                    cell: a.cell.clone(),
                    message: format!(
                        "min_spacing: shapes on {} and {} are closer than {} DBU",
                        first.name, second.name, rule.value
                    ),
                });
            }
        }
    }
}

/// Intersection of the first rectangle expanded by `value` with the second.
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

fn check_enclosure(rule: &Rule, shapes: &[FlatShape], out: &mut Vec<Violation>) {
    let enclosing_spec = &rule.layers[0];
    let enclosed_spec = &rule.layers[1];
    let enclosing: Vec<&FlatShape> = shapes
        .iter()
        .filter(|shape| on(shape, enclosing_spec))
        .collect();
    for shape in shapes.iter().filter(|shape| on(shape, enclosed_spec)) {
        let contained = enclosing
            .iter()
            .any(|outer| encloses(outer.rect, shape.rect, rule.value));
        if !contained {
            out.push(Violation {
                rule: rule.name.clone(),
                kind: rule.kind,
                layers: vec![enclosing_spec.clone(), enclosed_spec.clone()],
                marker: shape.rect,
                cell: shape.cell.clone(),
                message: format!(
                    "enclosure: {} is not inside {} by {} DBU on all sides",
                    enclosed_spec.name, enclosing_spec.name, rule.value
                ),
            });
        }
    }
}

/// Whether `inner` fits inside `outer` shrunk by `margin` on every side.
fn encloses(outer: Rect, inner: Rect, margin: i64) -> bool {
    let margin = i128::from(margin);
    i128::from(inner.min_x) >= i128::from(outer.min_x) + margin
        && i128::from(inner.max_x) <= i128::from(outer.max_x) - margin
        && i128::from(inner.min_y) >= i128::from(outer.min_y) + margin
        && i128::from(inner.max_y) <= i128::from(outer.max_y) - margin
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
