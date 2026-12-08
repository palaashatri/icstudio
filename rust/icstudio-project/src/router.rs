//! Grid-based maze router over the M3 layout model (prototype).
//!
//! A deterministic single-layer Manhattan A* router for analog layout
//! automation: it routes one net between two or more terminals inside a
//! [`LayoutCell`] and emits [`Geometry::Path`] segments with the requested
//! wire width.
//!
//! # Routing model
//!
//! - The routing lattice is the set of points whose coordinates are multiples
//!   of [`RouterOptions::grid`] database units (DBU). Terminals must lie on it;
//!   [`RouterError::OffGrid`] names the offending point otherwise.
//! - Moves are single-grid Manhattan steps, so every coordinate stays an
//!   integer number of DBU.
//! - A wire is the lattice centerline drawn with [`RouterOptions::width`].
//!   Clearance is edge-to-edge: a wire edge must stay at least
//!   [`RouterOptions::clearance`] DBU from any obstacle edge, so the
//!   centerline keeps `clearance + ceil(width / 2)` DBU from solid obstacles.
//!   The test is Euclidean on the centerline segment, which is exact for
//!   axis-aligned wires except at diagonal corners where it is conservative.
//! - Obstacles are the cell shapes on [`RouterOptions::layer`] (any datatype)
//!   plus the optional existing-routing geometries. Rectangles are exact; path
//!   segments are expanded by half their width; polygons are conservatively
//!   treated as their bounding box.
//!
//! # Determinism
//!
//! Neighbors expand in the fixed order North, East, South, West. A* orders
//! candidates by `(f, insertion sequence)`, so equal-cost states pop in the
//! order they were first discovered; two identical runs produce identical
//! routes.
//!
//! # Multi-terminal nets
//!
//! Terminals are connected in input order. The first leg joins `terminals[1]`
//! to `terminals[0]`; each later terminal is connected to the nearest lattice
//! node of the growing routing tree (Manhattan distance, ties to the smaller
//! `y`, then the smaller `x`). This is a greedy Steiner heuristic: it reuses
//! the tree trunk but can be suboptimal, and a leg that cannot reach the
//! nearest tree point fails without trying farther ones.
//!
//! # Bounded scope
//!
//! Single routing layer, Manhattan moves only, no vias, no rip-up or
//! rerouting, no congestion or timing costs, no net ordering. Same-net legs
//! may overlap earlier legs; the existing-routing set is the only cross-net
//! obstacle. The search is unbounded in space and stops at
//! [`RouterOptions::max_expansions`] expanded states per terminal pair, which
//! is the documented way an unroutable net is reported.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use crate::layout::{Geometry, LayoutCell, LayoutShape, Rect};

/// Options for one [`route_net`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterOptions {
    /// Layer the route is drawn on; also the only layer whose cell shapes block.
    pub layer: u16,
    /// Datatype recorded by [`RouteResult::shapes`].
    pub datatype: u16,
    /// Routing lattice pitch in database units. Must be positive.
    pub grid: i64,
    /// Wire width in database units. Must be non-negative.
    pub width: i64,
    /// Edge-to-edge clearance in database units. Must be non-negative.
    pub clearance: i64,
    /// Extra A* cost, counted in grid steps, for every direction change.
    /// Must be non-negative.
    pub bend_penalty: i64,
    /// Maximum number of A* states expanded per terminal pair.
    pub max_expansions: usize,
}

impl RouterOptions {
    /// Validate the options and return the centerline-to-obstacle margin
    /// `clearance + ceil(width / 2)`.
    fn margin(&self) -> Result<i64, RouterError> {
        if self.grid <= 0 {
            return Err(RouterError::InvalidOptions(format!(
                "grid must be positive, found {}",
                self.grid
            )));
        }
        if self.width < 0 {
            return Err(RouterError::InvalidOptions(format!(
                "width must be non-negative, found {}",
                self.width
            )));
        }
        if self.clearance < 0 {
            return Err(RouterError::InvalidOptions(format!(
                "clearance must be non-negative, found {}",
                self.clearance
            )));
        }
        if self.bend_penalty < 0 {
            return Err(RouterError::InvalidOptions(format!(
                "bend penalty must be non-negative, found {}",
                self.bend_penalty
            )));
        }
        self.clearance
            .checked_add(half_width(self.width))
            .ok_or_else(|| {
                RouterError::InvalidOptions("clearance + ceil(width / 2) overflows i64".to_string())
            })
    }
}

/// One routed net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteResult {
    /// Maximal straight wire runs, each a [`Geometry::Path`] with the
    /// requested width and only its two endpoints as points.
    pub segments: Vec<Geometry>,
    /// Total centerline length in database units.
    pub length: i64,
    /// Number of direction changes inside routed legs; the junction between
    /// two legs of a multi-terminal net is not counted.
    pub bends: usize,
    /// Total number of A* states expanded across all legs.
    pub expansions: usize,
}

impl RouteResult {
    /// Bind the segments to a layer/datatype for insertion into a
    /// [`LayoutCell`].
    pub fn shapes(&self, layer: u16, datatype: u16) -> Vec<LayoutShape> {
        self.segments
            .iter()
            .map(|geometry| LayoutShape {
                layer,
                datatype,
                geometry: geometry.clone(),
            })
            .collect()
    }
}

/// Failure of [`route_net`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterError {
    /// The options are outside the documented ranges.
    InvalidOptions(String),
    /// A net needs at least two terminals.
    TooFewTerminals(usize),
    /// A terminal is not on the routing lattice.
    OffGrid { point: (i64, i64), grid: i64 },
    /// A terminal is within clearance of an obstacle.
    BlockedTerminal { terminal: (i64, i64) },
    /// No path was found between a terminal and its tree point within the
    /// expansion cap (the search may also have exhausted its frontier).
    Unroutable {
        from: (i64, i64),
        to: (i64, i64),
        max_expansions: usize,
    },
}

impl std::fmt::Display for RouterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RouterError::InvalidOptions(message) => {
                write!(f, "invalid router options: {message}")
            }
            RouterError::TooFewTerminals(count) => {
                write!(f, "a net needs at least 2 terminals, found {count}")
            }
            RouterError::OffGrid { point, grid } => write!(
                f,
                "terminal ({}, {}) is not on the {grid}-DBU routing grid",
                point.0, point.1
            ),
            RouterError::BlockedTerminal { terminal } => write!(
                f,
                "terminal ({}, {}) is within clearance of an obstacle",
                terminal.0, terminal.1
            ),
            RouterError::Unroutable {
                from,
                to,
                max_expansions,
            } => write!(
                f,
                "no route between terminal ({}, {}) and ({}, {}) within {max_expansions} expansions",
                from.0, from.1, to.0, to.1
            ),
        }
    }
}

impl std::error::Error for RouterError {}

/// Route one net between two or more terminals on the routing layer of
/// `cell`.
///
/// Existing obstacles come from the cell's shapes on `options.layer`;
/// `existing` is prior routing of other nets and is treated as an obstacle
/// too. The result's segments are emitted from the tree connection point to
/// the newly connected terminal.
pub fn route_net(
    cell: &LayoutCell,
    terminals: &[(i64, i64)],
    options: &RouterOptions,
    existing: &[Geometry],
) -> Result<RouteResult, RouterError> {
    let margin = options.margin()?;
    if terminals.len() < 2 {
        return Err(RouterError::TooFewTerminals(terminals.len()));
    }
    for &point in terminals {
        if point.0.rem_euclid(options.grid) != 0 || point.1.rem_euclid(options.grid) != 0 {
            return Err(RouterError::OffGrid {
                point,
                grid: options.grid,
            });
        }
    }

    let mut obstacles: Vec<Rect> = Vec::new();
    for shape in &cell.shapes {
        if shape.layer == options.layer {
            obstacles.extend(geometry_rects(&shape.geometry));
        }
    }
    for geometry in existing {
        obstacles.extend(geometry_rects(geometry));
    }
    for &terminal in terminals {
        if obstacles
            .iter()
            .any(|rect| segment_too_close(terminal, terminal, rect, margin))
        {
            return Err(RouterError::BlockedTerminal { terminal });
        }
    }

    let search = Search {
        grid: options.grid,
        bend_penalty: options.bend_penalty,
        max_expansions: options.max_expansions,
        obstacles: &obstacles,
        margin,
    };
    let mut tree: BTreeSet<(i64, i64)> = BTreeSet::new();
    tree.insert(terminals[0]);
    let mut result = RouteResult {
        segments: Vec::new(),
        length: 0,
        bends: 0,
        expansions: 0,
    };
    for &terminal in &terminals[1..] {
        let target = nearest_tree_point(&tree, terminal);
        if target == terminal {
            continue;
        }
        let Some((mut points, expansions)) = search.route(terminal, target) else {
            return Err(RouterError::Unroutable {
                from: terminal,
                to: target,
                max_expansions: options.max_expansions,
            });
        };
        result.expansions = result.expansions.saturating_add(expansions);
        tree.extend(points.iter().copied());
        // Emit the leg from the tree connection point to the new terminal.
        points.reverse();
        push_path_segments(
            &points,
            options.width,
            &mut result.segments,
            &mut result.length,
            &mut result.bends,
        );
    }
    Ok(result)
}

/// Nearest lattice node of the tree: minimum Manhattan distance, ties to the
/// smaller `y`, then the smaller `x`.
fn nearest_tree_point(tree: &BTreeSet<(i64, i64)>, point: (i64, i64)) -> (i64, i64) {
    tree.iter()
        .min_by_key(|candidate| {
            let distance = candidate
                .0
                .abs_diff(point.0)
                .saturating_add(candidate.1.abs_diff(point.1));
            (distance, candidate.1, candidate.0)
        })
        .copied()
        .expect("the routing tree always contains at least one point")
}

/// Split a lattice walk into maximal straight runs and accumulate length and
/// bends. Each run becomes a two-point [`Geometry::Path`].
fn push_path_segments(
    points: &[(i64, i64)],
    width: i64,
    segments: &mut Vec<Geometry>,
    length: &mut i64,
    bends: &mut usize,
) {
    if points.len() < 2 {
        return;
    }
    let mut run_start = 0usize;
    let mut previous = step_direction(points[0], points[1]);
    for (index, pair) in points.windows(2).enumerate().skip(1) {
        let current = step_direction(pair[0], pair[1]);
        if current != previous {
            segments.push(Geometry::Path {
                points: vec![points[run_start], points[index]],
                width,
            });
            *bends += 1;
            run_start = index;
            previous = current;
        }
    }
    segments.push(Geometry::Path {
        points: vec![points[run_start], points[points.len() - 1]],
        width,
    });
    for pair in points.windows(2) {
        let step = i64::try_from(
            pair[0]
                .0
                .abs_diff(pair[1].0)
                .saturating_add(pair[0].1.abs_diff(pair[1].1)),
        )
        .unwrap_or(i64::MAX);
        *length = length.saturating_add(step);
    }
}

/// Unit direction between two lattice points.
fn step_direction(from: (i64, i64), to: (i64, i64)) -> (i64, i64) {
    ((to.0 - from.0).signum(), (to.1 - from.1).signum())
}

/// `ceil(width / 2)` for a non-negative width, without overflowing at
/// `i64::MAX`.
fn half_width(width: i64) -> i64 {
    width / 2 + width % 2
}

/// Solid rectangles covered by a geometry.
///
/// Rectangles are exact. Path segments are the segment box expanded by half
/// the path width (ceil, so odd widths stay conservative). Polygons are
/// conservatively replaced by their bounding box.
fn geometry_rects(geometry: &Geometry) -> Vec<Rect> {
    match geometry {
        Geometry::Rectangle(rect) => vec![*rect],
        Geometry::Path { points, width } => {
            let half = half_width((*width).max(0));
            points
                .windows(2)
                .map(|pair| {
                    let (a, b) = (pair[0], pair[1]);
                    let min_x = a.0.min(b.0);
                    let max_x = a.0.max(b.0);
                    let min_y = a.1.min(b.1);
                    let max_y = a.1.max(b.1);
                    if a.1 == b.1 {
                        Rect {
                            min_x,
                            min_y: min_y.saturating_sub(half),
                            max_x,
                            max_y: max_y.saturating_add(half),
                        }
                    } else if a.0 == b.0 {
                        Rect {
                            min_x: min_x.saturating_sub(half),
                            min_y,
                            max_x: max_x.saturating_add(half),
                            max_y,
                        }
                    } else {
                        Rect {
                            min_x: min_x.saturating_sub(half),
                            min_y: min_y.saturating_sub(half),
                            max_x: max_x.saturating_add(half),
                            max_y: max_y.saturating_add(half),
                        }
                    }
                })
                .collect()
        }
        Geometry::Polygon(points) => {
            if points.is_empty() {
                return Vec::new();
            }
            let min_x = points.iter().map(|point| point.0).min().expect("non-empty");
            let max_x = points.iter().map(|point| point.0).max().expect("non-empty");
            let min_y = points.iter().map(|point| point.1).min().expect("non-empty");
            let max_y = points.iter().map(|point| point.1).max().expect("non-empty");
            vec![Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            }]
        }
    }
}

/// Whether the centerline segment `from..to` keeps less than `required` DBU
/// from `rect`.
///
/// Euclidean distance between the segment and the rectangle, computed in
/// `i128` so extreme coordinates cannot overflow. For a wire of width `w`
/// with edge-to-edge clearance `c`, `required` is `c + ceil(w / 2)`; this is
/// exact for axis-aligned wires except at diagonal corners, where it is
/// conservative.
fn segment_too_close(from: (i64, i64), to: (i64, i64), rect: &Rect, required: i64) -> bool {
    let min_x = i128::from(from.0.min(to.0));
    let max_x = i128::from(from.0.max(to.0));
    let min_y = i128::from(from.1.min(to.1));
    let max_y = i128::from(from.1.max(to.1));
    let gap_x = (i128::from(rect.min_x) - max_x)
        .max(min_x - i128::from(rect.max_x))
        .max(0);
    let gap_y = (i128::from(rect.min_y) - max_y)
        .max(min_y - i128::from(rect.max_y))
        .max(0);
    let required = i128::from(required);
    gap_x * gap_x + gap_y * gap_y < required * required
}

/// Lattice step order: North, East, South, West. Fixed for determinism.
const STEPS: [(i64, i64); 4] = [(0, 1), (1, 0), (0, -1), (-1, 0)];
/// Direction value of the start state, before any move.
const NO_DIRECTION: u8 = 4;

/// A* state: lattice node plus the direction used to enter it (needed for the
/// bend penalty).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    x: i64,
    y: i64,
    direction: u8,
}

/// Open-set entry. Ordered as a min-heap on `(estimate, sequence)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Candidate {
    estimate: i64,
    cost: i64,
    sequence: u64,
    state: State,
}

impl Ord for Candidate {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed for a min-heap; equal estimates pop oldest first.
        other
            .estimate
            .cmp(&self.estimate)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

impl PartialOrd for Candidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One A* configuration shared by all legs of a net.
struct Search<'a> {
    grid: i64,
    bend_penalty: i64,
    max_expansions: usize,
    obstacles: &'a [Rect],
    margin: i64,
}

impl Search<'_> {
    /// Shortest path from `from` to `to` as lattice points plus the number of
    /// expanded states, or `None` when the cap or the frontier stops it.
    fn route(&self, from: (i64, i64), to: (i64, i64)) -> Option<(Vec<(i64, i64)>, usize)> {
        if from == to {
            return Some((vec![from], 0));
        }
        let start = State {
            x: from.0,
            y: from.1,
            direction: NO_DIRECTION,
        };
        let mut best: BTreeMap<State, i64> = BTreeMap::new();
        let mut came_from: BTreeMap<State, State> = BTreeMap::new();
        let mut open: BinaryHeap<Candidate> = BinaryHeap::new();
        let mut sequence: u64 = 0;
        best.insert(start, 0);
        open.push(Candidate {
            estimate: heuristic(from, to, self.grid),
            cost: 0,
            sequence,
            state: start,
        });
        sequence += 1;
        let mut expansions = 0usize;
        while let Some(candidate) = open.pop() {
            if best.get(&candidate.state).copied() != Some(candidate.cost) {
                continue;
            }
            expansions += 1;
            if expansions > self.max_expansions {
                return None;
            }
            if (candidate.state.x, candidate.state.y) == to {
                let points = reconstruct(&came_from, candidate.state, start);
                return Some((points, expansions));
            }
            for (index, &(dx, dy)) in STEPS.iter().enumerate() {
                let (Some(step_x), Some(step_y)) =
                    (dx.checked_mul(self.grid), dy.checked_mul(self.grid))
                else {
                    continue;
                };
                let (Some(next_x), Some(next_y)) = (
                    candidate.state.x.checked_add(step_x),
                    candidate.state.y.checked_add(step_y),
                ) else {
                    continue;
                };
                if self.blocked((candidate.state.x, candidate.state.y), (next_x, next_y)) {
                    continue;
                }
                let direction = index as u8;
                let mut cost = candidate.cost.saturating_add(1);
                if candidate.state.direction != NO_DIRECTION
                    && candidate.state.direction != direction
                {
                    cost = cost.saturating_add(self.bend_penalty);
                }
                let next = State {
                    x: next_x,
                    y: next_y,
                    direction,
                };
                if let Some(&known) = best.get(&next)
                    && known <= cost
                {
                    continue;
                }
                best.insert(next, cost);
                came_from.insert(next, candidate.state);
                open.push(Candidate {
                    estimate: cost.saturating_add(heuristic((next_x, next_y), to, self.grid)),
                    cost,
                    sequence,
                    state: next,
                });
                sequence += 1;
            }
        }
        None
    }

    fn blocked(&self, from: (i64, i64), to: (i64, i64)) -> bool {
        self.obstacles
            .iter()
            .any(|rect| segment_too_close(from, to, rect, self.margin))
    }
}

/// Admissible Manhattan heuristic in grid steps.
fn heuristic(from: (i64, i64), to: (i64, i64), grid: i64) -> i64 {
    let distance = from.0.abs_diff(to.0).saturating_add(from.1.abs_diff(to.1));
    let steps = distance / grid as u64;
    i64::try_from(steps).unwrap_or(i64::MAX)
}

/// Walk predecessors from the goal back to the start and return the path in
/// start-to-goal order.
fn reconstruct(came_from: &BTreeMap<State, State>, goal: State, start: State) -> Vec<(i64, i64)> {
    let mut points = vec![(goal.x, goal.y)];
    let mut current = goal;
    while current != start {
        let previous = came_from
            .get(&current)
            .copied()
            .expect("every reached state except the start has a predecessor");
        points.push((previous.x, previous.y));
        current = previous;
    }
    points.reverse();
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_cell(name: &str) -> LayoutCell {
        LayoutCell {
            name: name.to_string(),
            shapes: Vec::new(),
            instances: Vec::new(),
        }
    }

    fn rectangle(layer: u16, rect: Rect) -> LayoutShape {
        LayoutShape {
            layer,
            datatype: 0,
            geometry: Geometry::Rectangle(rect),
        }
    }

    fn options() -> RouterOptions {
        RouterOptions {
            layer: 1,
            datatype: 0,
            grid: 10,
            width: 4,
            clearance: 2,
            bend_penalty: 0,
            max_expansions: 1_000_000,
        }
    }

    /// Every wire span of the result as `(from, to)` pairs, one per straight
    /// run between recorded path points.
    fn wire_pairs(result: &RouteResult) -> Vec<((i64, i64), (i64, i64))> {
        let mut pairs = Vec::new();
        for segment in &result.segments {
            let Geometry::Path { points, .. } = segment else {
                panic!("router emitted a non-path segment: {segment:?}");
            };
            pairs.extend(points.windows(2).map(|pair| (pair[0], pair[1])));
        }
        pairs
    }

    fn path_points(result: &RouteResult) -> Vec<(i64, i64)> {
        let mut points = Vec::new();
        for segment in &result.segments {
            let Geometry::Path {
                points: segment_points,
                ..
            } = segment
            else {
                panic!("router emitted a non-path segment: {segment:?}");
            };
            points.extend(segment_points.iter().copied());
        }
        points
    }

    #[test]
    fn straight_two_pin_route_on_empty_space() {
        let result = route_net(&empty_cell("EMPTY"), &[(0, 0), (100, 0)], &options(), &[]).unwrap();
        assert_eq!(
            result.segments,
            vec![Geometry::Path {
                points: vec![(0, 0), (100, 0)],
                width: 4,
            }]
        );
        assert_eq!(result.length, 100);
        assert_eq!(result.bends, 0);
        assert!(result.expansions > 0);
    }

    #[test]
    fn routes_around_a_rectangular_obstacle() {
        let obstacle = Rect::new(40, -20, 60, 20).unwrap();
        let cell = LayoutCell {
            name: "OBSTACLE".to_string(),
            shapes: vec![rectangle(1, obstacle)],
            instances: Vec::new(),
        };
        let mut options = options();
        options.bend_penalty = 5;
        let result = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap();
        // A 30-DBU vertical detour above (or below) the obstacle is the
        // shortest: 100 + 2 * 30.
        assert_eq!(result.length, 160);
        assert_eq!(result.bends, 2);
        let margin = options.clearance + half_width(options.width);
        for (from, to) in wire_pairs(&result) {
            assert!(
                !segment_too_close(from, to, &obstacle, margin),
                "wire {from:?}..{to:?} violates clearance"
            );
        }
        let points = path_points(&result);
        assert_eq!(points.first(), Some(&(0, 0)));
        assert_eq!(points.last(), Some(&(100, 0)));
    }

    #[test]
    fn clearance_is_respected() {
        let obstacle = Rect::new(40, -20, 60, 20).unwrap();
        let cell = LayoutCell {
            name: "OBSTACLE".to_string(),
            shapes: vec![rectangle(1, obstacle)],
            instances: Vec::new(),
        };
        let mut options = options();
        options.clearance = 12;
        options.bend_penalty = 5;
        let result = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap();
        let margin = options.clearance + half_width(options.width);
        // Clearance 12 needs y = 40, so 100 + 2 * 40.
        assert_eq!(result.length, 180);
        for (from, to) in wire_pairs(&result) {
            assert!(
                !segment_too_close(from, to, &obstacle, margin),
                "wire {from:?}..{to:?} violates the 12-DBU clearance"
            );
        }
        // The direct connection would violate it.
        assert!(segment_too_close((0, 0), (100, 0), &obstacle, margin));
    }

    #[test]
    fn existing_routing_is_treated_as_an_obstacle() {
        let existing = [Geometry::Path {
            points: vec![(50, -30), (50, 30)],
            width: 10,
        }];
        // The existing 10-wide vertical wire is solid over x 45..=55.
        let wall = Rect::new(45, -30, 55, 30).unwrap();
        let mut options = options();
        options.bend_penalty = 5;
        let result = route_net(
            &empty_cell("EMPTY"),
            &[(0, 0), (100, 0)],
            &options,
            &existing,
        )
        .unwrap();
        // Detour at y = 40: 100 + 2 * 40.
        assert_eq!(result.length, 180);
        assert_eq!(result.bends, 2);
        let margin = options.clearance + half_width(options.width);
        for (from, to) in wire_pairs(&result) {
            assert!(
                !segment_too_close(from, to, &wall, margin),
                "wire {from:?}..{to:?} violates clearance to existing routing"
            );
        }
    }

    #[test]
    fn multi_terminal_net_connects_every_terminal() {
        let terminals = [(0, 0), (100, 0), (100, 100)];
        let result = route_net(&empty_cell("EMPTY"), &terminals, &options(), &[]).unwrap();
        // t1 joins t0 (100 DBU), then t2 joins the tree at (100, 0) (100 DBU).
        assert_eq!(result.length, 200);
        assert_eq!(result.bends, 0);
        assert_eq!(result.segments.len(), 2);
        let points: BTreeSet<(i64, i64)> = path_points(&result).into_iter().collect();
        for terminal in terminals {
            assert!(
                points.contains(&terminal),
                "terminal {terminal:?} is not on the routed tree"
            );
        }
    }

    #[test]
    fn fully_walled_target_is_unroutable() {
        let walls = [
            Rect::new(80, -50, 90, 50).unwrap(),
            Rect::new(110, -50, 120, 50).unwrap(),
            Rect::new(80, 50, 120, 60).unwrap(),
            Rect::new(80, -60, 120, -50).unwrap(),
        ];
        let cell = LayoutCell {
            name: "WALLED".to_string(),
            shapes: walls.iter().map(|rect| rectangle(1, *rect)).collect(),
            instances: Vec::new(),
        };
        let mut options = options();
        options.max_expansions = 500;
        let error = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap_err();
        assert_eq!(
            error,
            RouterError::Unroutable {
                from: (100, 0),
                to: (0, 0),
                max_expansions: 500,
            }
        );
        let message = error.to_string();
        assert!(message.contains("(100, 0)"), "{message}");
        assert!(message.contains("500"), "{message}");
    }

    #[test]
    fn identical_runs_produce_identical_routes() {
        let obstacle = Rect::new(40, -20, 60, 20).unwrap();
        let cell = LayoutCell {
            name: "OBSTACLE".to_string(),
            shapes: vec![rectangle(1, obstacle)],
            instances: Vec::new(),
        };
        let mut options = options();
        options.bend_penalty = 3;
        let first = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap();
        let second = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap();
        assert_eq!(first, second);
        assert_eq!(format!("{first:?}"), format!("{second:?}"));

        let terminals = [(0, 0), (100, 0), (50, 100)];
        let first = route_net(&empty_cell("EMPTY"), &terminals, &options, &[]).unwrap();
        let second = route_net(&empty_cell("EMPTY"), &terminals, &options, &[]).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn segments_are_paths_on_the_requested_layer_and_width() {
        let options = options();
        let result = route_net(
            &empty_cell("EMPTY"),
            &[(0, 0), (100, 0), (100, 50)],
            &options,
            &[],
        )
        .unwrap();
        let shapes = result.shapes(options.layer, options.datatype);
        assert_eq!(shapes.len(), 2);
        for shape in &shapes {
            assert_eq!(shape.layer, 1);
            assert_eq!(shape.datatype, 0);
            shape.validate().unwrap();
            let Geometry::Path { width, .. } = &shape.geometry else {
                panic!("router emitted a non-path segment: {:?}", shape.geometry);
            };
            assert_eq!(*width, 4);
        }
    }

    #[test]
    fn shapes_on_other_layers_do_not_block() {
        let cell = LayoutCell {
            name: "OTHER".to_string(),
            shapes: vec![rectangle(2, Rect::new(40, -20, 60, 20).unwrap())],
            instances: Vec::new(),
        };
        let result = route_net(&cell, &[(0, 0), (100, 0)], &options(), &[]).unwrap();
        assert_eq!(
            result.segments,
            vec![Geometry::Path {
                points: vec![(0, 0), (100, 0)],
                width: 4,
            }]
        );
    }

    #[test]
    fn off_grid_terminal_is_rejected() {
        let error =
            route_net(&empty_cell("EMPTY"), &[(0, 0), (105, 0)], &options(), &[]).unwrap_err();
        assert_eq!(
            error,
            RouterError::OffGrid {
                point: (105, 0),
                grid: 10,
            }
        );
    }

    #[test]
    fn a_net_needs_two_terminals_and_valid_options() {
        let error = route_net(&empty_cell("EMPTY"), &[(0, 0)], &options(), &[]).unwrap_err();
        assert_eq!(error, RouterError::TooFewTerminals(1));

        let mut bad = options();
        bad.grid = 0;
        assert!(matches!(
            route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]),
            Err(RouterError::InvalidOptions(_))
        ));

        let mut bad = options();
        bad.clearance = -1;
        assert!(matches!(
            route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]),
            Err(RouterError::InvalidOptions(_))
        ));
    }
}
