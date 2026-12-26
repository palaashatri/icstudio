//! Grid-based maze router over the M3 layout model (prototype).
//!
//! A deterministic Manhattan A* router for analog layout automation: it
//! routes nets between their terminals inside a [`LayoutCell`] on a stack of
//! routing layers, optionally through vias, and emits [`Geometry::Path`] wire
//! segments with the requested wire width plus square [`Geometry::Rectangle`]
//! via shapes. [`route_nets`] adds batch routing with rip-up and reroute.
//!
//! # Routing model
//!
//! - The routing lattice is the set of points whose coordinates are multiples
//!   of [`RouterOptions::grid`] database units (DBU). Terminals must lie on it;
//!   [`RouterError::OffGrid`] names the offending point otherwise.
//! - Moves are single-grid Manhattan steps, so every coordinate stays an
//!   integer number of DBU.
//! - A wire is the lattice centerline drawn with its layer's effective
//!   width: [`RoutingLayer::width`] when set, else [`RouterOptions::width`].
//!   Clearance is edge-to-edge: a wire edge must stay at least its layer's
//!   effective clearance ([`RoutingLayer::clearance`] when set, else
//!   [`RouterOptions::clearance`]) DBU from any obstacle edge, so the
//!   centerline keeps `effective_clearance + ceil(effective_width / 2)` DBU
//!   from solid obstacles on that layer. The test is Euclidean on the
//!   centerline segment, which is exact for axis-aligned wires except at
//!   diagonal corners where it is conservative. With no per-layer overrides
//!   every layer's effective margin is the legacy global one, so geometry is
//!   byte-identical to the pre-override router. Per-layer clearance applies
//!   to this track-to-obstacle/step geometry only (including the terminal
//!   check on the terminal layer); via sites keep using
//!   [`ViaSpec::spacing`], which no override changes.
//! - Obstacles are the cell shapes on each routing layer (any datatype) plus
//!   the existing routing of other nets on that layer. Rectangles are exact;
//!   path segments are expanded by half their width; polygons are
//!   conservatively treated as their bounding box.
//!
//! # Layers and vias
//!
//! - [`RouterOptions::layers`] is the layer stack from bottom to top. The
//!   first entry is the *terminal layer*: terminals are checked there and the
//!   growing routing tree starts there; other layers are reached through
//!   vias. When `layers` is empty the legacy `layer`/`datatype` pair forms a
//!   single-layer stack, so old callers keep their exact behaviour.
//! - A via transition is allowed between two layers that are adjacent in the
//!   stack and match [`ViaSpec::from_layer`]/[`ViaSpec::to_layer`] of any entry
//!   in [`RouterOptions::vias`] in either direction. Duplicate unordered
//!   `(from_layer, to_layer)` pairs are rejected as invalid options.
//! - A via is the `size x size` square centred on the lattice point,
//!   `[x - floor(size/2), x - floor(size/2) + size]` on both axes. The site is
//!   clear when, on both connected layers, the square keeps at least
//!   [`ViaSpec::spacing`] DBU edge-to-edge from every obstacle. `spacing` is
//!   the via-specific clearance; wire clearance does not apply to the square.
//! - The via square is emitted on the layer being *entered* (with that
//!   layer's datatype) and costs [`RouterOptions::via_cost`] with no length.
//! - Moving against a layer's [`RoutingLayer::preferred_direction`] costs one
//!   extra unit per step. The penalty only applies when the stack has at
//!   least two layers: with a single layer the preference is ignored, which
//!   keeps single-layer behaviour unchanged.
//! - A via resets the travel direction, so the step after a via is not a
//!   bend.
//! - Per-layer overrides on the stack are surface-supplied
//!   refinements only: a surface may derive them from an attached
//!   LEF library (directions, widths, clearances and CUT-derived
//!   via sizes) or, when no LEF is attached, from a canonical PDK
//!   technology (directions, widths and clearances; via sizes stay
//!   synthesized and pitch is not consumed). The router core here
//!   consumes only the resulting `RoutingLayer`/`ViaSpec` values
//!   and is unchanged by either source.
//!
//! # Determinism
//!
//! Neighbors expand in the fixed order North, East, South, West, then via
//! transitions in ascending target-layer order. A* orders candidates by
//! `(f, insertion sequence)`, so equal-cost states pop in the order they were
//! first discovered; two identical runs produce identical routes.
//!
//! # Multi-terminal nets
//!
//! Terminals are connected in input order. The first leg joins `terminals[1]`
//! to `terminals[0]`; each later terminal is connected to the nearest lattice
//! node of the growing routing tree (Manhattan distance, ties to the smaller
//! `y`, then the smaller `x`, then the smaller layer index). This is a greedy
//! Steiner heuristic: it reuses the tree trunk but can be suboptimal, and a
//! leg that cannot reach the nearest tree point fails without trying farther
//! ones.
//!
//! # Batch routing: rip-up and reroute
//!
//! [`route_nets`] routes nets in ascending net-index order; a lower index has
//! higher priority. When a net fails with [`RouterError::Unroutable`], one
//! rip-up iteration:
//!
//! 1. computes the failed net's *search region*: the bounding box of its
//!    terminals expanded by `grid + max_layer_margin`, the largest effective
//!    per-layer margin (`clearance + ceil(width / 2)` for that layer, which
//!    is the global margin on every layer when no overrides are set);
//! 2. picks the single lowest-priority (highest-index) routed net whose
//!    emitted shapes' bounding boxes intersect that region;
//! 3. rips it up, retries the failed net, then reroutes the ripped net.
//!
//! Iterations stop at [`RouterOptions::max_ripup_iterations`], when no net is
//! left with an `Unroutable` failure, or when no routed net intersects the
//! region. Terminal and option failures ([`RouterError::BlockedTerminal`],
//! [`RouterError::OffGrid`], [`RouterError::TooFewTerminals`],
//! [`RouterError::InvalidOptions`]) are final and never trigger rip-up.
//!
//! The returned solution is the best one seen: fewest unrouted nets, then
//! shortest total wire length; ties keep the earlier solution. The
//! `ripups`/`iterations` counters describe the whole run, not only the
//! returned solution.
//!
//! # Bounded scope
//!
//! Manhattan moves only, vias only between adjacent stack layers, no
//! cut/via layer (the via square is drawn on the entered routing layer), no
//! via arrays, no per-terminal layer
//! or pin shapes, no congestion or timing costs, no net reordering beyond
//! index order, and one victim per rip-up iteration. The search is unbounded
//! in space and stops at [`RouterOptions::max_expansions`] expanded states per
//! terminal pair, which is the documented way an unroutable net is reported.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use crate::layout::{Geometry, LayoutCell, LayoutShape, Rect};

/// Preferred wire direction of one routing layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreferredDirection {
    /// East-west runs are preferred.
    Horizontal,
    /// North-south runs are preferred.
    Vertical,
}

/// One routing layer of the stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutingLayer {
    /// GDSII layer number (also the layer whose cell shapes block).
    pub layer: u16,
    /// Datatype recorded for wire and via shapes on this layer.
    pub datatype: u16,
    /// Direction that costs no preference penalty.
    pub preferred_direction: PreferredDirection,
    /// Per-layer wire width in DBU for emitted track segments on this layer.
    /// `None` uses [`RouterOptions::width`]. `Some` must be positive; an
    /// override changes only the emitted [`Geometry::Path`] width and this
    /// layer's centerline margin (`ceil(width / 2)`), never via squares,
    /// which keep [`ViaSpec::size`].
    pub width: Option<i64>,
    /// Per-layer edge-to-edge clearance in DBU for track steps on this
    /// layer (and for the terminal check when this is the terminal layer).
    /// `None` uses [`RouterOptions::clearance`]. `Some` must be
    /// non-negative. This applies to track-to-obstacle geometry only; via
    /// sites keep using [`ViaSpec::spacing`] unchanged.
    pub clearance: Option<i64>,
}

/// Via connecting two layers of the stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViaSpec {
    /// One connected layer.
    pub from_layer: u16,
    /// The other connected layer.
    pub to_layer: u16,
    /// Square side length in database units. Must be non-negative.
    pub size: i64,
    /// Minimum edge-to-edge distance from the via square to obstacles on
    /// either connected layer. Must be non-negative.
    pub spacing: i64,
}

/// Options for one [`route_net`] or [`route_nets`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterOptions {
    /// Legacy single-layer routing layer, used only when [`Self::layers`] is
    /// empty.
    pub layer: u16,
    /// Legacy single-layer datatype, used only when [`Self::layers`] is
    /// empty.
    pub datatype: u16,
    /// Layer stack from bottom to top; the first entry is the terminal
    /// layer. Empty means the legacy single `layer`/`datatype` stack.
    pub layers: Vec<RoutingLayer>,
    /// Vias connecting adjacent layers of the stack; each entry allows a
    /// transition between its two layers in either direction. Duplicate
    /// unordered `(from_layer, to_layer)` pairs are rejected.
    pub vias: Vec<ViaSpec>,
    /// A* cost of one via transition. Must be non-negative.
    pub via_cost: i64,
    /// Routing lattice pitch in database units. Must be positive.
    pub grid: i64,
    /// Wire width in database units for layers whose
    /// [`RoutingLayer::width`] is `None`. Must be non-negative.
    pub width: i64,
    /// Edge-to-edge clearance in database units for layers whose
    /// [`RoutingLayer::clearance`] is `None`. Must be non-negative.
    pub clearance: i64,
    /// Extra A* cost, counted in grid steps, for every direction change.
    /// Must be non-negative.
    pub bend_penalty: i64,
    /// Maximum number of A* states expanded per terminal pair.
    pub max_expansions: usize,
    /// Maximum number of rip-up iterations in [`route_nets`].
    pub max_ripup_iterations: usize,
}

impl RouterOptions {
    /// Validate the global options and return the global
    /// centerline-to-obstacle margin `clearance + ceil(width / 2)` (the
    /// fallback every layer without overrides uses; see
    /// [`Self::layer_margins`]).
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

    /// Validate the layer/via options and return the effective layer stack.
    fn stack(&self) -> Result<Vec<RoutingLayer>, RouterError> {
        let stack = if self.layers.is_empty() {
            vec![RoutingLayer {
                layer: self.layer,
                datatype: self.datatype,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            }]
        } else {
            self.layers.clone()
        };
        let mut seen: BTreeSet<u16> = BTreeSet::new();
        for entry in &stack {
            if !seen.insert(entry.layer) {
                return Err(RouterError::InvalidOptions(format!(
                    "duplicate routing layer {}",
                    entry.layer
                )));
            }
            if let Some(width) = entry.width
                && width <= 0
            {
                return Err(RouterError::InvalidOptions(format!(
                    "layer {} width must be positive, found {}",
                    entry.layer, width
                )));
            }
            if let Some(clearance) = entry.clearance
                && clearance < 0
            {
                return Err(RouterError::InvalidOptions(format!(
                    "layer {} clearance must be non-negative, found {}",
                    entry.layer, clearance
                )));
            }
        }
        if self.via_cost < 0 {
            return Err(RouterError::InvalidOptions(format!(
                "via cost must be non-negative, found {}",
                self.via_cost
            )));
        }
        let mut seen_vias: BTreeSet<(u16, u16)> = BTreeSet::new();
        for via in &self.vias {
            if via.size < 0 {
                return Err(RouterError::InvalidOptions(format!(
                    "via size must be non-negative, found {}",
                    via.size
                )));
            }
            if via.spacing < 0 {
                return Err(RouterError::InvalidOptions(format!(
                    "via spacing must be non-negative, found {}",
                    via.spacing
                )));
            }
            if via.from_layer == via.to_layer {
                return Err(RouterError::InvalidOptions(format!(
                    "via must connect two different layers, found {} twice",
                    via.from_layer
                )));
            }
            for layer in [via.from_layer, via.to_layer] {
                if !seen.contains(&layer) {
                    return Err(RouterError::InvalidOptions(format!(
                        "via layer {layer} is not in the routing stack"
                    )));
                }
            }
            let pair = (
                via.from_layer.min(via.to_layer),
                via.from_layer.max(via.to_layer),
            );
            if !seen_vias.insert(pair) {
                return Err(RouterError::InvalidOptions(format!(
                    "duplicate via pair {} <-> {}",
                    pair.0, pair.1
                )));
            }
        }
        Ok(stack)
    }

    /// Effective centerline-to-obstacle margin per stack layer, aligned
    /// positionally with `stack`: each layer's effective clearance plus
    /// `ceil(effective_width / 2)`, where a `None` override falls back to
    /// the global [`Self::width`]/[`Self::clearance`]. With `None`
    /// everywhere every entry equals [`Self::margin`]. A combination that
    /// overflows `i64` is a named error for that layer.
    fn layer_margins(&self, stack: &[RoutingLayer]) -> Result<Vec<i64>, RouterError> {
        stack
            .iter()
            .map(|layer| {
                let clearance = layer.clearance.unwrap_or(self.clearance);
                let width = layer.width.unwrap_or(self.width);
                clearance.checked_add(half_width(width)).ok_or_else(|| {
                    RouterError::InvalidOptions(format!(
                        "layer {} clearance + ceil(width / 2) overflows i64",
                        layer.layer
                    ))
                })
            })
            .collect()
    }
}

/// One routed net.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteResult {
    /// Wire runs and via squares in path order, each bound to the layer and
    /// datatype it is drawn on. A wire run is a [`Geometry::Path`] with the
    /// requested width and only its two endpoints as points; a via is a
    /// [`Geometry::Rectangle`] square.
    pub segments: Vec<LayoutShape>,
    /// Total wire centerline length in database units; vias add nothing.
    pub length: i64,
    /// Number of wire direction changes inside routed legs; the junction
    /// between two legs of a multi-terminal net and a via are not counted.
    pub bends: usize,
    /// Number of via transitions.
    pub vias: usize,
    /// Total number of A* states expanded across all legs.
    pub expansions: usize,
}

impl RouteResult {
    /// The routed wire and via shapes, ready for insertion into a
    /// [`LayoutCell`].
    pub fn shapes(&self) -> Vec<LayoutShape> {
        self.segments.clone()
    }
}

/// One net the batch router could not route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnroutedNet {
    /// Index into the `nets` slice passed to [`route_nets`].
    pub net_index: usize,
    /// Why the net could not be routed.
    pub reason: RouterError,
}

/// Result of one [`route_nets`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteBatchResult {
    /// Successfully routed nets, keyed by net index.
    pub routes: BTreeMap<usize, RouteResult>,
    /// Nets left unrouted by the best solution, sorted by net index.
    pub unrouted: Vec<UnroutedNet>,
    /// Number of ripped-up nets over the whole run.
    pub ripups: usize,
    /// Number of rip-up iterations executed over the whole run.
    pub iterations: usize,
}

/// Failure of [`route_net`] or one net of [`route_nets`].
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

/// Route one net between two or more terminals.
///
/// Existing obstacles come from the cell's shapes on every routing layer;
/// `existing` is prior routing of other nets without layer information and is
/// treated as an obstacle on the terminal layer (the first entry of the
/// effective stack). The result's segments are emitted from the tree
/// connection point to the newly connected terminal.
pub fn route_net(
    cell: &LayoutCell,
    terminals: &[(i64, i64)],
    options: &RouterOptions,
    existing: &[Geometry],
) -> Result<RouteResult, RouterError> {
    let _global_margin = options.margin()?;
    let stack = options.stack()?;
    let margins = options.layer_margins(&stack)?;
    let mut extra: BTreeMap<u16, Vec<Rect>> = BTreeMap::new();
    if let Some(first) = stack.first() {
        for geometry in existing {
            extra
                .entry(first.layer)
                .or_default()
                .extend(geometry_rects(geometry));
        }
    }
    route_one(cell, terminals, options, &stack, &margins, &extra)
}

/// Route a batch of nets with rip-up and reroute.
///
/// See the module docs for the net order (ascending index, lower index is
/// higher priority), the rip-up rule, the best-solution criterion and the
/// bounded scope. Every net is attempted once; nets that fail with
/// [`RouterError::Unroutable`] may trigger rip-up iterations. Invalid options
/// leave every net unrouted with that option error.
pub fn route_nets(
    cell: &LayoutCell,
    nets: &[Vec<(i64, i64)>],
    options: &RouterOptions,
) -> RouteBatchResult {
    let mut outcome = RouteBatchResult {
        routes: BTreeMap::new(),
        unrouted: Vec::new(),
        ripups: 0,
        iterations: 0,
    };
    if nets.is_empty() {
        return outcome;
    }
    let resolved = options.margin().and_then(|margin| {
        options.stack().and_then(|stack| {
            options
                .layer_margins(&stack)
                .map(|margins| (margin, stack, margins))
        })
    });
    let (margin, stack, margins) = match resolved {
        Ok(value) => value,
        Err(reason) => {
            outcome.unrouted = (0..nets.len())
                .map(|net_index| UnroutedNet {
                    net_index,
                    reason: reason.clone(),
                })
                .collect();
            return outcome;
        }
    };
    // Rip-up victim search expands by the largest per-layer margin (the
    // global margin when no overrides are set).
    let search_margin = margins.iter().copied().max().unwrap_or(margin);

    let mut router = BatchRouter {
        cell,
        options,
        stack: &stack,
        margins: &margins,
        routes: BTreeMap::new(),
        unrouted: BTreeMap::new(),
    };
    for (net_index, terminals) in nets.iter().enumerate() {
        router.attempt(net_index, terminals);
    }
    let mut best = Snapshot::capture(&router.routes, &router.unrouted);
    let mut ripups = 0usize;
    let mut iterations = 0usize;
    while iterations < options.max_ripup_iterations {
        let failed = router
            .unrouted
            .iter()
            .find(|(_, reason)| matches!(reason, RouterError::Unroutable { .. }))
            .map(|(&net_index, _)| net_index);
        let Some(failed) = failed else {
            break;
        };
        let region = search_region(&nets[failed], search_margin, options.grid);
        let victim = router
            .routes
            .iter()
            .filter(|(_, route)| route_intersects(route, &region))
            .map(|(&net_index, _)| net_index)
            .max();
        let Some(victim) = victim else {
            break;
        };
        iterations += 1;
        router.routes.remove(&victim);
        ripups += 1;
        router.attempt(failed, &nets[failed]);
        router.attempt(victim, &nets[victim]);
        let candidate = Snapshot::capture(&router.routes, &router.unrouted);
        if candidate.is_better_than(&best) {
            best = candidate;
        }
    }

    outcome.routes = best.routes;
    outcome.unrouted = best
        .unrouted
        .into_iter()
        .map(|(net_index, reason)| UnroutedNet { net_index, reason })
        .collect();
    outcome.ripups = ripups;
    outcome.iterations = iterations;
    outcome
}

/// One complete batch solution kept for best-solution selection.
struct Snapshot {
    routes: BTreeMap<usize, RouteResult>,
    unrouted: BTreeMap<usize, RouterError>,
    total_length: i64,
}

impl Snapshot {
    fn capture(
        routes: &BTreeMap<usize, RouteResult>,
        unrouted: &BTreeMap<usize, RouterError>,
    ) -> Self {
        let total_length = routes
            .values()
            .map(|route| route.length)
            .fold(0i64, i64::saturating_add);
        Snapshot {
            routes: routes.clone(),
            unrouted: unrouted.clone(),
            total_length,
        }
    }

    /// Fewest unrouted nets first, then shortest total length. Equal
    /// solutions are not better, so the earlier one is kept.
    fn is_better_than(&self, other: &Self) -> bool {
        (self.unrouted.len(), self.total_length) < (other.unrouted.len(), other.total_length)
    }
}

/// Incremental batch router state.
struct BatchRouter<'a> {
    cell: &'a LayoutCell,
    options: &'a RouterOptions,
    stack: &'a [RoutingLayer],
    margins: &'a [i64],
    routes: BTreeMap<usize, RouteResult>,
    unrouted: BTreeMap<usize, RouterError>,
}

impl BatchRouter<'_> {
    /// (Re)route one net against the current routes of all other nets,
    /// recording success or the failure reason.
    fn attempt(&mut self, net_index: usize, terminals: &[(i64, i64)]) {
        let extra = self.obstacles_from_routes();
        match route_one(
            self.cell,
            terminals,
            self.options,
            self.stack,
            self.margins,
            &extra,
        ) {
            Ok(route) => {
                self.unrouted.remove(&net_index);
                self.routes.insert(net_index, route);
            }
            Err(reason) => {
                self.routes.remove(&net_index);
                self.unrouted.insert(net_index, reason);
            }
        }
    }

    /// Solid rectangles of every routed shape, grouped by layer.
    fn obstacles_from_routes(&self) -> BTreeMap<u16, Vec<Rect>> {
        let mut obstacles: BTreeMap<u16, Vec<Rect>> = BTreeMap::new();
        for route in self.routes.values() {
            for shape in &route.segments {
                obstacles
                    .entry(shape.layer)
                    .or_default()
                    .extend(geometry_rects(&shape.geometry));
            }
        }
        obstacles
    }
}

/// Bounding box of the net's terminals expanded by `margin` (the largest
/// effective per-layer margin) and one grid step, used to choose rip-up
/// victims.
fn search_region(terminals: &[(i64, i64)], margin: i64, grid: i64) -> Rect {
    let Some(first) = terminals.first() else {
        return Rect {
            min_x: 0,
            min_y: 0,
            max_x: 0,
            max_y: 0,
        };
    };
    let mut min_x = first.0;
    let mut max_x = first.0;
    let mut min_y = first.1;
    let mut max_y = first.1;
    for point in terminals {
        min_x = min_x.min(point.0);
        max_x = max_x.max(point.0);
        min_y = min_y.min(point.1);
        max_y = max_y.max(point.1);
    }
    let pad = margin.saturating_add(grid);
    Rect {
        min_x: min_x.saturating_sub(pad),
        min_y: min_y.saturating_sub(pad),
        max_x: max_x.saturating_add(pad),
        max_y: max_y.saturating_add(pad),
    }
}

/// Whether any emitted shape of `route` overlaps `region` (bounding boxes).
fn route_intersects(route: &RouteResult, region: &Rect) -> bool {
    route.segments.iter().any(|shape| {
        geometry_rects(&shape.geometry)
            .iter()
            .any(|rect| rects_overlap(rect, region))
    })
}

fn rects_overlap(a: &Rect, b: &Rect) -> bool {
    a.min_x <= b.max_x && b.min_x <= a.max_x && a.min_y <= b.max_y && b.min_y <= a.max_y
}

/// Route one net on the given layer stack. `margins` is aligned positionally
/// with `stack` (see [`RouterOptions::layer_margins`]).
fn route_one(
    cell: &LayoutCell,
    terminals: &[(i64, i64)],
    options: &RouterOptions,
    stack: &[RoutingLayer],
    margins: &[i64],
    extra: &BTreeMap<u16, Vec<Rect>>,
) -> Result<RouteResult, RouterError> {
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

    let mut obstacles: BTreeMap<u16, Vec<Rect>> = BTreeMap::new();
    for shape in &cell.shapes {
        obstacles
            .entry(shape.layer)
            .or_default()
            .extend(geometry_rects(&shape.geometry));
    }
    for (layer, rects) in extra {
        obstacles.entry(*layer).or_default().extend(rects);
    }
    let terminal_layer = stack
        .first()
        .expect("the effective stack always has at least one layer")
        .layer;
    if let Some(rects) = obstacles.get(&terminal_layer) {
        // The terminal layer is stack index 0, so its margin is margins[0];
        // a per-layer clearance/width on that layer governs this check.
        let terminal_margin = margins[0];
        for &terminal in terminals {
            if rects
                .iter()
                .any(|rect| segment_too_close(terminal, terminal, rect, terminal_margin))
            {
                return Err(RouterError::BlockedTerminal { terminal });
            }
        }
    }

    let search = Search {
        grid: options.grid,
        bend_penalty: options.bend_penalty,
        via_cost: options.via_cost,
        max_expansions: options.max_expansions,
        layers: stack,
        vias: &options.vias,
        obstacles: &obstacles,
        margins,
        directional_preference: stack.len() > 1,
    };
    let mut tree: BTreeSet<LayeredPoint> = BTreeSet::new();
    tree.insert((terminals[0].0, terminals[0].1, 0));
    let mut accumulator = RouteAccumulator::new();
    let mut expansions = 0usize;
    for &terminal in &terminals[1..] {
        let target = nearest_tree_point(&tree, terminal);
        if target.0 == terminal.0 && target.1 == terminal.1 && target.2 == 0 {
            continue;
        }
        let Some((mut points, leg_expansions)) = search.route(terminal, target) else {
            return Err(RouterError::Unroutable {
                from: terminal,
                to: (target.0, target.1),
                max_expansions: options.max_expansions,
            });
        };
        expansions = expansions.saturating_add(leg_expansions);
        tree.extend(points.iter().copied());
        // Emit the leg from the tree connection point to the new terminal.
        points.reverse();
        accumulator.push_leg(&points, stack, options.width, &options.vias);
    }
    Ok(RouteResult {
        segments: accumulator.segments,
        length: accumulator.length,
        bends: accumulator.bends,
        vias: accumulator.vias,
        expansions,
    })
}

/// Nearest lattice node of the tree: minimum Manhattan distance, ties to the
/// smaller `y`, then the smaller `x`, then the smaller layer index.
fn nearest_tree_point(tree: &BTreeSet<LayeredPoint>, point: (i64, i64)) -> LayeredPoint {
    tree.iter()
        .min_by_key(|candidate| {
            let distance = candidate
                .0
                .abs_diff(point.0)
                .saturating_add(candidate.1.abs_diff(point.1));
            (distance, candidate.1, candidate.0, candidate.2)
        })
        .copied()
        .expect("the routing tree always contains at least one point")
}

/// Collects emitted wire runs and via squares for one net.
struct RouteAccumulator {
    segments: Vec<LayoutShape>,
    length: i64,
    bends: usize,
    vias: usize,
}

impl RouteAccumulator {
    fn new() -> Self {
        RouteAccumulator {
            segments: Vec::new(),
            length: 0,
            bends: 0,
            vias: 0,
        }
    }

    /// Split a layered lattice walk into maximal straight wire runs (one per
    /// layer and direction) and via squares. `global_width` is the fallback
    /// for layers without a [`RoutingLayer::width`] override; via squares
    /// always use [`ViaSpec::size`].
    fn push_leg(
        &mut self,
        points: &[LayeredPoint],
        layers: &[RoutingLayer],
        global_width: i64,
        vias: &[ViaSpec],
    ) {
        if points.len() < 2 {
            return;
        }
        let mut run_start = 0usize;
        let mut previous: Option<(i64, i64)> = None;
        for (index, pair) in points.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            if a.2 != b.2 {
                if index > run_start {
                    self.push_wire(&points[run_start..=index], layers, global_width);
                }
                let entered = layers[b.2];
                let via_size = vias
                    .iter()
                    .find(|via| via_connects(layers, **via, a.2, b.2))
                    .map_or(0, |via| via.size);
                self.segments.push(LayoutShape {
                    layer: entered.layer,
                    datatype: entered.datatype,
                    geometry: Geometry::Rectangle(via_rect((a.0, a.1), via_size)),
                });
                self.vias += 1;
                run_start = index + 1;
                previous = None;
            } else {
                let direction = step_direction((a.0, a.1), (b.0, b.1));
                if let Some(previous) = previous
                    && previous != direction
                {
                    self.push_wire(&points[run_start..=index], layers, global_width);
                    self.bends += 1;
                    run_start = index;
                }
                self.length = self.length.saturating_add(manhattan(a, b));
                previous = Some(direction);
            }
        }
        if run_start < points.len() - 1 {
            self.push_wire(&points[run_start..], layers, global_width);
        }
    }

    /// One straight wire run from the first to the last point of `points`,
    /// drawn with the run layer's effective width (its
    /// [`RoutingLayer::width`] override, else `global_width`).
    fn push_wire(&mut self, points: &[LayeredPoint], layers: &[RoutingLayer], global_width: i64) {
        if points.len() < 2 {
            return;
        }
        let first = points[0];
        let last = points[points.len() - 1];
        let layer = layers[first.2];
        let width = layer.width.unwrap_or(global_width);
        self.segments.push(LayoutShape {
            layer: layer.layer,
            datatype: layer.datatype,
            geometry: Geometry::Path {
                points: vec![(first.0, first.1), (last.0, last.1)],
                width,
            },
        });
    }
}

/// Manhattan distance between two layered points in database units.
fn manhattan(a: LayeredPoint, b: LayeredPoint) -> i64 {
    let distance = a.0.abs_diff(b.0).saturating_add(a.1.abs_diff(b.1));
    i64::try_from(distance).unwrap_or(i64::MAX)
}

/// Square via shape centred on `point`.
fn via_rect(point: (i64, i64), size: i64) -> Rect {
    let size = size.max(0);
    let half = size / 2;
    let min_x = point.0.saturating_sub(half);
    let min_y = point.1.saturating_sub(half);
    Rect {
        min_x,
        min_y,
        max_x: min_x.saturating_add(size),
        max_y: min_y.saturating_add(size),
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

/// Whether two axis-aligned rectangles keep less than `required` DBU
/// edge-to-edge from each other (Euclidean, in `i128`).
fn rect_too_close(a: &Rect, b: &Rect, required: i64) -> bool {
    let gap_x = (i128::from(b.min_x) - i128::from(a.max_x))
        .max(i128::from(a.min_x) - i128::from(b.max_x))
        .max(0);
    let gap_y = (i128::from(b.min_y) - i128::from(a.max_y))
        .max(i128::from(a.min_y) - i128::from(b.max_y))
        .max(0);
    let required = i128::from(required);
    gap_x * gap_x + gap_y * gap_y < required * required
}

/// Lattice step order: North, East, South, West. Fixed for determinism.
const STEPS: [(i64, i64); 4] = [(0, 1), (1, 0), (0, -1), (-1, 0)];
/// Direction value of the start state and of the state after a via.
const NO_DIRECTION: u8 = 4;

/// A lattice point with its stack layer index.
type LayeredPoint = (i64, i64, usize);
/// A start-to-goal walk of layered lattice points.
type LayeredPath = Vec<LayeredPoint>;

/// A* state: lattice node, stack layer index and the direction used to enter
/// it (needed for the bend penalty).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct State {
    x: i64,
    y: i64,
    layer: usize,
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

/// A* open set, best-cost map and predecessor map.
struct Frontier {
    best: BTreeMap<State, i64>,
    came_from: BTreeMap<State, State>,
    open: BinaryHeap<Candidate>,
    sequence: u64,
}

impl Frontier {
    fn new() -> Self {
        Frontier {
            best: BTreeMap::new(),
            came_from: BTreeMap::new(),
            open: BinaryHeap::new(),
            sequence: 0,
        }
    }

    fn relax(&mut self, from: State, next: State, cost: i64, estimate: i64) {
        if let Some(&known) = self.best.get(&next)
            && known <= cost
        {
            return;
        }
        self.best.insert(next, cost);
        self.came_from.insert(next, from);
        self.open.push(Candidate {
            estimate: cost.saturating_add(estimate),
            cost,
            sequence: self.sequence,
            state: next,
        });
        self.sequence += 1;
    }
}

/// One A* configuration shared by all legs of a net. `margins` is aligned
/// positionally with `layers`.
struct Search<'a> {
    grid: i64,
    bend_penalty: i64,
    via_cost: i64,
    max_expansions: usize,
    layers: &'a [RoutingLayer],
    vias: &'a [ViaSpec],
    obstacles: &'a BTreeMap<u16, Vec<Rect>>,
    margins: &'a [i64],
    directional_preference: bool,
}

impl Search<'_> {
    /// Cheapest path from `from` (on the terminal layer) to `to` as layered
    /// lattice points plus the number of expanded states, or `None` when the
    /// cap or the frontier stops it.
    fn route(&self, from: (i64, i64), to: LayeredPoint) -> Option<(LayeredPath, usize)> {
        if from == (to.0, to.1) && to.2 == 0 {
            return Some((vec![(from.0, from.1, 0)], 0));
        }
        let start = State {
            x: from.0,
            y: from.1,
            layer: 0,
            direction: NO_DIRECTION,
        };
        let mut frontier = Frontier::new();
        frontier.relax(start, start, 0, heuristic(from, (to.0, to.1), self.grid));
        let mut expansions = 0usize;
        while let Some(candidate) = frontier.open.pop() {
            if frontier.best.get(&candidate.state).copied() != Some(candidate.cost) {
                continue;
            }
            expansions += 1;
            if expansions > self.max_expansions {
                return None;
            }
            let state = candidate.state;
            if (state.x, state.y) == (to.0, to.1) && state.layer == to.2 {
                return Some((reconstruct(&frontier.came_from, state, start), expansions));
            }
            for (index, &(dx, dy)) in STEPS.iter().enumerate() {
                let (Some(step_x), Some(step_y)) =
                    (dx.checked_mul(self.grid), dy.checked_mul(self.grid))
                else {
                    continue;
                };
                let (Some(next_x), Some(next_y)) =
                    (state.x.checked_add(step_x), state.y.checked_add(step_y))
                else {
                    continue;
                };
                if self.blocked(state.layer, (state.x, state.y), (next_x, next_y)) {
                    continue;
                }
                let direction = index as u8;
                let mut cost = candidate.cost.saturating_add(1);
                if state.direction != NO_DIRECTION && state.direction != direction {
                    cost = cost.saturating_add(self.bend_penalty);
                }
                if self.directional_preference && !self.prefers(state.layer, index) {
                    cost = cost.saturating_add(1);
                }
                let next = State {
                    x: next_x,
                    y: next_y,
                    layer: state.layer,
                    direction,
                };
                frontier.relax(
                    state,
                    next,
                    cost,
                    heuristic((next_x, next_y), (to.0, to.1), self.grid),
                );
            }
            for other in 0..self.layers.len() {
                if other == state.layer {
                    continue;
                }
                for &via in self.vias {
                    if !via_connects(self.layers, via, state.layer, other)
                        || !self.via_clear((state.x, state.y), state.layer, other, via)
                    {
                        continue;
                    }
                    let next = State {
                        x: state.x,
                        y: state.y,
                        layer: other,
                        direction: NO_DIRECTION,
                    };
                    frontier.relax(
                        state,
                        next,
                        candidate.cost.saturating_add(self.via_cost),
                        heuristic((next.x, next.y), (to.0, to.1), self.grid),
                    );
                }
            }
        }
        None
    }

    fn blocked(&self, layer: usize, from: (i64, i64), to: (i64, i64)) -> bool {
        // A step stays on `layer`, so that layer's effective margin (its
        // clearance/width overrides, else the globals) governs it.
        let margin = self.margins[layer];
        let layer = self.layers[layer].layer;
        self.obstacles.get(&layer).is_some_and(|rects| {
            rects
                .iter()
                .any(|rect| segment_too_close(from, to, rect, margin))
        })
    }

    /// Whether the via square at `point` keeps `via`'s spacing on both
    /// connected layers. Per-layer width/clearance overrides do not apply
    /// here: `via.spacing` remains the only via-site clearance.
    fn via_clear(&self, point: (i64, i64), from: usize, to: usize, via: ViaSpec) -> bool {
        let square = via_rect(point, via.size);
        [from, to].iter().all(|&index| {
            let layer = self.layers[index].layer;
            self.obstacles.get(&layer).is_none_or(|rects| {
                rects
                    .iter()
                    .all(|obstacle| !rect_too_close(&square, obstacle, via.spacing))
            })
        })
    }

    /// Whether `step` (an index into [`STEPS`]) follows the layer's preferred
    /// direction.
    fn prefers(&self, layer: usize, step: usize) -> bool {
        match self.layers[layer].preferred_direction {
            PreferredDirection::Horizontal => !step.is_multiple_of(2),
            PreferredDirection::Vertical => step.is_multiple_of(2),
        }
    }
}

/// Whether `a` and `b` are stack-adjacent layers connected by `via`.
fn via_connects(layers: &[RoutingLayer], via: ViaSpec, a: usize, b: usize) -> bool {
    if a.abs_diff(b) != 1 {
        return false;
    }
    let stack_pair = (
        layers[a].layer.min(layers[b].layer),
        layers[a].layer.max(layers[b].layer),
    );
    let via_pair = (
        via.from_layer.min(via.to_layer),
        via.from_layer.max(via.to_layer),
    );
    stack_pair == via_pair
}

/// Admissible Manhattan heuristic in grid steps.
fn heuristic(from: (i64, i64), to: (i64, i64), grid: i64) -> i64 {
    let distance = from.0.abs_diff(to.0).saturating_add(from.1.abs_diff(to.1));
    let steps = distance / grid as u64;
    i64::try_from(steps).unwrap_or(i64::MAX)
}

/// Walk predecessors from the goal back to the start and return the layered
/// path in start-to-goal order.
fn reconstruct(came_from: &BTreeMap<State, State>, goal: State, start: State) -> LayeredPath {
    let mut points = vec![(goal.x, goal.y, goal.layer)];
    let mut current = goal;
    while current != start {
        let previous = came_from
            .get(&current)
            .copied()
            .expect("every reached state except the start has a predecessor");
        points.push((previous.x, previous.y, previous.layer));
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
            labels: Vec::new(),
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
            layers: Vec::new(),
            vias: Vec::new(),
            via_cost: 0,
            grid: 10,
            width: 4,
            clearance: 2,
            bend_penalty: 0,
            max_expansions: 1_000_000,
            max_ripup_iterations: 0,
        }
    }

    /// Two-layer stack (1 horizontal, 2 vertical) with a 20-DBU via.
    fn two_layer_options() -> RouterOptions {
        let mut options = options();
        options.layers = vec![
            RoutingLayer {
                layer: 1,
                datatype: 0,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 2,
                datatype: 0,
                preferred_direction: PreferredDirection::Vertical,
                width: None,
                clearance: None,
            },
        ];
        options.vias = vec![ViaSpec {
            from_layer: 1,
            to_layer: 2,
            size: 20,
            spacing: 5,
        }];
        options.via_cost = 50;
        options.max_ripup_iterations = 4;
        options
    }

    /// Every wire span of the result as `(from, to)` pairs, one per straight
    /// run between recorded path points.
    fn wire_pairs(result: &RouteResult) -> Vec<((i64, i64), (i64, i64))> {
        let mut pairs = Vec::new();
        for shape in &result.segments {
            let Geometry::Path { points, .. } = &shape.geometry else {
                continue;
            };
            pairs.extend(points.windows(2).map(|pair| (pair[0], pair[1])));
        }
        pairs
    }

    fn path_points(result: &RouteResult) -> Vec<(i64, i64)> {
        let mut points = Vec::new();
        for shape in &result.segments {
            let Geometry::Path {
                points: segment_points,
                ..
            } = &shape.geometry
            else {
                continue;
            };
            points.extend(segment_points.iter().copied());
        }
        points
    }

    fn via_rects(result: &RouteResult) -> Vec<Rect> {
        result
            .segments
            .iter()
            .filter_map(|shape| match &shape.geometry {
                Geometry::Rectangle(rect) => Some(*rect),
                _ => None,
            })
            .collect()
    }

    fn via_centers(result: &RouteResult, size: i64) -> Vec<(i64, i64)> {
        via_rects(result)
            .iter()
            .map(|rect| (rect.min_x + size / 2, rect.min_y + size / 2))
            .collect()
    }

    #[test]
    fn straight_two_pin_route_on_empty_space() {
        let result = route_net(&empty_cell("EMPTY"), &[(0, 0), (100, 0)], &options(), &[]).unwrap();
        assert_eq!(
            result.segments,
            vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Path {
                    points: vec![(0, 0), (100, 0)],
                    width: 4,
                },
            }]
        );
        assert_eq!(result.length, 100);
        assert_eq!(result.bends, 0);
        assert_eq!(result.vias, 0);
        assert!(result.expansions > 0);
    }

    #[test]
    fn routes_around_a_rectangular_obstacle() {
        let obstacle = Rect::new(40, -20, 60, 20).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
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
            labels: Vec::new(),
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
            labels: Vec::new(),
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
            labels: Vec::new(),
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
        let shapes = result.shapes();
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
            labels: Vec::new(),
            name: "OTHER".to_string(),
            shapes: vec![rectangle(2, Rect::new(40, -20, 60, 20).unwrap())],
            instances: Vec::new(),
        };
        let result = route_net(&cell, &[(0, 0), (100, 0)], &options(), &[]).unwrap();
        assert_eq!(
            result.segments,
            vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Path {
                    points: vec![(0, 0), (100, 0)],
                    width: 4,
                },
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

    #[test]
    fn crossing_nets_use_their_own_layers_with_expected_vias() {
        let options = two_layer_options();
        // The horizontal wire is long enough that going around its end on one
        // layer is more expensive than two vias.
        let nets = vec![vec![(-1000, 0), (1000, 0)], vec![(50, -50), (50, 50)]];
        let batch = route_nets(&empty_cell("EMPTY"), &nets, &options);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        assert_eq!(batch.routes.len(), 2);

        // The horizontal net stays on its preferred layer without vias.
        let horizontal = &batch.routes[&0];
        assert_eq!(horizontal.vias, 0);
        assert!(horizontal.segments.iter().all(|shape| shape.layer == 1));

        // The vertical net crosses on layer 2: one via down at the start and
        // one via back up at the end.
        let vertical = &batch.routes[&1];
        assert_eq!(vertical.vias, 2);
        assert_eq!(via_centers(vertical, 20), vec![(50, -50), (50, 50)]);
        assert!(
            vertical.segments.iter().any(|shape| {
                shape.layer == 2 && matches!(shape.geometry, Geometry::Path { .. })
            })
        );
        assert_eq!(vertical.length, 100);
    }

    /// A closed walled box: the only way between the halves is around the end
    /// of a routed wire, so a net spanning the box is truly stuck.
    fn boxed_cell() -> LayoutCell {
        let walls = [
            Rect::new(-60, -110, -50, 110).unwrap(),
            Rect::new(150, -110, 160, 110).unwrap(),
            Rect::new(-60, -110, 160, -100).unwrap(),
            Rect::new(-60, 100, 160, 110).unwrap(),
        ];
        LayoutCell {
            labels: Vec::new(),
            name: "BOXED".to_string(),
            shapes: walls.iter().map(|rect| rectangle(1, *rect)).collect(),
            instances: Vec::new(),
        }
    }

    /// Net 0 crosses the box; net 1 must cross net 0's wire and cannot get
    /// around its end inside the box.
    fn boxed_nets() -> Vec<Vec<(i64, i64)>> {
        vec![vec![(-40, 0), (140, 0)], vec![(50, -40), (50, 40)]]
    }

    #[test]
    fn rip_up_reroutes_an_earlier_net() {
        let mut options = options();
        options.max_ripup_iterations = 4;
        let batch = route_nets(&boxed_cell(), &boxed_nets(), &options);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        assert_eq!(batch.ripups, 1);
        assert_eq!(batch.iterations, 1);
        // Net 1 got the straight vertical run; net 0 had to detour around it.
        assert_eq!(batch.routes[&1].length, 80);
        assert_eq!(batch.routes[&1].bends, 0);
        assert!(batch.routes[&0].length > 180);
    }

    #[test]
    fn batch_routing_is_deterministic() {
        let mut options = options();
        options.max_ripup_iterations = 4;
        let nets = boxed_nets();
        let first = route_nets(&boxed_cell(), &nets, &options);
        let second = route_nets(&boxed_cell(), &nets, &options);
        assert_eq!(first, second);
        assert_eq!(format!("{first:?}"), format!("{second:?}"));
    }

    #[test]
    fn rip_up_cap_returns_the_documented_partial_result() {
        // The same nets as `rip_up_reroutes_an_earlier_net`, but the cap is
        // zero, so the initial greedy solution is returned.
        let mut options = options();
        options.max_ripup_iterations = 0;
        let batch = route_nets(&boxed_cell(), &boxed_nets(), &options);
        assert_eq!(batch.iterations, 0);
        assert_eq!(batch.ripups, 0);
        assert_eq!(batch.routes.len(), 1);
        assert!(batch.routes.contains_key(&0));
        assert_eq!(batch.unrouted.len(), 1);
        assert_eq!(batch.unrouted[0].net_index, 1);
        assert!(matches!(
            batch.unrouted[0].reason,
            RouterError::Unroutable { .. }
        ));
    }

    #[test]
    fn via_sites_keep_clearance() {
        let options = two_layer_options();
        // On layer 2, 4 DBU diagonally from the square a via at (50, -50)
        // would occupy, so that via site is illegal.
        let obstacle = Rect::new(64, -64, 74, -54).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "VIA_OBSTACLE".to_string(),
            shapes: vec![LayoutShape {
                layer: 2,
                datatype: 0,
                geometry: Geometry::Rectangle(obstacle),
            }],
            instances: Vec::new(),
        };
        let nets = vec![vec![(-1000, 0), (1000, 0)], vec![(50, -50), (50, 50)]];
        let batch = route_nets(&cell, &nets, &options);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        let route = &batch.routes[&1];
        assert_eq!(route.vias, 2);
        assert_eq!(via_centers(route, 20), vec![(50, -40), (50, 50)]);
        for rect in via_rects(route) {
            assert!(
                !rect_too_close(&rect, &obstacle, 5),
                "via {rect:?} violates the 5-DBU spacing"
            );
        }
        // The terminal itself cannot host a via: its square would be 4 DBU
        // from the obstacle.
        let terminal_square = via_rect((50, -50), 20);
        assert!(rect_too_close(&terminal_square, &obstacle, 5));
    }

    #[test]
    fn single_layer_configuration_matches_legacy_behaviour() {
        let obstacle = Rect::new(40, -20, 60, 20).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "OBSTACLE".to_string(),
            shapes: vec![rectangle(1, obstacle)],
            instances: Vec::new(),
        };
        let nets = vec![vec![(0, 0), (100, 0)], vec![(20, 40), (20, -40)]];
        let mut legacy = options();
        legacy.bend_penalty = 5;
        legacy.max_ripup_iterations = 2;
        let mut layered = legacy.clone();
        layered.layers = vec![RoutingLayer {
            layer: 1,
            datatype: 0,
            preferred_direction: PreferredDirection::Horizontal,
            width: None,
            clearance: None,
        }];
        assert_eq!(
            route_nets(&cell, &nets, &legacy),
            route_nets(&cell, &nets, &layered)
        );
        assert_eq!(
            route_net(&cell, &[(0, 0), (100, 0)], &legacy, &[]).unwrap(),
            route_net(&cell, &[(0, 0), (100, 0)], &layered, &[]).unwrap()
        );
    }

    #[test]
    fn invalid_via_configuration_is_reported() {
        let mut options = options();
        options.vias = vec![ViaSpec {
            from_layer: 1,
            to_layer: 9,
            size: 10,
            spacing: 2,
        }];
        let batch = route_nets(&empty_cell("EMPTY"), &[vec![(0, 0), (10, 0)]], &options);
        assert_eq!(batch.unrouted.len(), 1);
        assert!(matches!(
            batch.unrouted[0].reason,
            RouterError::InvalidOptions(_)
        ));
    }

    #[test]
    fn three_layer_route_uses_both_via_pairs() {
        let mut options = options();
        options.layers = vec![
            RoutingLayer {
                layer: 1,
                datatype: 10,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 2,
                datatype: 20,
                preferred_direction: PreferredDirection::Vertical,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 3,
                datatype: 30,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
        ];
        // Distinct sizes per pair, so the emitted squares identify the
        // spec that produced each transition.
        options.vias = vec![
            ViaSpec {
                from_layer: 1,
                to_layer: 2,
                size: 20,
                spacing: 5,
            },
            ViaSpec {
                from_layer: 2,
                to_layer: 3,
                size: 30,
                spacing: 5,
            },
        ];
        options.via_cost = 10;
        // Tall walls on layers 1 and 2 also block any reasonable detour
        // around their ends; layer 3 is clear, so the only cheap crossing
        // goes 1 -> 2 -> 3 and back (adjacent pairs only).
        let wall = Rect::new(40, -1000, 60, 1000).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "THREE_LAYER".to_string(),
            shapes: vec![rectangle(1, wall), rectangle(2, wall)],
            instances: Vec::new(),
        };
        let result = route_net(&cell, &[(0, 0), (100, 0)], &options, &[]).unwrap();
        assert_eq!(result.vias, 4, "{result:?}");
        assert_eq!(result.length, 100);
        assert!(
            result.segments.iter().any(|shape| {
                shape.layer == 3 && matches!(shape.geometry, Geometry::Path { .. })
            })
        );
        // Via squares are emitted on the entered layer (with its datatype)
        // at the size of the spec for that pair, in both directions.
        let emitted: Vec<(u16, u16, i64)> = result
            .segments
            .iter()
            .filter_map(|shape| match &shape.geometry {
                Geometry::Rectangle(rect) => {
                    Some((shape.layer, shape.datatype, rect.max_x - rect.min_x))
                }
                _ => None,
            })
            .collect();
        assert_eq!(emitted.len(), 4, "{emitted:?}");
        assert!(emitted.contains(&(2, 20, 20)), "{emitted:?}");
        assert!(emitted.contains(&(3, 30, 30)), "{emitted:?}");
        assert!(emitted.contains(&(2, 20, 30)), "{emitted:?}");
        assert!(emitted.contains(&(1, 10, 20)), "{emitted:?}");
    }

    #[test]
    fn invalid_via_pairs_are_reported() {
        // Duplicate unordered pair: the reversed second spec names the
        // same connection as the first and is rejected.
        let mut bad = two_layer_options();
        bad.vias = vec![
            ViaSpec {
                from_layer: 1,
                to_layer: 2,
                size: 20,
                spacing: 5,
            },
            ViaSpec {
                from_layer: 2,
                to_layer: 1,
                size: 20,
                spacing: 5,
            },
        ];
        let error = route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]).unwrap_err();
        assert!(
            matches!(&error, RouterError::InvalidOptions(message) if message.contains("duplicate via pair 1 <-> 2")),
            "{error:?}"
        );

        // A later spec referencing a layer outside the stack is rejected
        // after the valid first spec.
        let mut bad = two_layer_options();
        bad.vias = vec![
            ViaSpec {
                from_layer: 1,
                to_layer: 2,
                size: 20,
                spacing: 5,
            },
            ViaSpec {
                from_layer: 2,
                to_layer: 9,
                size: 20,
                spacing: 5,
            },
        ];
        let error = route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]).unwrap_err();
        assert!(
            matches!(&error, RouterError::InvalidOptions(message) if message.contains("via layer 9 is not in the routing stack")),
            "{error:?}"
        );

        // A spec connecting a layer to itself is rejected.
        let mut bad = two_layer_options();
        bad.vias = vec![ViaSpec {
            from_layer: 1,
            to_layer: 1,
            size: 20,
            spacing: 5,
        }];
        let error = route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]).unwrap_err();
        assert!(
            matches!(&error, RouterError::InvalidOptions(message) if message.contains("via must connect two different layers, found 1 twice")),
            "{error:?}"
        );
    }

    #[test]
    fn per_layer_widths_emit_on_their_own_layers_via_unchanged() {
        let mut options = two_layer_options();
        // Global width is 4 (from `options()`); layers override it to 30/10.
        options.layers[0].width = Some(30);
        options.layers[1].width = Some(10);
        let nets = vec![vec![(-1000, 0), (1000, 0)], vec![(50, -50), (50, 50)]];
        let batch = route_nets(&empty_cell("EMPTY"), &nets, &options);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        assert_eq!(batch.routes.len(), 2);

        // Every emitted path carries its own layer's width, never the
        // global 4, and both layers are exercised.
        let mut path_widths: BTreeSet<(u16, i64)> = BTreeSet::new();
        for route in batch.routes.values() {
            for shape in &route.segments {
                if let Geometry::Path { width, .. } = &shape.geometry {
                    path_widths.insert((shape.layer, *width));
                }
            }
        }
        assert_eq!(path_widths, BTreeSet::from([(1, 30), (2, 10)]));

        // The horizontal net stays on layer 1 at width 30; the vertical net
        // crosses on layer 2 at width 10 with the 20-DBU via squares
        // (ViaSpec::size) untouched by the width overrides.
        let horizontal = &batch.routes[&0];
        assert_eq!(horizontal.vias, 0);
        let vertical = &batch.routes[&1];
        assert_eq!(vertical.vias, 2);
        assert_eq!(vertical.length, 100);
        assert_eq!(via_centers(vertical, 20), vec![(50, -50), (50, 50)]);
        for rect in via_rects(vertical) {
            assert_eq!(rect.max_x - rect.min_x, 20, "via {rect:?}");
            assert_eq!(rect.max_y - rect.min_y, 20, "via {rect:?}");
        }
    }

    #[test]
    fn per_layer_clearance_on_terminal_layer_governs_terminal_and_steps() {
        // The obstacle sits 10 DBU above the direct line and above the
        // start terminal: inside the global margin (clearance 12 + half
        // width 2 = 14) but outside the per-layer margin (2 + 2 = 4).
        let obstacle = Rect::new(0, 10, 20, 50).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "OFFSET".to_string(),
            shapes: vec![rectangle(1, obstacle)],
            instances: Vec::new(),
        };
        let mut layered = options();
        layered.clearance = 12;
        layered.layers = vec![RoutingLayer {
            layer: 1,
            datatype: 0,
            preferred_direction: PreferredDirection::Horizontal,
            width: None,
            clearance: Some(2),
        }];
        let result = route_net(&cell, &[(0, 0), (100, 0)], &layered, &[]).unwrap();
        assert_eq!(
            result.segments,
            vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Path {
                    points: vec![(0, 0), (100, 0)],
                    width: 4,
                },
            }]
        );
        assert_eq!(result.length, 100);
        assert!(!segment_too_close((0, 0), (100, 0), &obstacle, 4));
        // The same direct segment violates the global margin.
        assert!(segment_too_close((0, 0), (100, 0), &obstacle, 14));

        // Without the override the terminal itself is blocked: the
        // terminal check uses the terminal layer's effective margin.
        let mut control = layered.clone();
        control.layers[0].clearance = None;
        assert_eq!(
            route_net(&cell, &[(0, 0), (100, 0)], &control, &[]).unwrap_err(),
            RouterError::BlockedTerminal { terminal: (0, 0) }
        );
    }

    #[test]
    fn per_layer_clearance_on_upper_layer_governs_its_steps() {
        // On layer 2, 10 DBU east of the vertical crossing line x = 50:
        // inside the global margin (14) but outside layer 2's per-layer
        // margin (clearance 2 + half width 2 = 4).
        let obstacle = Rect::new(60, -10, 100, 10).unwrap();
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "UPPER_OBSTACLE".to_string(),
            shapes: vec![rectangle(2, obstacle)],
            instances: Vec::new(),
        };
        let nets = vec![vec![(-1000, 0), (1000, 0)], vec![(50, -50), (50, 50)]];

        let mut layered = two_layer_options();
        layered.clearance = 12;
        layered.layers[1].clearance = Some(2);
        let batch = route_nets(&cell, &nets, &layered);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        let vertical = &batch.routes[&1];
        assert_eq!(vertical.length, 100);
        assert_eq!(via_centers(vertical, 20), vec![(50, -50), (50, 50)]);
        assert!(
            vertical.segments.iter().any(|shape| {
                shape.layer == 2
                    && matches!(&shape.geometry, Geometry::Path { points, .. } if points == &vec![(50, -50), (50, 50)])
            }),
            "{vertical:?}"
        );
        assert!(!segment_too_close((50, -50), (50, 50), &obstacle, 4));
        assert!(segment_too_close((50, -50), (50, 50), &obstacle, 14));

        // Without the override the straight crossing is blocked on layer 2
        // and the vertical net detours (one grid step west): 100 + 2 * 10.
        let mut control = two_layer_options();
        control.clearance = 12;
        let batch = route_nets(&cell, &nets, &control);
        assert!(batch.unrouted.is_empty(), "{:?}", batch.unrouted);
        assert_eq!(batch.routes[&1].length, 120);
    }

    #[test]
    fn per_layer_width_and_clearance_are_validated() {
        let cases: Vec<(u16, Option<i64>, Option<i64>, &str)> = vec![
            (1, Some(0), None, "layer 1 width must be positive, found 0"),
            (
                1,
                Some(-7),
                None,
                "layer 1 width must be positive, found -7",
            ),
            (
                1,
                None,
                Some(-1),
                "layer 1 clearance must be non-negative, found -1",
            ),
            (
                2,
                None,
                Some(i64::MAX),
                "layer 2 clearance + ceil(width / 2) overflows i64",
            ),
        ];
        for (layer, width, clearance, message) in cases {
            let mut bad = two_layer_options();
            for entry in bad.layers.iter_mut().filter(|entry| entry.layer == layer) {
                entry.width = width;
                entry.clearance = clearance;
            }
            let error = route_net(&empty_cell("EMPTY"), &[(0, 0), (10, 0)], &bad, &[]).unwrap_err();
            assert_eq!(
                error,
                RouterError::InvalidOptions(message.to_string()),
                "layer {layer} width {width:?} clearance {clearance:?}"
            );
            // The batch router reports the same named error per net.
            let batch = route_nets(&empty_cell("EMPTY"), &[vec![(0, 0), (10, 0)]], &bad);
            assert_eq!(batch.unrouted.len(), 1);
            assert_eq!(batch.unrouted[0].reason, error);
        }
    }
}
