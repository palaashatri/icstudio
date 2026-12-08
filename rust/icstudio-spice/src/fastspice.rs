//! FastSPICE reference slice: hypergraph partitioning, repeated-instance
//! grouping with LU reuse, and a partitioned operating point.
//!
//! This is the auditable reference implementation of the M5 FastSPICE track
//! (constitution §10.2), not a production accelerator. It is deliberately
//! dense and single-threaded: the value is that every approximation is
//! explicit and measured.
//!
//! # Partitioning
//!
//! The circuit is a hypergraph whose vertices are the MNA unknowns: every
//! non-ground circuit node plus one branch unknown per voltage source or
//! inductor. Each element is a hyperedge over the unknowns it touches (a
//! voltage source or inductor also touches its branch unknown). Elements that
//! share an unknown are merged with union-find, so a block is one connected
//! component of the circuit graph.
//!
//! Ground (node 0) is the global reference: it is a terminal of many elements
//! but it never merges blocks. It is still listed in a block's node set, so it
//! is the one net that can be shared by several blocks; [`Partitioning::cross_nets`]
//! counts distinct shared nets. Because every non-ground net merges its
//! elements, that count is 0 for a single block and 1 when a split circuit is
//! grounded in more than one block.
//!
//! # Repeated instances
//!
//! Each block gets a structural fingerprint: every element becomes a
//! descriptor of its kind, its value fields, and its terminals renamed to
//! local labels assigned by first appearance. The descriptors are sorted and
//! joined, so blocks with identical structure and values share a fingerprint.
//! Blocks of one group may reuse the representative's LU factorisation when
//! the unknowns of the two blocks correspond by an exact permutation and the
//! fixed boundary voltages and local matrices agree exactly under it.
//! [`FastSpiceReport::reused_block_solves`] counts only reuses that passed
//! those checks.
//!
//! # Partitioned solve
//!
//! One sweep solves every block in index order with its boundary node
//! voltages held at the latest global iterate (block Gauss-Seidel). Sweeps
//! repeat until the global Newton update meets the [`AccuracyMode`]
//! tolerances; [`FastSpiceReport::max_residual`] is the infinity norm of the
//! final MNA residual `A(x) x - b`. A partitioned operating point is accepted
//! only when it converges; source stepping retries from zero when the direct
//! attempt fails, exactly like [`Circuit::operating_point`].

use std::collections::{BTreeMap, BTreeSet};

use icstudio_platform::json::escape;

use crate::linalg::Matrix;
use crate::simulate::significant;
use crate::{AccuracyMode, Circuit, Element, GMIN, RealSystem, SimError, Solution, invalid};

/// Maximum number of block summaries carried by one bounded report.
pub const MAX_REPORT_BLOCKS: usize = 16;

/// One connected component of the circuit hypergraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Position of the block in [`Partitioning::blocks`].
    pub index: usize,
    /// Element indices, sorted.
    pub elements: Vec<usize>,
    /// Circuit node indices touched by the block, sorted. Ground (0) is
    /// included when the block is grounded.
    pub nodes: Vec<usize>,
    /// Nodes also touched by another block, sorted. Normally just ground.
    pub boundary_nodes: Vec<usize>,
}

/// Connected blocks of a circuit plus the number of nets that cross them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Partitioning {
    /// Blocks ordered by their smallest element index.
    pub blocks: Vec<Block>,
    /// Distinct nets incident to elements of more than one block.
    pub cross_nets: usize,
}

/// Blocks sharing one structural fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Canonical structural text of the group.
    pub fingerprint: String,
    /// Member block indices, sorted.
    pub blocks: Vec<usize>,
    /// Number of member blocks (`blocks.len()`).
    pub count: usize,
}

/// Structural grouping of the blocks of one partitioning.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepeatedInstances {
    /// Groups ordered by their smallest member block.
    pub groups: Vec<Group>,
    /// Blocks whose fingerprint occurs exactly once.
    pub unique: usize,
    /// Blocks whose fingerprint occurs more than once (every member of a
    /// repeated group, including its representative).
    pub repeated: usize,
}

/// One bounded block entry of a [`FastSpiceReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSummary {
    /// Block index.
    pub index: usize,
    /// Number of elements in the block.
    pub elements: usize,
    /// Number of circuit nodes in the block.
    pub nodes: usize,
    /// Number of nodes shared with another block.
    pub boundary_nodes: usize,
    /// Structural fingerprint, truncated for display.
    pub fingerprint: String,
    /// Whether the block's fingerprint occurs more than once.
    pub repeated: bool,
    /// Block solves of this call that reused a representative factorisation.
    pub reused_solves: usize,
}

/// Measured result of one partitioned operating point.
#[derive(Debug, Clone, PartialEq)]
pub struct FastSpiceReport {
    /// Accuracy mode the solve ran under.
    pub accuracy: AccuracyMode,
    /// Number of blocks.
    pub blocks: usize,
    /// Nets shared by more than one block.
    pub cross_nets: usize,
    /// Number of distinct fingerprints.
    pub unique_fingerprints: usize,
    /// Blocks that belong to a repeated fingerprint group.
    pub repeated_instances: usize,
    /// Block solves that genuinely reused a representative LU factorisation,
    /// across every attempt of this call.
    pub reused_block_solves: usize,
    /// Newton sweeps spent by the analysis, across every attempt.
    pub iterations: usize,
    /// Whether the solve converged. A solve that cannot converge is returned
    /// as an error (as in [`Circuit::operating_point_with_accuracy`]), so a
    /// returned report is converged.
    pub converged: bool,
    /// Infinity norm of the final MNA residual `A(x) x - b` (mixed V/A units).
    pub max_residual: f64,
    /// First [`MAX_REPORT_BLOCKS`] block summaries.
    pub block_summaries: Vec<BlockSummary>,
    /// Whether blocks were left out of `block_summaries`.
    pub block_summaries_truncated: bool,
}

impl FastSpiceReport {
    /// Bounded one-line JSON report shared by every surface.
    pub fn to_json(&self) -> String {
        let settings = self.accuracy.settings();
        let summaries = self
            .block_summaries
            .iter()
            .map(|summary| {
                format!(
                    "{{\"index\":{},\"elements\":{},\"nodes\":{},\"boundaryNodes\":{},\
\"repeated\":{},\"reusedSolves\":{},\"fingerprint\":\"{}\"}}",
                    summary.index,
                    summary.elements,
                    summary.nodes,
                    summary.boundary_nodes,
                    summary.repeated,
                    summary.reused_solves,
                    escape(&summary.fingerprint)
                )
            })
            .collect::<Vec<_>>();
        format!(
            "{{\"accuracy\":{{\"mode\":\"{}\",\"reltol\":{},\"abstol\":{},\"vntol\":{},\
\"maxIterations\":{}}},\"blocks\":{},\"crossNets\":{},\"uniqueFingerprints\":{},\
\"repeatedInstances\":{},\"reusedBlockSolves\":{},\"iterations\":{},\"converged\":{},\
\"maxResidual\":{},\"blockSummaries\":[{}],\"blockSummariesTruncated\":{}}}",
            self.accuracy.name(),
            number(settings.reltol),
            number(settings.abstol),
            number(settings.vntol),
            settings.max_iterations,
            self.blocks,
            self.cross_nets,
            self.unique_fingerprints,
            self.repeated_instances,
            self.reused_block_solves,
            self.iterations,
            self.converged,
            number(self.max_residual),
            summaries.join(","),
            self.block_summaries_truncated
        )
    }
}

/// A partitioned operating point and its measured report.
#[derive(Debug, Clone, PartialEq)]
pub struct FastSpiceOutcome {
    /// Accepted operating point.
    pub solution: Solution,
    /// What the partitioner and solver measured.
    pub report: FastSpiceReport,
}

fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// One MNA unknown: a non-ground node voltage or a branch current.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unknown {
    /// Circuit node index (never ground).
    Node(usize),
    /// Element index of a voltage source or inductor.
    Branch(usize),
}

/// Terminals of `element` in a fixed order; branch elements touch their
/// branch unknown after their circuit nodes.
fn element_terminals(index: usize, element: &Element) -> Vec<Unknown> {
    let node = Unknown::Node;
    match element {
        Element::Resistor { a, b, .. } | Element::Capacitor { a, b, .. } => {
            vec![node(*a), node(*b)]
        }
        Element::Inductor { a, b, .. } => vec![node(*a), node(*b), Unknown::Branch(index)],
        Element::VoltageSource {
            positive, negative, ..
        } => vec![node(*positive), node(*negative), Unknown::Branch(index)],
        Element::CurrentSource {
            positive, negative, ..
        } => vec![node(*positive), node(*negative)],
        Element::Diode { anode, cathode, .. } => vec![node(*anode), node(*cathode)],
        Element::Mosfet {
            drain,
            gate,
            source,
            bulk,
            ..
        }
        | Element::Bsim4Mosfet {
            drain,
            gate,
            source,
            bulk,
            ..
        } => vec![node(*drain), node(*gate), node(*source), node(*bulk)],
        Element::VerilogA { terminals, .. } => {
            terminals.iter().map(|&terminal| node(terminal)).collect()
        }
    }
}

/// Label-free descriptor of an element: kind and every value field, but no
/// instance name and no node identity.
fn element_base(element: &Element) -> String {
    match element {
        Element::Resistor { resistance, .. } => format!("R:{resistance}"),
        Element::Capacitor { capacitance, .. } => format!("C:{capacitance}"),
        Element::Inductor { inductance, .. } => format!("L:{inductance}"),
        Element::VoltageSource {
            dc, ac, waveform, ..
        } => format!("V:{dc}:{}:{}:{}", ac.re, ac.im, waveform.is_some()),
        Element::CurrentSource { dc, .. } => format!("I:{dc}"),
        Element::Diode { model, .. } => format!("D:{model:?}"),
        Element::Mosfet {
            width,
            length,
            model,
            ..
        } => format!("M:{width}:{length}:{model:?}"),
        Element::Bsim4Mosfet { card, .. } => format!("B:{card:?}"),
        Element::VerilogA {
            module, parameters, ..
        } => format!("VA:{}:{parameters:?}", module.to_source()),
    }
}

/// Union-find over element indices.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(size: usize) -> Self {
        UnionFind {
            parent: (0..size).collect(),
            rank: vec![0; size],
        }
    }

    fn find(&mut self, index: usize) -> usize {
        let mut root = index;
        while self.parent[root] != root {
            root = self.parent[root];
        }
        let mut current = index;
        while self.parent[current] != current {
            let next = self.parent[current];
            self.parent[current] = root;
            current = next;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a == root_b {
            return;
        }
        match self.rank[root_a].cmp(&self.rank[root_b]) {
            std::cmp::Ordering::Less => self.parent[root_a] = root_b,
            std::cmp::Ordering::Greater => self.parent[root_b] = root_a,
            std::cmp::Ordering::Equal => {
                self.parent[root_b] = root_a;
                self.rank[root_a] += 1;
            }
        }
    }
}

impl Circuit {
    /// Connected blocks of the circuit hypergraph.
    ///
    /// Deterministic: blocks are ordered by their smallest element index and
    /// every `elements`/`nodes` list is sorted.
    pub fn partition(&self) -> Partitioning {
        let mut union = UnionFind::new(self.elements.len());
        let mut owner: BTreeMap<Unknown, usize> = BTreeMap::new();
        for (index, element) in self.elements.iter().enumerate() {
            for terminal in element_terminals(index, element) {
                if terminal == Unknown::Node(0) {
                    continue;
                }
                match owner.get(&terminal) {
                    Some(first) => union.union(*first, index),
                    None => {
                        owner.insert(terminal, index);
                    }
                }
            }
        }
        let mut grouped: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for index in 0..self.elements.len() {
            grouped.entry(union.find(index)).or_default().push(index);
        }
        let mut components: Vec<Vec<usize>> = grouped.into_values().collect();
        components.sort_by_key(|elements| elements[0]);

        let mut blocks: Vec<Block> = Vec::with_capacity(components.len());
        let mut node_owners: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, elements) in components.into_iter().enumerate() {
            let mut nodes = BTreeSet::new();
            for &element in &elements {
                for terminal in element_terminals(element, &self.elements[element]) {
                    if let Unknown::Node(node) = terminal {
                        nodes.insert(node);
                    }
                }
            }
            let nodes: Vec<usize> = nodes.into_iter().collect();
            for &node in &nodes {
                node_owners.entry(node).or_default().push(index);
            }
            blocks.push(Block {
                index,
                elements,
                nodes,
                boundary_nodes: Vec::new(),
            });
        }
        let cross_nets = node_owners
            .values()
            .filter(|owners| owners.len() > 1)
            .count();
        for block in &mut blocks {
            block.boundary_nodes = block
                .nodes
                .iter()
                .copied()
                .filter(|node| node_owners[node].len() > 1)
                .collect();
        }
        Partitioning { blocks, cross_nets }
    }

    /// Structural grouping of the partitioning's blocks.
    ///
    /// Identical blocks (same element kinds, values, and topology up to local
    /// node renaming) share a group. Groups are ordered by their smallest
    /// member block.
    pub fn repeated_instances(&self, partitioning: &Partitioning) -> RepeatedInstances {
        let mut by_fingerprint: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for block in &partitioning.blocks {
            let fingerprint = self.block_fingerprint(block);
            by_fingerprint
                .entry(fingerprint)
                .or_default()
                .push(block.index);
        }
        let mut entries: Vec<(String, Vec<usize>)> = by_fingerprint.into_iter().collect();
        entries.sort_by_key(|(_, blocks)| blocks[0]);
        let groups: Vec<Group> = entries
            .into_iter()
            .map(|(fingerprint, blocks)| Group {
                count: blocks.len(),
                fingerprint,
                blocks,
            })
            .collect();
        let unique = groups.iter().filter(|group| group.count == 1).count();
        let repeated = groups
            .iter()
            .filter(|group| group.count > 1)
            .map(|group| group.count)
            .sum();
        RepeatedInstances {
            groups,
            unique,
            repeated,
        }
    }

    /// Canonical structural text of one block.
    ///
    /// Terminals are renamed to local labels assigned by first appearance over
    /// the block's sorted element list (ground is the fixed label `g`), each
    /// element becomes a descriptor of its kind, values, and renamed
    /// terminals, and the sorted descriptors are joined.
    fn block_fingerprint(&self, block: &Block) -> String {
        let locals = self.block_locals(block);
        let position: BTreeMap<Unknown, usize> = locals
            .iter()
            .enumerate()
            .map(|(index, unknown)| (*unknown, index))
            .collect();
        let mut labels = vec![usize::MAX; locals.len()];
        let mut next = 0usize;
        let mut descriptors = Vec::with_capacity(block.elements.len());
        for &element in &block.elements {
            let mut renamed = Vec::new();
            for terminal in element_terminals(element, &self.elements[element]) {
                if terminal == Unknown::Node(0) {
                    renamed.push("g".to_string());
                    continue;
                }
                let index = position[&terminal];
                if labels[index] == usize::MAX {
                    labels[index] = next;
                    next += 1;
                }
                renamed.push(labels[index].to_string());
            }
            descriptors.push(format!(
                "{}[{}]",
                element_base(&self.elements[element]),
                renamed.join(",")
            ));
        }
        descriptors.sort();
        descriptors.join(";")
    }

    /// Local unknown list of a block: its nodes ascending (ground included),
    /// then one branch unknown per branch element in element order.
    fn block_locals(&self, block: &Block) -> Vec<Unknown> {
        let mut locals: Vec<Unknown> = block
            .nodes
            .iter()
            .map(|node| Unknown::Node(*node))
            .collect();
        for &element in &block.elements {
            if self.elements[element].is_branch() {
                locals.push(Unknown::Branch(element));
            }
        }
        locals
    }

    /// Partitioned DC operating point under the default accuracy.
    pub fn fastspice_operating_point(&self) -> Result<FastSpiceOutcome, SimError> {
        self.fastspice_operating_point_with_accuracy(AccuracyMode::default())
    }

    /// Partitioned DC operating point under `accuracy`.
    ///
    /// Blocks are solved in order by Gauss-Seidel sweeps until the global
    /// Newton update meets the mode's tolerances. If the direct attempt does
    /// not converge, the independent sources are ramped from zero in 20 steps,
    /// each accepted solution seeding the next, as in
    /// [`Circuit::operating_point_with_accuracy`].
    pub fn fastspice_operating_point_with_accuracy(
        &self,
        accuracy: AccuracyMode,
    ) -> Result<FastSpiceOutcome, SimError> {
        let partitioning = self.partition();
        let repeated = self.repeated_instances(&partitioning);
        let layouts: Vec<BlockLayout> = partitioning
            .blocks
            .iter()
            .map(|block| self.block_layout(block))
            .collect();
        let group_of_block = group_indices(&repeated);
        let mut reuse_counts = vec![0usize; partitioning.blocks.len()];
        let initial = vec![0.0; self.unknowns()];

        let mut attempt = self.partitioned_newton(
            &initial,
            1.0,
            accuracy,
            &partitioning,
            &layouts,
            &group_of_block,
            &mut reuse_counts,
        );
        let mut iterations = attempt.iterations;
        if !attempt.converged {
            let mut guess = initial;
            for step in 1..=20 {
                let scale = step as f64 / 20.0;
                let next = self.partitioned_newton(
                    &guess,
                    scale,
                    accuracy,
                    &partitioning,
                    &layouts,
                    &group_of_block,
                    &mut reuse_counts,
                );
                iterations += next.iterations;
                if !next.converged {
                    return Err(next.error.unwrap_or_else(|| {
                        invalid("partitioned Newton did not converge during source stepping")
                    }));
                }
                guess = next.x.clone();
                attempt = next;
            }
        }

        let summaries: Vec<BlockSummary> = partitioning
            .blocks
            .iter()
            .take(MAX_REPORT_BLOCKS)
            .map(|block| {
                let group = &repeated.groups[group_of_block[block.index]];
                BlockSummary {
                    index: block.index,
                    elements: block.elements.len(),
                    nodes: block.nodes.len(),
                    boundary_nodes: block.boundary_nodes.len(),
                    fingerprint: short_fingerprint(&group.fingerprint),
                    repeated: group.count > 1,
                    reused_solves: reuse_counts[block.index],
                }
            })
            .collect();
        let report = FastSpiceReport {
            accuracy,
            blocks: partitioning.blocks.len(),
            cross_nets: partitioning.cross_nets,
            unique_fingerprints: repeated.groups.len(),
            repeated_instances: repeated.repeated,
            reused_block_solves: reuse_counts.iter().sum(),
            iterations,
            converged: attempt.converged,
            max_residual: attempt.max_residual,
            block_summaries_truncated: partitioning.blocks.len() > MAX_REPORT_BLOCKS,
            block_summaries: summaries,
        };
        Ok(FastSpiceOutcome {
            solution: self.solution(attempt.x),
            report,
        })
    }

    /// One block's local layout: its unknowns, elements, and fingerprint.
    fn block_layout(&self, block: &Block) -> BlockLayout {
        BlockLayout {
            locals: self.block_locals(block),
            elements: block.elements.clone(),
            fingerprint: self.block_fingerprint(block),
        }
    }

    /// Global MNA row of an unknown.
    fn global_row(&self, unknown: Unknown) -> usize {
        match unknown {
            Unknown::Node(node) => node - 1,
            Unknown::Branch(element) => {
                self.node_names.len() - 1
                    + self
                        .branch_index(element)
                        .expect("branch element has a branch row")
            }
        }
    }

    /// Value of an unknown in the global iterate; ground is fixed at zero.
    fn unknown_value(&self, x: &[f64], unknown: Unknown) -> f64 {
        match unknown {
            Unknown::Node(0) => 0.0,
            Unknown::Node(node) => x[node - 1],
            Unknown::Branch(element) => {
                x[self.node_names.len() - 1 + self.branch_index(element).expect("branch row")]
            }
        }
    }

    /// Full linearised MNA system at `x` with sources scaled by `scale`.
    fn full_system(&self, x: &[f64], scale: f64) -> Result<RealSystem, SimError> {
        let mut system = RealSystem::new(self.unknowns(), self.node_names.len());
        self.stamp_linear(&mut system, None, scale);
        self.stamp_nonlinear(&mut system, x, None, None, None)?;
        for node in 1..self.node_names.len() {
            system.add_g(node, 0, GMIN);
        }
        Ok(system)
    }

    /// Infinity norm of `A(x) x - b` (mixed volts/amperes).
    fn max_residual(&self, x: &[f64], scale: f64) -> Result<f64, SimError> {
        let system = self.full_system(x, scale)?;
        let mut maximum = 0.0f64;
        for row in 0..x.len() {
            let mut sum = 0.0;
            for (column, value) in x.iter().enumerate() {
                sum += system.matrix.get(row, column) * value;
            }
            maximum = maximum.max((sum - system.rhs[row]).abs());
        }
        Ok(maximum)
    }

    /// Block Gauss-Seidel sweeps until the global update meets `accuracy`.
    #[allow(clippy::too_many_arguments)]
    fn partitioned_newton(
        &self,
        initial: &[f64],
        scale: f64,
        accuracy: AccuracyMode,
        partitioning: &Partitioning,
        layouts: &[BlockLayout],
        group_of_block: &[usize],
        reuse_counts: &mut [usize],
    ) -> PartitionedAttempt {
        let settings = accuracy.settings();
        let nodes = self.node_names.len();
        let mut x = initial.to_vec();
        for iteration in 0..settings.max_iterations {
            let previous = x.clone();
            let mut cache: Vec<Option<CachedFactor>> =
                (0..group_of_block.iter().max().map_or(0, |group| group + 1))
                    .map(|_| None)
                    .collect();
            for block in &partitioning.blocks {
                let group = group_of_block[block.index];
                match self.solve_block(
                    block,
                    &layouts[block.index],
                    &mut x,
                    scale,
                    group,
                    &mut cache,
                ) {
                    Ok(true) => reuse_counts[block.index] += 1,
                    Ok(false) => {}
                    Err(error) => {
                        return PartitionedAttempt {
                            x,
                            iterations: iteration,
                            converged: false,
                            max_residual: f64::INFINITY,
                            error: Some(error),
                        };
                    }
                }
            }
            let max_residual = match self.max_residual(&x, scale) {
                Ok(residual) => residual,
                Err(error) => {
                    return PartitionedAttempt {
                        x,
                        iterations: iteration,
                        converged: false,
                        max_residual: f64::INFINITY,
                        error: Some(error),
                    };
                }
            };
            let converged = x
                .iter()
                .zip(previous.iter())
                .enumerate()
                .all(|(index, (new, old))| {
                    settings.converged((new - old).abs(), *new, index < nodes - 1)
                });
            if converged {
                return PartitionedAttempt {
                    x,
                    iterations: iteration + 1,
                    converged: true,
                    max_residual,
                    error: None,
                };
            }
        }
        let max_residual = match self.max_residual(&x, scale) {
            Ok(residual) => residual,
            Err(error) => {
                return PartitionedAttempt {
                    x,
                    iterations: settings.max_iterations,
                    converged: false,
                    max_residual: f64::INFINITY,
                    error: Some(error),
                };
            }
        };
        PartitionedAttempt {
            x,
            iterations: settings.max_iterations,
            converged: false,
            max_residual,
            error: Some(invalid(format!(
                "partitioned Newton did not converge under {} accuracy after {} sweeps",
                accuracy.name(),
                settings.max_iterations
            ))),
        }
    }

    /// Solves one block with its boundary voltages fixed from `x`.
    ///
    /// Returns whether the solve reused a representative factorisation.
    fn solve_block(
        &self,
        block: &Block,
        layout: &BlockLayout,
        x: &mut [f64],
        scale: f64,
        group: usize,
        cache: &mut [Option<CachedFactor>],
    ) -> Result<bool, SimError> {
        let system = self.full_system(x, scale)?;
        let fixed: Vec<bool> = layout
            .locals
            .iter()
            .map(|unknown| match unknown {
                Unknown::Node(node) => {
                    *node == 0 || block.boundary_nodes.binary_search(node).is_ok()
                }
                Unknown::Branch(_) => false,
            })
            .collect();
        let internal: Vec<usize> = (0..layout.locals.len())
            .filter(|index| !fixed[*index])
            .collect();
        if internal.is_empty() {
            return Ok(false);
        }
        let rows: Vec<usize> = internal
            .iter()
            .map(|index| self.global_row(layout.locals[*index]))
            .collect();
        let mut matrix: Matrix<f64> = Matrix::zeros(rows.len());
        let mut rhs = vec![0.0; rows.len()];
        for (row_position, &row) in rows.iter().enumerate() {
            rhs[row_position] = system.rhs[row];
            for (column_position, &column) in rows.iter().enumerate() {
                matrix.set(
                    row_position,
                    column_position,
                    system.matrix.get(row, column),
                );
            }
            for (index, unknown) in layout.locals.iter().enumerate() {
                if !fixed[index] || *unknown == Unknown::Node(0) {
                    continue;
                }
                let value = self.unknown_value(x, *unknown);
                rhs[row_position] -= system.matrix.get(row, self.global_row(*unknown)) * value;
            }
        }
        let (solution, reused) =
            self.solve_local(&matrix, &rhs, layout, &internal, &fixed, x, group, cache)?;
        for (position, &row) in rows.iter().enumerate() {
            x[row] = solution[position];
        }
        Ok(reused)
    }

    /// Solves the block matrix, reusing a group representative's LU factor
    /// when the permutation and boundary voltages match exactly.
    #[allow(clippy::too_many_arguments)]
    fn solve_local(
        &self,
        matrix: &Matrix<f64>,
        rhs: &[f64],
        layout: &BlockLayout,
        internal: &[usize],
        fixed: &[bool],
        x: &[f64],
        group: usize,
        cache: &mut [Option<CachedFactor>],
    ) -> Result<(Vec<f64>, bool), SimError> {
        if let Some(cached) = &cache[group]
            && let Some(permutation) = self.block_permutation(&cached.layout, layout)
            && let Some(targets) =
                self.exact_reuse(cached, &permutation, matrix, fixed, internal, x)
        {
            let mut cached_rhs = vec![0.0; targets.len()];
            for (position, &target) in targets.iter().enumerate() {
                cached_rhs[position] = rhs[target];
            }
            let solved = cached.factor.solve(&cached_rhs);
            let mut solution = vec![0.0; rhs.len()];
            for (position, &target) in targets.iter().enumerate() {
                solution[target] = solved[position];
            }
            return Ok((solution, true));
        }
        let factor = LuFactor::factor(matrix)?;
        let solution = factor.solve(rhs);
        cache[group] = Some(CachedFactor {
            factor,
            matrix: matrix.clone(),
            layout: layout.clone(),
            internal: internal.to_vec(),
            fixed: fixed.to_vec(),
        });
        Ok((solution, false))
    }

    /// Exact permutation between two blocks' local unknowns, or `None`.
    ///
    /// Elements are paired by their label-free descriptor in block order, and
    /// the pairing proposes a terminal-by-terminal mapping; the mapping must
    /// be consistent and cover both blocks completely.
    fn block_permutation(&self, source: &BlockLayout, target: &BlockLayout) -> Option<Vec<usize>> {
        let mut used = vec![false; target.elements.len()];
        let mut mapping: Vec<Option<usize>> = vec![None; source.locals.len()];
        let mut reverse: Vec<Option<usize>> = vec![None; target.locals.len()];
        for &source_element in &source.elements {
            let base = element_base(&self.elements[source_element]);
            let position = target
                .elements
                .iter()
                .enumerate()
                .position(|(index, &element)| {
                    !used[index] && element_base(&self.elements[element]) == base
                })?;
            used[position] = true;
            let target_element = target.elements[position];
            let source_terminals =
                element_terminals(source_element, &self.elements[source_element]);
            let target_terminals =
                element_terminals(target_element, &self.elements[target_element]);
            for (source_terminal, target_terminal) in
                source_terminals.iter().zip(target_terminals.iter())
            {
                let source_index = source
                    .locals
                    .iter()
                    .position(|local| local == source_terminal)?;
                let target_index = target
                    .locals
                    .iter()
                    .position(|local| local == target_terminal)?;
                match mapping[source_index] {
                    Some(existing) if existing != target_index => return None,
                    Some(_) => {}
                    None => {
                        if reverse[target_index].is_some() {
                            return None;
                        }
                        mapping[source_index] = Some(target_index);
                        reverse[target_index] = Some(source_index);
                    }
                }
            }
        }
        if mapping.iter().any(Option::is_none) {
            return None;
        }
        Some(mapping.into_iter().map(Option::unwrap).collect())
    }

    /// Checks a cached factorisation against a block exactly: same fixed role,
    /// same boundary voltages, and the same matrix under the permutation.
    ///
    /// Returns the current internal positions corresponding to the cached
    /// internal order when the reuse is exact.
    fn exact_reuse(
        &self,
        cached: &CachedFactor,
        permutation: &[usize],
        matrix: &Matrix<f64>,
        fixed: &[bool],
        internal: &[usize],
        x: &[f64],
    ) -> Option<Vec<usize>> {
        for (index, unknown) in cached.layout.locals.iter().enumerate() {
            let target = permutation[index];
            if cached.fixed[index] != fixed[target] {
                return None;
            }
            if cached.fixed[index]
                && self.unknown_value(x, *unknown)
                    != self.unknown_value(x, cached.layout.locals[target])
            {
                return None;
            }
        }
        let mut positions = vec![usize::MAX; fixed.len()];
        for (position, &index) in internal.iter().enumerate() {
            positions[index] = position;
        }
        let mut targets = Vec::with_capacity(cached.internal.len());
        for &cached_index in &cached.internal {
            let position = positions[permutation[cached_index]];
            if position == usize::MAX {
                return None;
            }
            targets.push(position);
        }
        for row in 0..cached.internal.len() {
            for column in 0..cached.internal.len() {
                if cached.matrix.get(row, column) != matrix.get(targets[row], targets[column]) {
                    return None;
                }
            }
        }
        Some(targets)
    }
}

/// Local structural view of one block.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BlockLayout {
    locals: Vec<Unknown>,
    elements: Vec<usize>,
    fingerprint: String,
}

/// One factored block matrix kept for reuse inside a sweep.
struct CachedFactor {
    factor: LuFactor,
    matrix: Matrix<f64>,
    layout: BlockLayout,
    internal: Vec<usize>,
    fixed: Vec<bool>,
}

/// Outcome of one partitioned Newton attempt (one source scale).
struct PartitionedAttempt {
    x: Vec<f64>,
    iterations: usize,
    converged: bool,
    max_residual: f64,
    error: Option<SimError>,
}

/// Group index of every block, from a [`RepeatedInstances`] grouping.
fn group_indices(repeated: &RepeatedInstances) -> Vec<usize> {
    let blocks = repeated
        .groups
        .iter()
        .flat_map(|group| group.blocks.iter().copied())
        .max()
        .map_or(0, |block| block + 1);
    let mut group_of_block = vec![0usize; blocks];
    for (group, entry) in repeated.groups.iter().enumerate() {
        for &block in &entry.blocks {
            group_of_block[block] = group;
        }
    }
    group_of_block
}

fn short_fingerprint(fingerprint: &str) -> String {
    const LIMIT: usize = 48;
    if fingerprint.chars().count() <= LIMIT {
        fingerprint.to_string()
    } else {
        format!("{}...", fingerprint.chars().take(LIMIT).collect::<String>())
    }
}

/// LU factorisation with partial pivoting that can be reused for many
/// right-hand sides. It mirrors [`crate::linalg::solve_real`] exactly.
struct LuFactor {
    lu: Matrix<f64>,
    swaps: Vec<(usize, usize)>,
    size: usize,
}

impl LuFactor {
    fn factor(matrix: &Matrix<f64>) -> Result<LuFactor, SimError> {
        let size = matrix.size();
        let mut lu = matrix.clone();
        let mut swaps = Vec::new();
        for column in 0..size {
            let mut pivot = column;
            let mut best = lu.get(column, column).abs();
            for row in column + 1..size {
                let candidate = lu.get(row, column).abs();
                if candidate > best {
                    best = candidate;
                    pivot = row;
                }
            }
            if best == 0.0 || !best.is_finite() {
                return Err(invalid("singular MNA matrix"));
            }
            if pivot != column {
                for k in 0..size {
                    let left = lu.get(column, k);
                    let right = lu.get(pivot, k);
                    lu.set(column, k, right);
                    lu.set(pivot, k, left);
                }
                swaps.push((column, pivot));
            }
            let diagonal = lu.get(column, column);
            for row in column + 1..size {
                let factor = lu.get(row, column) / diagonal;
                if factor != 0.0 {
                    lu.set(row, column, factor);
                    for k in column + 1..size {
                        let value = lu.get(row, k) - factor * lu.get(column, k);
                        lu.set(row, k, value);
                    }
                }
            }
        }
        Ok(LuFactor { lu, swaps, size })
    }

    fn solve(&self, rhs: &[f64]) -> Vec<f64> {
        let mut x = rhs.to_vec();
        for &(column, pivot) in &self.swaps {
            x.swap(column, pivot);
        }
        for column in 0..self.size {
            for row in column + 1..self.size {
                let factor = self.lu.get(row, column);
                x[row] -= factor * x[column];
            }
        }
        for row in (0..self.size).rev() {
            let mut sum = x[row];
            for (column, value) in x.iter().enumerate().skip(row + 1) {
                sum -= self.lu.get(row, column) * value;
            }
            x[row] = sum / self.lu.get(row, row);
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linalg::solve_real;

    #[test]
    fn reusable_lu_matches_the_one_shot_solver() {
        let mut matrix = Matrix::zeros(4);
        for (row, column, value) in [
            (0, 0, 4.0),
            (0, 1, -1.0),
            (0, 2, 0.0),
            (0, 3, 0.5),
            (1, 0, -1.0),
            (1, 1, 4.0),
            (1, 2, -1.0),
            (1, 3, 0.0),
            (2, 0, 0.0),
            (2, 1, -1.0),
            (2, 2, 4.0),
            (2, 3, -1.0),
            (3, 0, 0.5),
            (3, 1, 0.0),
            (3, 2, -1.0),
            (3, 3, 3.0),
        ] {
            matrix.set(row, column, value);
        }
        let factor = LuFactor::factor(&matrix).unwrap();
        for rhs in [
            vec![1.0, 2.0, 3.0, 4.0],
            vec![-1.0, 0.5, 0.0, 2.0],
            vec![0.0, 0.0, 0.0, 1.0],
        ] {
            let expected = solve_real(&matrix, &rhs).unwrap();
            let actual = factor.solve(&rhs);
            for (actual, expected) in actual.iter().zip(expected.iter()) {
                assert!((actual - expected).abs() < 1e-12, "{actual} vs {expected}");
            }
        }
    }

    #[test]
    fn singular_matrices_are_rejected_by_the_factor() {
        let mut matrix = Matrix::zeros(2);
        matrix.set(0, 0, 1.0);
        matrix.set(0, 1, 2.0);
        matrix.set(1, 0, 2.0);
        matrix.set(1, 1, 4.0);
        assert!(LuFactor::factor(&matrix).is_err());
    }
}
