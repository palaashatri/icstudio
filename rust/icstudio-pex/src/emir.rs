//! EM/IR: resistive power-network extraction, static voltage drop, and
//! electromigration screening.
//!
//! The layout is flattened from the top cell (the same bounding-rectangle
//! convention as PEX) and every shape on a layer/datatype with a sheet
//! resistance becomes a one-dimensional conductor:
//!
//! - a shape is a resistor along its longer axis with
//!   `R = sheet * L / W` (ohms per square times length over width);
//! - its two terminals are the midpoints of its short edges;
//! - shapes on the same layer/datatype that touch belong to the same net
//!   (union-find, exactly as in PEX) and their nearest terminals are joined,
//!   so a chain of shapes becomes a series network;
//! - nets are named `N$<id>` in first-shape order because the layout model
//!   carries no text labels.
//!
//! Each net is then solved as `G v = i` with the shared preconditioned
//! conjugate-gradient solver. Dirichlet anchors are ideal supply pads, loads
//! are current sinks, and the branch current is `(v_a - v_b) / R`. Anchored
//! nodes are eliminated into the right-hand side, so the solved block is
//! symmetric positive definite whenever every free node is connected to an
//! anchor.
//!
//! Electromigration screening compares the branch current density
//! `J = |I| / (width * thickness)` with the configured limit
//! (`em_ratio = J / limit`, a violation above one). Lifetime uses Black's
//! equation `MTTF = A * J^-n * exp(Ea / (k T))`: with `J` in A/m^2, `Ea` in
//! electronvolts, `k` in eV/K, `T` in kelvin, and `A` in
//! `hours * (A/m^2)^n`, the result is in hours. `MTTF` decreases strictly
//! with `J` and with `T` for positive `n` and `Ea`.
//!
//! Bounded approximations, documented rather than silently assumed:
//!
//! - paths and polygons are reduced to their bounding rectangles and a shape
//!   carries current along one axis only (no current spreading across the
//!   width);
//! - inter-layer connections (vias) are not modelled: shapes connect only on
//!   the same layer/datatype, so a multi-layer stack is several nets unless a
//!   single layer carries the whole path;
//! - a touching pair is joined at its nearest terminals: end-to-end chains
//!   are exact, T junctions are lumped;
//! - there is no capacitance, inductance, or temperature feedback: this is
//!   static resistive IR drop at one temperature.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_project::{Layout, Rect, Transform};

use crate::PexError;
use crate::electrostatic::{DEFAULT_MAX_ITERATIONS, DEFAULT_TOLERANCE};
use crate::extract::{UnionFind, bounding_rect, map_rect, shape_resistance, touches};
use crate::linalg::conjugate_gradient_jacobi;

/// Boltzmann constant in electronvolts per kelvin (CODATA 2018).
pub const BOLTZMANN_EV_PER_K: f64 = 8.617_333_262_145e-5;

/// Electrical and reliability properties of the conductor stack.
///
/// Sheet resistances are keyed by GDSII `(layer, datatype)`; every conductor
/// shape must be on a keyed pair. The default temperature is 300.15 K, the
/// default supply 1.8 V, and the default Black parameters are `n = 2`,
/// `Ea = 0.7 eV`, `A = 1` (see [`black_mttf`] for the units).
#[derive(Debug, Clone, PartialEq)]
pub struct EmirStack {
    /// Sheet resistance in ohms per square of every conductor pair.
    pub sheet_resistance_ohm_per_square: BTreeMap<(u16, u16), f64>,
    /// Conductor thickness in metres, finite and positive.
    pub metal_thickness_m: f64,
    /// Electromigration current-density limit in A/m^2, finite and positive.
    pub current_density_limit_a_per_m2: f64,
    /// Voltage of the ideal supply pads, finite and non-negative.
    pub supply_voltage_v: f64,
    /// Operating temperature in kelvin, finite and positive.
    pub temperature_k: f64,
    /// Black exponent `n`, finite and positive.
    pub black_n: f64,
    /// Black activation energy in electronvolts, finite and positive.
    pub black_activation_ev: f64,
    /// Black coefficient `A` in `hours * (A/m^2)^n`, finite and positive.
    pub black_coefficient: f64,
}

impl EmirStack {
    /// Validated stack with the documented default supply, temperature, and
    /// Black parameters; change the public fields afterwards as needed.
    pub fn new(
        sheet_resistance_ohm_per_square: BTreeMap<(u16, u16), f64>,
        metal_thickness_m: f64,
        current_density_limit_a_per_m2: f64,
    ) -> Result<Self, PexError> {
        let stack = EmirStack {
            sheet_resistance_ohm_per_square,
            metal_thickness_m,
            current_density_limit_a_per_m2,
            supply_voltage_v: 1.8,
            temperature_k: 300.15,
            black_n: 2.0,
            black_activation_ev: 0.7,
            black_coefficient: 1.0,
        };
        stack.validate()?;
        Ok(stack)
    }

    /// Checks every property is finite and in range, and that at least one
    /// conductor pair is configured.
    pub fn validate(&self) -> Result<(), PexError> {
        if self.sheet_resistance_ohm_per_square.is_empty() {
            return Err(PexError(
                "EM/IR stack needs at least one conductor layer".to_string(),
            ));
        }
        for ((layer, datatype), sheet) in &self.sheet_resistance_ohm_per_square {
            if !sheet.is_finite() || *sheet <= 0.0 {
                return Err(PexError(format!(
                    "conductor layer ({layer}, {datatype}) has invalid sheet resistance {sheet}, \
                     expected finite and positive"
                )));
            }
        }
        if !self.metal_thickness_m.is_finite() || self.metal_thickness_m <= 0.0 {
            return Err(PexError(format!(
                "metal thickness must be finite and positive, found {}",
                self.metal_thickness_m
            )));
        }
        if !self.current_density_limit_a_per_m2.is_finite()
            || self.current_density_limit_a_per_m2 <= 0.0
        {
            return Err(PexError(format!(
                "current density limit must be finite and positive, found {}",
                self.current_density_limit_a_per_m2
            )));
        }
        if !self.supply_voltage_v.is_finite() || self.supply_voltage_v < 0.0 {
            return Err(PexError(format!(
                "supply voltage must be finite and non-negative, found {}",
                self.supply_voltage_v
            )));
        }
        if !self.temperature_k.is_finite() || self.temperature_k <= 0.0 {
            return Err(PexError(format!(
                "temperature must be finite and positive, found {}",
                self.temperature_k
            )));
        }
        if !self.black_n.is_finite() || self.black_n <= 0.0 {
            return Err(PexError(format!(
                "Black exponent must be finite and positive, found {}",
                self.black_n
            )));
        }
        if !self.black_activation_ev.is_finite() || self.black_activation_ev <= 0.0 {
            return Err(PexError(format!(
                "Black activation energy must be finite and positive, found {}",
                self.black_activation_ev
            )));
        }
        if !self.black_coefficient.is_finite() || self.black_coefficient <= 0.0 {
            return Err(PexError(format!(
                "Black coefficient must be finite and positive, found {}",
                self.black_coefficient
            )));
        }
        Ok(())
    }
}

/// Mean time to failure in hours from Black's equation
/// `MTTF = A * J^-n * exp(Ea / (k T))`.
///
/// `J` is the current density in A/m^2 (finite and positive), `Ea` is in
/// electronvolts, `k` is [`BOLTZMANN_EV_PER_K`], `T` is the stack temperature
/// in kelvin, and `A` is the stack coefficient in `hours * (A/m^2)^n`.
pub fn black_mttf(stack: &EmirStack, current_density_a_per_m2: f64) -> Result<f64, PexError> {
    stack.validate()?;
    if !current_density_a_per_m2.is_finite() || current_density_a_per_m2 <= 0.0 {
        return Err(PexError(format!(
            "current density must be finite and positive, found {current_density_a_per_m2}"
        )));
    }
    let exponent = stack.black_activation_ev / (BOLTZMANN_EV_PER_K * stack.temperature_k);
    Ok(stack.black_coefficient * current_density_a_per_m2.powf(-stack.black_n) * exponent.exp())
}

/// One load current drawn from a named net.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadCurrent {
    /// Extracted net name (`N$<id>`).
    pub net: String,
    /// Current drawn by the load in amperes; positive is a sink.
    pub current_a: f64,
}

/// One node of the extracted resistive network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmirNode {
    /// X coordinate in database units.
    pub x: i64,
    /// Y coordinate in database units.
    pub y: i64,
    /// Hierarchical cell path (`TOP` or `TOP/<instance>/...`).
    pub cell_path: String,
}

/// One resistor of the extracted network.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirResistor {
    /// Node index of the positive terminal.
    pub from: usize,
    /// Node index of the negative terminal.
    pub to: usize,
    /// Resistance in ohms, finite and positive.
    pub resistance_ohm: f64,
    /// Conductor width perpendicular to the current direction, in metres.
    pub width_m: f64,
}

/// Resistive network extracted from a flattened layout.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirNetwork {
    /// Net name of every node (parallel to `nodes`).
    pub nets: Vec<String>,
    /// Network nodes in first-occurrence order.
    pub nodes: Vec<EmirNode>,
    /// Network resistors in shape order.
    pub resistors: Vec<EmirResistor>,
}

impl EmirNetwork {
    /// Sorted unique net names.
    pub fn net_names(&self) -> Vec<String> {
        self.nets
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Global node indices of `net`, ascending.
    pub fn nodes_of(&self, net: &str) -> Vec<usize> {
        (0..self.nodes.len())
            .filter(|index| self.nets[*index] == net)
            .collect()
    }
}

/// One flattened conductor shape with its hierarchy path.
struct FlatConductor {
    spec: (u16, u16),
    rect: Rect,
    cell_path: String,
}

/// Extracts the resistive network of every shape on a configured conductor
/// layer, grouping touching shapes of the same layer/datatype into nets.
pub fn extract_emir_network(layout: &Layout, stack: &EmirStack) -> Result<EmirNetwork, PexError> {
    stack.validate()?;
    layout.validate()?;
    let shapes = flatten_conductors(layout, stack)?;
    if shapes.is_empty() {
        return Err(PexError(
            "layout has no shapes on the configured conductor layers".to_string(),
        ));
    }
    let dbu_in_meters = layout.dbu_in_meters;

    // Nets: same layer/datatype shapes that touch or overlap merge, exactly as
    // in PEX. There is no contact role in the stack, so layers stay separate.
    let mut net_find = UnionFind::new(shapes.len());
    for first in 0..shapes.len() {
        for second in first + 1..shapes.len() {
            if shapes[first].spec == shapes[second].spec
                && touches(shapes[first].rect, shapes[second].rect)
            {
                net_find.union(first, second);
            }
        }
    }
    let mut root_to_net: BTreeMap<usize, usize> = BTreeMap::new();
    let mut net_of_shape = Vec::with_capacity(shapes.len());
    for shape in 0..shapes.len() {
        let root = net_find.find(shape);
        let next = root_to_net.len();
        let net = *root_to_net.entry(root).or_insert(next);
        net_of_shape.push(net);
    }
    let net_names: Vec<String> = (0..root_to_net.len()).map(|id| format!("N${id}")).collect();

    // One two-terminal resistor per shape, oriented along its longer axis.
    let mut nodes: Vec<EmirNode> = Vec::new();
    let mut node_net: Vec<usize> = Vec::new();
    let mut terminals: Vec<[usize; 2]> = Vec::with_capacity(shapes.len());
    let mut resistances: Vec<f64> = Vec::with_capacity(shapes.len());
    let mut widths: Vec<f64> = Vec::with_capacity(shapes.len());
    for (index, shape) in shapes.iter().enumerate() {
        let sheet = *stack
            .sheet_resistance_ohm_per_square
            .get(&shape.spec)
            .expect("flattened shapes are on configured layers");
        let resistance = shape_resistance(sheet, shape.rect)?;
        let [a, b] = terminal_points(shape.rect);
        let mut ids = [0usize; 2];
        for (terminal, point) in [a, b].into_iter().enumerate() {
            ids[terminal] = nodes.len();
            nodes.push(EmirNode {
                x: point.0,
                y: point.1,
                cell_path: shape.cell_path.clone(),
            });
            node_net.push(net_of_shape[index]);
        }
        terminals.push(ids);
        resistances.push(resistance);
        widths.push(short_extent(shape.rect) as f64 * dbu_in_meters);
    }

    // Join touching shapes at their nearest terminals.
    let mut junction_find = UnionFind::new(nodes.len());
    for first in 0..shapes.len() {
        for second in first + 1..shapes.len() {
            if shapes[first].spec != shapes[second].spec
                || !touches(shapes[first].rect, shapes[second].rect)
            {
                continue;
            }
            let mut best: Option<(i128, usize, usize)> = None;
            for a in 0..2 {
                for b in 0..2 {
                    let point_a = point_of(&nodes[terminals[first][a]]);
                    let point_b = point_of(&nodes[terminals[second][b]]);
                    let distance = distance_squared(point_a, shapes[second].rect)
                        + distance_squared(point_b, shapes[first].rect);
                    if best.is_none_or(|(best_distance, best_a, best_b)| {
                        (distance, a, b) < (best_distance, best_a, best_b)
                    }) {
                        best = Some((distance, a, b));
                    }
                }
            }
            let (_, a, b) = best.expect("every shape has two terminals");
            junction_find.union(terminals[first][a], terminals[second][b]);
        }
    }

    // Compact the merged terminals into deterministic node ids.
    let mut root_to_node: BTreeMap<usize, usize> = BTreeMap::new();
    let mut canonical = Vec::with_capacity(nodes.len());
    for node in 0..nodes.len() {
        let root = junction_find.find(node);
        let next = root_to_node.len();
        canonical.push(*root_to_node.entry(root).or_insert(next));
    }
    let node_count = root_to_node.len();
    let mut compact_nodes: Vec<Option<EmirNode>> = vec![None; node_count];
    let mut compact_nets: Vec<Option<usize>> = vec![None; node_count];
    for node in 0..nodes.len() {
        let id = canonical[node];
        if compact_nodes[id].is_none() {
            compact_nodes[id] = Some(nodes[node].clone());
            compact_nets[id] = Some(node_net[node]);
        }
    }
    let nodes: Vec<EmirNode> = compact_nodes
        .into_iter()
        .map(|node| node.expect("every merged node has a first occurrence"))
        .collect();
    let nets: Vec<String> = compact_nets
        .into_iter()
        .map(|net| net_names[net.expect("every merged node has a net")].clone())
        .collect();

    let mut resistors = Vec::with_capacity(shapes.len());
    for (index, [a, b]) in terminals.iter().enumerate() {
        let (from, to) = (canonical[*a], canonical[*b]);
        if from == to {
            continue;
        }
        resistors.push(EmirResistor {
            from,
            to,
            resistance_ohm: resistances[index],
            width_m: widths[index],
        });
    }

    Ok(EmirNetwork {
        nets,
        nodes,
        resistors,
    })
}

fn flatten_conductors(layout: &Layout, stack: &EmirStack) -> Result<Vec<FlatConductor>, PexError> {
    let mut shapes = Vec::new();
    let mut path = vec![layout.top.clone()];
    let mut chain = Vec::new();
    visit(
        layout,
        &layout.top,
        &mut path,
        &mut chain,
        stack,
        &mut shapes,
    )?;
    Ok(shapes)
}

fn visit(
    layout: &Layout,
    cell_name: &str,
    path: &mut Vec<String>,
    chain: &mut Vec<(Transform, (i64, i64))>,
    stack: &EmirStack,
    out: &mut Vec<FlatConductor>,
) -> Result<(), PexError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        PexError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        let spec = (shape.layer, shape.datatype);
        if !stack.sheet_resistance_ohm_per_square.contains_key(&spec) {
            continue;
        }
        out.push(FlatConductor {
            spec,
            rect: map_rect(bounding_rect(&shape.geometry), chain)?,
            cell_path: path.join("/"),
        });
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        path.push(instance.name.clone());
        visit(layout, &instance.cell, path, chain, stack, out)?;
        path.pop();
        chain.pop();
    }
    Ok(())
}

/// Midpoint of an interval, rounded towards the lower coordinate.
fn midpoint(min: i64, max: i64) -> i64 {
    ((i128::from(min) + i128::from(max)) / 2) as i64
}

/// Terminals at the midpoints of the two short edges.
fn terminal_points(rect: Rect) -> [(i64, i64); 2] {
    let width = i128::from(rect.max_x) - i128::from(rect.min_x);
    let height = i128::from(rect.max_y) - i128::from(rect.min_y);
    if width >= height {
        let y = midpoint(rect.min_y, rect.max_y);
        [(rect.min_x, y), (rect.max_x, y)]
    } else {
        let x = midpoint(rect.min_x, rect.max_x);
        [(x, rect.min_y), (x, rect.max_y)]
    }
}

/// Shorter extent of the rectangle, in database units.
fn short_extent(rect: Rect) -> i128 {
    let width = i128::from(rect.max_x) - i128::from(rect.min_x);
    let height = i128::from(rect.max_y) - i128::from(rect.min_y);
    width.min(height)
}

fn point_of(node: &EmirNode) -> (i64, i64) {
    (node.x, node.y)
}

/// Squared Euclidean distance from a point to a closed rectangle (zero inside).
fn distance_squared(point: (i64, i64), rect: Rect) -> i128 {
    let dx = if point.0 < rect.min_x {
        i128::from(rect.min_x) - i128::from(point.0)
    } else if point.0 > rect.max_x {
        i128::from(point.0) - i128::from(rect.max_x)
    } else {
        0
    };
    let dy = if point.1 < rect.min_y {
        i128::from(rect.min_y) - i128::from(point.1)
    } else if point.1 > rect.max_y {
        i128::from(point.1) - i128::from(rect.max_y)
    } else {
        0
    };
    dx * dx + dy * dy
}

/// Dirichlet voltage anchor: an ideal supply pad holding one node at a fixed
/// voltage.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirAnchor {
    /// Global node index of the network.
    pub node: usize,
    /// Fixed voltage in volts, finite.
    pub voltage_v: f64,
}

/// Current drawn from one node; positive values sink current out of the
/// network (a load), negative values source it.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirInjection {
    /// Global node index of the network.
    pub node: usize,
    /// Drawn current in amperes, finite.
    pub current_a: f64,
}

/// Controls of the conjugate-gradient solve.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirOptions {
    /// Relative residual tolerance, finite and positive.
    pub tolerance: f64,
    /// Iteration cap, positive.
    pub max_iterations: usize,
}

impl Default for EmirOptions {
    fn default() -> Self {
        EmirOptions {
            tolerance: DEFAULT_TOLERANCE,
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }
}

impl EmirOptions {
    /// Checks the tolerance is finite and positive and the cap is positive.
    pub fn validate(&self) -> Result<(), PexError> {
        if !self.tolerance.is_finite() || self.tolerance <= 0.0 {
            return Err(PexError(format!(
                "conjugate-gradient tolerance must be finite and positive, found {}",
                self.tolerance
            )));
        }
        if self.max_iterations == 0 {
            return Err(PexError(
                "conjugate-gradient iteration cap must be positive".to_string(),
            ));
        }
        Ok(())
    }
}

/// One solved network node.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// X coordinate in database units.
    pub x: i64,
    /// Y coordinate in database units.
    pub y: i64,
    /// Hierarchical cell path.
    pub cell_path: String,
    /// Solved voltage in volts.
    pub voltage: f64,
    /// Drop from the highest anchor voltage, in volts
    /// (`reference - voltage`, so it can be negative when an anchor is not
    /// the maximum).
    pub ir_drop: f64,
}

/// One solved network branch.
#[derive(Debug, Clone, PartialEq)]
pub struct Branch {
    /// Local index of the positive terminal in [`EmirResult::nodes`].
    pub from: usize,
    /// Local index of the negative terminal in [`EmirResult::nodes`].
    pub to: usize,
    /// Resistance in ohms.
    pub resistance: f64,
    /// Signed current from `from` to `to`, in amperes.
    pub current_a: f64,
    /// Conductor width perpendicular to the current direction, in metres.
    pub width_m: f64,
    /// `|current| / (width * thickness)`, in A/m^2.
    pub current_density_a_per_m2: f64,
    /// `current_density / limit`; above one is an electromigration violation.
    pub em_ratio: f64,
}

impl Branch {
    /// Whether the branch exceeds the electromigration current-density limit.
    pub fn violates_em_limit(&self) -> bool {
        self.em_ratio > 1.0
    }
}

/// Result of one EM/IR solve of a net.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirResult {
    /// Solved net name.
    pub net: String,
    /// Nodes of the net, in ascending global index order.
    pub nodes: Vec<Node>,
    /// Resistors of the net, in network resistor order.
    pub branches: Vec<Branch>,
    /// Largest node IR drop in volts.
    pub max_ir_drop_v: f64,
    /// Largest branch EM ratio (zero without branches).
    pub worst_em_ratio: f64,
    /// Total dissipated power in watts (`sum I^2 R`).
    pub power_dissipated_w: f64,
    /// Conjugate-gradient iterations (zero when every node is anchored).
    pub iterations: usize,
    /// Relative residual of the solve.
    pub residual: f64,
}

impl EmirResult {
    /// Stable JSON rendering of the full result.
    pub fn to_json(&self) -> String {
        let nodes = self
            .nodes
            .iter()
            .map(|node| {
                format!(
                    "{{\"x\":{},\"y\":{},\"cellPath\":{},\"voltage\":{},\"irDrop\":{}}}",
                    node.x,
                    node.y,
                    json_string(&node.cell_path),
                    node.voltage,
                    node.ir_drop
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let branches = self
            .branches
            .iter()
            .map(|branch| {
                format!(
                    "{{\"from\":{},\"to\":{},\"resistance\":{},\"currentA\":{},\
\"widthM\":{},\"currentDensityAPerM2\":{},\"emRatio\":{}}}",
                    branch.from,
                    branch.to,
                    branch.resistance,
                    branch.current_a,
                    branch.width_m,
                    branch.current_density_a_per_m2,
                    branch.em_ratio
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"net\":{},\"maxIrDropV\":{},\"worstEmRatio\":{},\"powerDissipatedW\":{},\
\"iterations\":{},\"residual\":{},\"nodes\":[{}],\"branches\":[{}]}}",
            json_string(&self.net),
            self.max_ir_drop_v,
            self.worst_em_ratio,
            self.power_dissipated_w,
            self.iterations,
            self.residual,
            nodes,
            branches
        )
    }
}

/// Solves the sub-network of `net`.
///
/// Anchors are Dirichlet voltages, injections are drawn currents (positive
/// sinks), and both name global nodes of `network`. Resistors that do not lie
/// entirely inside `net` are ignored. The result renumbers the net's nodes
/// from zero in ascending global order.
pub fn solve_emir(
    network: &EmirNetwork,
    stack: &EmirStack,
    net: &str,
    anchors: &[EmirAnchor],
    injections: &[EmirInjection],
    options: &EmirOptions,
) -> Result<EmirResult, PexError> {
    stack.validate()?;
    options.validate()?;
    let global_nodes = network.nodes_of(net);
    if global_nodes.is_empty() {
        return Err(PexError(format!("net '{net}' has no extracted nodes")));
    }
    let local_index: BTreeMap<usize, usize> = global_nodes
        .iter()
        .enumerate()
        .map(|(local, global)| (*global, local))
        .collect();
    let count = global_nodes.len();

    let mut fixed: Vec<Option<f64>> = vec![None; count];
    for anchor in anchors {
        let Some(&local) = local_index.get(&anchor.node) else {
            return Err(PexError(format!(
                "anchor node {} is not in net '{net}'",
                anchor.node
            )));
        };
        if !anchor.voltage_v.is_finite() {
            return Err(PexError(format!(
                "anchor voltage must be finite, found {}",
                anchor.voltage_v
            )));
        }
        if fixed[local].is_some() {
            return Err(PexError(format!(
                "node {} of net '{net}' is anchored twice",
                anchor.node
            )));
        }
        fixed[local] = Some(anchor.voltage_v);
    }
    if fixed.iter().all(Option::is_none) {
        return Err(PexError(format!(
            "net '{net}' has no Dirichlet voltage anchor"
        )));
    }
    let mut drawn = vec![0.0; count];
    for injection in injections {
        let Some(&local) = local_index.get(&injection.node) else {
            return Err(PexError(format!(
                "injection node {} is not in net '{net}'",
                injection.node
            )));
        };
        if !injection.current_a.is_finite() {
            return Err(PexError(format!(
                "injected current must be finite, found {}",
                injection.current_a
            )));
        }
        drawn[local] += injection.current_a;
    }

    // Conductance adjacency of the net's resistors.
    let mut adjacency: Vec<Vec<(usize, f64)>> = vec![Vec::new(); count];
    let mut net_resistors = Vec::new();
    for resistor in &network.resistors {
        let (Some(&from), Some(&to)) = (
            local_index.get(&resistor.from),
            local_index.get(&resistor.to),
        ) else {
            continue;
        };
        if !resistor.resistance_ohm.is_finite() || resistor.resistance_ohm <= 0.0 {
            return Err(PexError(format!(
                "resistor {}-{} has invalid resistance {}",
                resistor.from, resistor.to, resistor.resistance_ohm
            )));
        }
        if !resistor.width_m.is_finite() || resistor.width_m <= 0.0 {
            return Err(PexError(format!(
                "resistor {}-{} has invalid width {}",
                resistor.from, resistor.to, resistor.width_m
            )));
        }
        let conductance = 1.0 / resistor.resistance_ohm;
        adjacency[from].push((to, conductance));
        adjacency[to].push((from, conductance));
        net_resistors.push((from, to, resistor.resistance_ohm, resistor.width_m));
    }

    let mut free_index: Vec<Option<usize>> = vec![None; count];
    let mut free_count = 0;
    for (node, entry) in free_index.iter_mut().enumerate() {
        if fixed[node].is_none() {
            *entry = Some(free_count);
            free_count += 1;
        }
    }
    let mut diagonal = vec![0.0; free_count];
    for (node, entry) in free_index.iter().enumerate() {
        let Some(free) = *entry else {
            continue;
        };
        diagonal[free] = adjacency[node]
            .iter()
            .map(|(_, conductance)| conductance)
            .sum();
        if diagonal[free] <= 0.0 {
            return Err(PexError(format!(
                "node {node} of net '{net}' has no conductive path"
            )));
        }
    }
    let mut rhs = vec![0.0; free_count];
    for (node, entry) in free_index.iter().enumerate() {
        let Some(free) = *entry else {
            continue;
        };
        rhs[free] = -drawn[node];
        for (other, conductance) in &adjacency[node] {
            if let Some(voltage) = fixed[*other] {
                rhs[free] += conductance * voltage;
            }
        }
    }

    let apply = |x: &[f64], out: &mut [f64]| {
        for (node, entry) in free_index.iter().enumerate() {
            let Some(free) = *entry else {
                continue;
            };
            let mut value = 0.0;
            for (other, conductance) in &adjacency[node] {
                // Anchored neighbours belong to the right-hand side: the
                // free block only sees the unknown voltages.
                let other_voltage = match free_index[*other] {
                    Some(other_free) => x[other_free],
                    None => 0.0,
                };
                value += conductance * (x[free] - other_voltage);
            }
            out[free] = value;
        }
    };

    let (solution, iterations, residual) = if free_count == 0 {
        (Vec::new(), 0, 0.0)
    } else {
        let outcome = conjugate_gradient_jacobi(
            apply,
            &diagonal,
            &rhs,
            options.tolerance,
            options.max_iterations,
        )
        .map_err(PexError)?;
        if !outcome.converged {
            return Err(PexError(format!(
                "EM/IR solve did not converge in {} iterations (relative residual {})",
                outcome.iterations, outcome.residual
            )));
        }
        (outcome.solution, outcome.iterations, outcome.residual)
    };

    let mut voltages = vec![0.0; count];
    for (node, entry) in free_index.iter().enumerate() {
        voltages[node] = match entry {
            Some(free) => solution[*free],
            None => fixed[node].expect("anchored node"),
        };
    }
    let reference = anchors
        .iter()
        .map(|anchor| anchor.voltage_v)
        .fold(f64::NEG_INFINITY, f64::max);

    let nodes: Vec<Node> = global_nodes
        .iter()
        .enumerate()
        .map(|(local, global)| {
            let source = &network.nodes[*global];
            Node {
                x: source.x,
                y: source.y,
                cell_path: source.cell_path.clone(),
                voltage: voltages[local],
                ir_drop: reference - voltages[local],
            }
        })
        .collect();
    let branches: Vec<Branch> = net_resistors
        .iter()
        .map(|(from, to, resistance, width)| {
            let current = (voltages[*from] - voltages[*to]) / resistance;
            let density = current.abs() / (width * stack.metal_thickness_m);
            Branch {
                from: *from,
                to: *to,
                resistance: *resistance,
                current_a: current,
                width_m: *width,
                current_density_a_per_m2: density,
                em_ratio: density / stack.current_density_limit_a_per_m2,
            }
        })
        .collect();
    let max_ir_drop_v = nodes
        .iter()
        .map(|node| node.ir_drop)
        .fold(f64::NEG_INFINITY, f64::max);
    let worst_em_ratio = branches
        .iter()
        .map(|branch| branch.em_ratio)
        .fold(0.0, f64::max);
    let power_dissipated_w = branches
        .iter()
        .map(|branch| branch.current_a * branch.current_a * branch.resistance)
        .sum();

    Ok(EmirResult {
        net: net.to_string(),
        nodes,
        branches,
        max_ir_drop_v,
        worst_em_ratio,
        power_dissipated_w,
        iterations,
        residual,
    })
}

/// Layout-level EM/IR driver: one net at a time, with one ideal supply pad and
/// one load point.
///
/// Because the layout model carries no pad or load geometry, a supply net is
/// anchored at its first node (lowest global index) and its total load current
/// is drawn at its last node. Nets without nodes, or loads on a net that is
/// not a supply net, are errors.
#[derive(Debug, Clone, PartialEq)]
pub struct EmirSolver {
    /// Conductor stack and reliability limits.
    pub stack: EmirStack,
    /// Nets held at [`EmirStack::supply_voltage_v`] by an ideal pad.
    pub supply_nets: Vec<String>,
    /// Loads drawn from named nets.
    pub loads: Vec<LoadCurrent>,
    /// Conjugate-gradient controls.
    pub options: EmirOptions,
}

impl EmirSolver {
    /// Solver with default options and no supplies or loads.
    pub fn new(stack: EmirStack) -> Self {
        EmirSolver {
            stack,
            supply_nets: Vec::new(),
            loads: Vec::new(),
            options: EmirOptions::default(),
        }
    }

    /// Extracts `layout` and solves every net carrying a supply or a load.
    pub fn solve(&self, layout: &Layout) -> Result<Vec<EmirResult>, PexError> {
        let network = extract_emir_network(layout, &self.stack)?;
        self.solve_network(&network)
    }

    /// Solves every net carrying a supply or a load of an extracted network.
    pub fn solve_network(&self, network: &EmirNetwork) -> Result<Vec<EmirResult>, PexError> {
        let mut involved: BTreeSet<&str> = self.supply_nets.iter().map(String::as_str).collect();
        for load in &self.loads {
            involved.insert(load.net.as_str());
        }
        let mut results = Vec::new();
        for net in involved {
            let nodes = network.nodes_of(net);
            if nodes.is_empty() {
                return Err(PexError(format!("net '{net}' has no extracted nodes")));
            }
            let has_supply = self.supply_nets.iter().any(|name| name == net);
            let has_load = self.loads.iter().any(|load| load.net == net);
            if has_load && !has_supply {
                return Err(PexError(format!(
                    "load on net '{net}' has no supply anchor"
                )));
            }
            let anchors = [EmirAnchor {
                node: nodes[0],
                voltage_v: self.stack.supply_voltage_v,
            }];
            let load: f64 = self
                .loads
                .iter()
                .filter(|load| load.net == net)
                .map(|load| load.current_a)
                .sum();
            let injections = if load == 0.0 {
                Vec::new()
            } else {
                vec![EmirInjection {
                    node: *nodes.last().expect("non-empty nodes"),
                    current_a: load,
                }]
            };
            results.push(solve_emir(
                network,
                &self.stack,
                net,
                &anchors,
                &injections,
                &self.options,
            )?);
        }
        Ok(results)
    }
}

/// Minimal JSON string escaping for the persisted report.
fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}
