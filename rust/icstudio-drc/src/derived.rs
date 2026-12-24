//! Derived layers: boolean and sizing operations over orthogonal geometry.
//!
//! Every operation takes and returns a set of axis-aligned rectangles and is
//! exact: results are computed on the input coordinates, never resampled.

use icstudio_project::Rect;

use crate::DrcError;

/// Rectangles covering the region where `keep(in_a, in_b)` holds. `keep`
/// must be false for a point outside both inputs.
pub(crate) fn combine(a: &[Rect], b: &[Rect], keep: fn(bool, bool) -> bool) -> Vec<Rect> {
    let mut xs: Vec<i64> = a
        .iter()
        .chain(b)
        .flat_map(|rect| [rect.min_x, rect.max_x])
        .collect();
    xs.sort_unstable();
    xs.dedup();
    let mut done = Vec::new();
    // Rectangles of the previous slab that may still grow to the right.
    let mut open: Vec<Rect> = Vec::new();
    for pair in xs.windows(2) {
        let (x0, x1) = (pair[0], pair[1]);
        let spans = |rects: &[Rect]| -> Vec<(i64, i64)> {
            rects
                .iter()
                .filter(|rect| rect.min_x <= x0 && rect.max_x >= x1 && rect.min_y < rect.max_y)
                .map(|rect| (rect.min_y, rect.max_y))
                .collect()
        };
        let (in_a, in_b) = (spans(a), spans(b));
        let mut ys: Vec<i64> = in_a
            .iter()
            .chain(&in_b)
            .flat_map(|&(low, high)| [low, high])
            .collect();
        ys.sort_unstable();
        ys.dedup();
        let mut slab: Vec<(i64, i64)> = Vec::new();
        for y in ys.windows(2) {
            let covered = |spans: &[(i64, i64)]| spans.iter().any(|&(l, h)| l <= y[0] && h >= y[1]);
            if keep(covered(&in_a), covered(&in_b)) {
                match slab.last_mut() {
                    Some(last) if last.1 == y[0] => last.1 = y[1],
                    _ => slab.push((y[0], y[1])),
                }
            }
        }
        let mut next = Vec::with_capacity(slab.len());
        for (min_y, max_y) in slab {
            let extended = open
                .iter()
                .position(|r| r.max_x == x0 && r.min_y == min_y && r.max_y == max_y);
            let mut rect = match extended {
                Some(index) => open.swap_remove(index),
                None => Rect {
                    min_x: x0,
                    min_y,
                    max_x: x0,
                    max_y,
                },
            };
            rect.max_x = x1;
            next.push(rect);
        }
        done.append(&mut open);
        open = next;
    }
    done.append(&mut open);
    done.sort_unstable_by_key(|r| (r.min_x, r.min_y, r.max_x, r.max_y));
    done
}

/// Square (Chebyshev) sizing: grows the region by `by` database units when
/// positive and shrinks it when negative.
pub(crate) fn size(rects: &[Rect], by: i64) -> Result<Vec<Rect>, DrcError> {
    let proper: Vec<Rect> = rects
        .iter()
        .copied()
        .filter(|r| r.min_x < r.max_x && r.min_y < r.max_y)
        .collect();
    if by >= 0 {
        return grow(&proper, by);
    }
    let Some(first) = proper.first() else {
        return Ok(Vec::new());
    };
    let bounds = proper.iter().fold(*first, |acc, r| Rect {
        min_x: acc.min_x.min(r.min_x),
        min_y: acc.min_y.min(r.min_y),
        max_x: acc.max_x.max(r.max_x),
        max_y: acc.max_y.max(r.max_y),
    });
    let margin = by.checked_neg().ok_or_else(overflow)?;
    let span = |low: i64, high: i64| i128::from(high) - i128::from(low);
    let narrowest = span(bounds.min_x, bounds.max_x).min(span(bounds.min_y, bounds.max_y));
    if 2 * i128::from(margin) >= narrowest {
        return Ok(Vec::new());
    }
    // Work about the origin so the temporary frame cannot overflow for a
    // region that sits near the edge of the coordinate range.
    let middle = |low: i64, high: i64| ((i128::from(low) + i128::from(high)) / 2) as i64;
    let (x, y) = (
        middle(bounds.min_x, bounds.max_x),
        middle(bounds.min_y, bounds.max_y),
    );
    let local = proper
        .iter()
        .map(|r| shift(r, -i128::from(x), -i128::from(y)))
        .collect::<Result<Vec<_>, _>>()?;
    // Shrinking a region is growing its complement and removing that.
    let frame = grow(
        &[shift(&bounds, -i128::from(x), -i128::from(y))?],
        margin.checked_mul(2).ok_or_else(overflow)?,
    )?;
    let outside = combine(&frame, &local, |a, b| a && !b);
    combine(&local, &grow(&outside, margin)?, |a, b| a && !b)
        .iter()
        .map(|r| shift(r, i128::from(x), i128::from(y)))
        .collect()
}

fn shift(rect: &Rect, x: i128, y: i128) -> Result<Rect, DrcError> {
    let moved =
        |value: i64, by: i128| i64::try_from(i128::from(value) + by).map_err(|_| overflow());
    Ok(Rect {
        min_x: moved(rect.min_x, x)?,
        min_y: moved(rect.min_y, y)?,
        max_x: moved(rect.max_x, x)?,
        max_y: moved(rect.max_y, y)?,
    })
}

fn grow(rects: &[Rect], by: i64) -> Result<Vec<Rect>, DrcError> {
    let grown = rects
        .iter()
        .map(|r| {
            Ok(Rect {
                min_x: r.min_x.checked_sub(by).ok_or_else(overflow)?,
                min_y: r.min_y.checked_sub(by).ok_or_else(overflow)?,
                max_x: r.max_x.checked_add(by).ok_or_else(overflow)?,
                max_y: r.max_y.checked_add(by).ok_or_else(overflow)?,
            })
        })
        .collect::<Result<Vec<_>, DrcError>>()?;
    Ok(combine(&grown, &[], |a, _| a))
}

fn overflow() -> DrcError {
    DrcError("derived layer sizing overflows signed 64-bit database units".to_string())
}
