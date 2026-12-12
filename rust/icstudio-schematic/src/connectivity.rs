//! Connectivity helpers: net discovery and union-find over explicit merges.
//!
//! The schematic IR stores terminals positionally, so a
//! [`icstudio_connectivity::Terminal`] produced here uses the zero-based
//! terminal position rendered as a decimal string for its `pin`.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_connectivity::{Net, Terminal};

use crate::SchematicError;
use crate::ir::Schematic;

/// An explicit request to treat two schematic nets as one electrical node.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetMerge {
    pub a: String,
    pub b: String,
}

impl NetMerge {
    pub fn new(a: impl Into<String>, b: impl Into<String>) -> Self {
        NetMerge {
            a: a.into(),
            b: b.into(),
        }
    }
}

/// Union-find over net names.
///
/// The representative of a group is always its lexicographically smallest
/// member, which makes the result independent of merge order.
#[derive(Debug, Default)]
struct UnionFind {
    parent: BTreeMap<String, String>,
}

impl UnionFind {
    fn insert(&mut self, net: &str) {
        self.parent
            .entry(net.to_string())
            .or_insert_with(|| net.to_string());
    }

    fn find(&mut self, net: &str) -> String {
        let mut root = net.to_string();
        loop {
            let parent = self
                .parent
                .get(&root)
                .cloned()
                .unwrap_or_else(|| root.clone());
            if parent == root {
                break;
            }
            root = parent;
        }
        // Path compression keeps later lookups short.
        let mut current = net.to_string();
        while current != root {
            let next = self
                .parent
                .get(&current)
                .cloned()
                .unwrap_or_else(|| root.clone());
            self.parent.insert(current.clone(), root.clone());
            current = next;
        }
        root
    }

    fn union(&mut self, a: &str, b: &str) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a == root_b {
            return;
        }
        if root_a < root_b {
            self.parent.insert(root_b, root_a);
        } else {
            self.parent.insert(root_a, root_b);
        }
    }
}

/// The connectivity grouping key of one pin: its resolved scalar net
/// for scalar and empty (wire-connected) terminals, or the stored
/// whole-bus string for a bus terminal (the historical grouping for
/// bus pins, which carry several scalar bits).
fn pin_net_key(
    resolved: &BTreeMap<(String, usize), Vec<String>>,
    instance: &str,
    pin: usize,
    terminal: &str,
) -> String {
    let bits = &resolved[&(instance.to_string(), pin)];
    if terminal.is_empty() || bits.len() == 1 {
        bits[0].clone()
    } else {
        terminal.to_string()
    }
}

impl Schematic {
    /// Every net referenced by the schematic: all ports plus the
    /// resolved scalar name of every scalar or empty instance
    /// terminal, and the stored string of every bus terminal. Empty
    /// terminals contribute their wire/label-resolved name, never
    /// `""`. When the graphical connectivity cannot be resolved
    /// (validation would fail), the named terminals are reported as
    /// stored instead.
    pub fn nets(&self) -> BTreeSet<String> {
        let mut nets: BTreeSet<String> = self.ports().iter().cloned().collect();
        match self.resolved_pin_bits() {
            Ok(resolved) => {
                for instance in self.instances().values() {
                    for (pin, terminal) in instance.terminals().iter().enumerate() {
                        let bits = &resolved[&(instance.name().to_string(), pin)];
                        if terminal.is_empty() {
                            nets.extend(bits.iter().cloned());
                        } else if bits.len() == 1 {
                            nets.insert(bits[0].clone());
                        } else {
                            nets.insert(terminal.clone());
                        }
                    }
                }
            }
            Err(_) => {
                for instance in self.instances().values() {
                    nets.extend(
                        instance
                            .terminals()
                            .iter()
                            .filter(|terminal| !terminal.is_empty())
                            .cloned(),
                    );
                }
            }
        }
        nets
    }

    /// Groups terminals into electrical nets after applying `merges`.
    ///
    /// Wire-connected and labelled pins group under their resolved
    /// net name (see [`Schematic::resolved_pin_bits`]); scalar
    /// named-only designs group exactly as before. Every returned
    /// [`Net`] is named after the representative (smallest) net
    /// name in its merged group and lists its terminals in instance-name order,
    /// then terminal order. Ports appear as nets even when nothing connects to
    /// them. A merge endpoint that is not a net of this schematic is an error.
    pub fn connectivity(&self, merges: &[NetMerge]) -> Result<Vec<Net>, SchematicError> {
        let mut union_find = self.resolved_nets(merges)?;
        let resolved = self.resolved_pin_bits()?;
        let nets = self.nets();
        let mut grouped: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
        for net in &nets {
            grouped.entry(union_find.find(net)).or_default();
        }
        for instance in self.instances().values() {
            for (index, net) in instance.terminals().iter().enumerate() {
                let key = pin_net_key(&resolved, instance.name(), index, net);
                if !nets.contains(&key) {
                    union_find.insert(&key);
                }
                let root = union_find.find(&key);
                grouped.entry(root).or_default().push(Terminal {
                    instance: instance.name().to_string(),
                    pin: index.to_string(),
                });
            }
        }
        grouped
            .into_iter()
            .map(|(name, terminals)| Net::new(name, terminals).map_err(SchematicError))
            .collect()
    }

    /// Whether two terminals are electrically connected after applying `merges`.
    ///
    /// Terminals on the same net are connected even without a merge.
    pub fn are_connected(
        &self,
        merges: &[NetMerge],
        a: &Terminal,
        b: &Terminal,
    ) -> Result<bool, SchematicError> {
        let net_a = self.terminal_net(a)?;
        let net_b = self.terminal_net(b)?;
        let mut union_find = self.resolved_nets(merges)?;
        Ok(union_find.find(&net_a) == union_find.find(&net_b))
    }

    fn terminal_net(&self, terminal: &Terminal) -> Result<String, SchematicError> {
        let instance = self.instances().get(&terminal.instance).ok_or_else(|| {
            SchematicError(format!(
                "terminal references unknown instance '{}'",
                terminal.instance
            ))
        })?;
        let index: usize = terminal.pin.parse().map_err(|_| {
            SchematicError(format!(
                "terminal pin '{}' of instance '{}' is not a decimal terminal index",
                terminal.pin, terminal.instance
            ))
        })?;
        let stored = instance.terminals().get(index).ok_or_else(|| {
            SchematicError(format!(
                "instance '{}' has no terminal at index {index}",
                terminal.instance
            ))
        })?;
        // Scalar and empty (wire-connected) terminals compare by
        // their resolved net; bus terminals by their stored string.
        let resolved = self.resolved_pin_bits()?;
        Ok(pin_net_key(&resolved, &terminal.instance, index, stored))
    }

    fn resolved_nets(&self, merges: &[NetMerge]) -> Result<UnionFind, SchematicError> {
        self.validate()?;
        let nets = self.nets();
        let mut union_find = UnionFind::default();
        for net in &nets {
            union_find.insert(net);
        }
        for merge in merges {
            for endpoint in [&merge.a, &merge.b] {
                if !nets.contains(endpoint) {
                    return Err(SchematicError(format!(
                        "net merge references unknown net '{endpoint}'"
                    )));
                }
            }
            union_find.union(&merge.a, &merge.b);
        }
        Ok(union_find)
    }
}
