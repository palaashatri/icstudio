//! Derived layers: boolean and sizing operations over orthogonal geometry.
//!
//! Every operation takes and returns a set of axis-aligned rectangles and is
//! exact: results are computed on the input coordinates, never resampled.

use std::collections::BTreeMap;

use icstudio_project::Rect;

use crate::DrcError;

/// Rectangles covering the region where `keep(in_a, in_b)` holds. `keep`
/// must be false for a point outside both inputs.
///
/// Fails once the result needs more than `limit` rectangles, or when the run
/// is cancelled.
pub(crate) fn combine(
    a: &[Rect],
    b: &[Rect],
    keep: fn(bool, bool) -> bool,
    limit: usize,
) -> Result<Vec<Rect>, DrcError> {
    // (x, input, y, change in the number of rectangles covering above y)
    let mut events: Vec<(i64, usize, i64, i64)> = Vec::new();
    for (input, rects) in [a, b].into_iter().enumerate() {
        for r in rects
            .iter()
            .filter(|r| r.min_x < r.max_x && r.min_y < r.max_y)
        {
            events.extend([
                (r.min_x, input, r.min_y, 1),
                (r.min_x, input, r.max_y, -1),
                (r.max_x, input, r.min_y, -1),
                (r.max_x, input, r.max_y, 1),
            ]);
        }
    }
    events.sort_unstable_by_key(|event| event.0);
    // Coverage changes by y across the current slab.
    let mut edges: BTreeMap<i64, [i64; 2]> = BTreeMap::new();
    let mut done = Vec::new();
    // Rectangles of the previous slab, by y, that may still grow to the right.
    let mut open: Vec<Rect> = Vec::new();
    let mut next_event = 0;
    while next_event < events.len() {
        if icstudio_geometry::cancel::requested() {
            return Err(DrcError(icstudio_geometry::cancel::CANCELLED.to_string()));
        }
        let x0 = events[next_event].0;
        while let Some(&(x, input, y, change)) = events.get(next_event)
            && x == x0
        {
            let edge = edges.entry(y).or_default();
            edge[input] += change;
            if *edge == [0, 0] {
                edges.remove(&y);
            }
            next_event += 1;
        }
        let Some(&(x1, ..)) = events.get(next_event) else {
            break;
        };
        let mut slab: Vec<(i64, i64)> = Vec::new();
        let mut count = [0i64; 2];
        let mut below = None;
        for (&y, change) in &edges {
            if let Some(low) = below
                && keep(count[0] > 0, count[1] > 0)
            {
                match slab.last_mut() {
                    Some(last) if last.1 == low => last.1 = y,
                    _ => slab.push((low, y)),
                }
            }
            count[0] += change[0];
            count[1] += change[1];
            below = Some(y);
        }
        let mut previous = std::mem::take(&mut open).into_iter().peekable();
        for (min_y, max_y) in slab {
            while let Some(rect) = previous.next_if(|rect| rect.min_y < min_y) {
                done.push(rect);
            }
            let mut rect = previous
                .next_if(|rect| rect.min_y == min_y && rect.max_y == max_y)
                .unwrap_or(Rect {
                    min_x: x0,
                    min_y,
                    max_x: x0,
                    max_y,
                });
            rect.max_x = x1;
            open.push(rect);
        }
        done.extend(previous);
        if done.len() + open.len() > limit {
            return Err(DrcError(
                "derived layers exceed their rectangle budget".to_string(),
            ));
        }
    }
    done.append(&mut open);
    done.sort_unstable_by_key(|r| (r.min_x, r.min_y, r.max_x, r.max_y));
    Ok(done)
}

/// Square (Chebyshev) sizing: grows the region by `by` database units when
/// positive and shrinks it when negative.
pub(crate) fn size(rects: &[Rect], by: i64, limit: usize) -> Result<Vec<Rect>, DrcError> {
    let proper: Vec<Rect> = rects
        .iter()
        .copied()
        .filter(|r| r.min_x < r.max_x && r.min_y < r.max_y)
        .collect();
    if by >= 0 {
        return grow(&proper, by, limit);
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
        limit,
    )?;
    let outside = combine(&frame, &local, |a, b| a && !b, limit)?;
    let grown = grow(&outside, margin, limit)?;
    combine(&local, &grown, |a, b| a && !b, limit)?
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

fn grow(rects: &[Rect], by: i64, limit: usize) -> Result<Vec<Rect>, DrcError> {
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
    combine(&grown, &[], |a, _| a, limit)
}

fn overflow() -> DrcError {
    DrcError("derived layer sizing overflows signed 64-bit database units".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
        Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    #[test]
    fn the_budget_and_cancellation_stop_the_sweep() {
        // 10 horizontal by 10 vertical strips cross in 100 squares.
        let across: Vec<Rect> = (0..10).map(|i| rect(0, 3 * i, 30, 3 * i + 1)).collect();
        let down: Vec<Rect> = (0..10).map(|i| rect(3 * i, 0, 3 * i + 1, 30)).collect();
        let and = |limit| combine(&across, &down, |a, b| a && b, limit);
        assert_eq!(and(100).unwrap().len(), 100);
        assert!(and(99).is_err());
        let token = std::sync::Arc::new(icstudio_geometry::cancel::Token::default());
        assert!(token.cancel());
        let stopped = icstudio_geometry::cancel::scoped(token, || and(100));
        assert_eq!(stopped.unwrap_err().0, icstudio_geometry::cancel::CANCELLED);
    }
}
