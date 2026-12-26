//! Exact matching by colour refinement.
//!
//! The extracted and netlist graphs are coloured together: a device starts
//! from its class and parameters, a labelled net from its name, and every
//! round recolours each node by its neighbours until nothing splits further.
//! Source/drain and resistor/capacitor ends carry the same role, so a swapped
//! pair is the same graph. Nodes that stay interchangeable are split one at a
//! time, backtracking within a budget.
//!
//! A pairing is returned only after every connection, label, port and
//! parameter has been checked against it. `None` therefore proves nothing:
//! the caller falls back to the scored search, which also diagnoses.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::DeviceKind;

use crate::extract::{ExtractedDevice, Extraction};
use crate::netlist::{ExpectedDevice, ExpectedGraph};

/// Bound on individuation attempts.
const BUDGET: usize = 4_096;

/// A verified pairing: netlist device per extracted device, and netlist net
/// per extracted net that the circuit reaches.
pub(crate) struct Isomorphism {
    pub(crate) devices: Vec<usize>,
    pub(crate) nets: BTreeMap<usize, usize>,
}

/// How a terminal sits on its device; equal roles are interchangeable.
fn role(kind: DeviceKind, terminal: usize) -> u8 {
    match kind {
        DeviceKind::Mosfet => u8::from(terminal == 1),
        DeviceKind::Resistor | DeviceKind::Capacitor => 0,
        _ => u8::from(terminal != 0),
    }
}

/// One graph: the initial colour of every net and device, and each device's
/// `(role, net)` edges.
struct Graph {
    nets: Vec<String>,
    devices: Vec<String>,
    /// Each device's exact kind and size, for proofs colours are too loose for.
    exact: Vec<String>,
    edges: Vec<Vec<(u8, usize)>>,
}

/// Colours of one graph.
#[derive(Clone)]
struct Colours {
    nets: Vec<usize>,
    devices: Vec<usize>,
}

/// Recolours both graphs until no class splits, with shared colour numbers.
fn refine(graphs: [&Graph; 2], colours: &mut [Colours; 2]) {
    let mut classes = 0;
    loop {
        let mut ids: BTreeMap<String, usize> = BTreeMap::new();
        let mut signatures: [(Vec<String>, Vec<String>); 2] = Default::default();
        for side in 0..2 {
            let graph = graphs[side];
            let colour = &colours[side];
            let mut incident = vec![Vec::new(); graph.nets.len()];
            for (device, edges) in graph.edges.iter().enumerate() {
                let mut ends: Vec<(u8, usize)> = edges
                    .iter()
                    .map(|&(role, net)| (role, colour.nets[net]))
                    .collect();
                ends.sort_unstable();
                signatures[side]
                    .1
                    .push(format!("d{}{ends:?}", colour.devices[device]));
                for &(role, net) in edges {
                    incident[net].push((colour.devices[device], role));
                }
            }
            for (net, mut around) in incident.into_iter().enumerate() {
                around.sort_unstable();
                signatures[side]
                    .0
                    .push(format!("n{}{around:?}", colour.nets[net]));
            }
        }
        for (nets, devices) in &signatures {
            for signature in nets.iter().chain(devices) {
                ids.insert(signature.clone(), 0);
            }
        }
        for (index, id) in ids.values_mut().enumerate() {
            *id = index;
        }
        for side in 0..2 {
            colours[side].nets = signatures[side].0.iter().map(|s| ids[s]).collect();
            colours[side].devices = signatures[side].1.iter().map(|s| ids[s]).collect();
        }
        if ids.len() <= classes {
            return;
        }
        classes = ids.len();
    }
}

/// The members of each colour on both sides.
fn partition(a: &[usize], b: &[usize]) -> BTreeMap<usize, [Vec<usize>; 2]> {
    let mut classes: BTreeMap<usize, [Vec<usize>; 2]> = BTreeMap::new();
    for (side, colours) in [a, b].into_iter().enumerate() {
        for (member, &colour) in colours.iter().enumerate() {
            classes.entry(colour).or_default()[side].push(member);
        }
    }
    classes
}

/// Refines, then splits one remaining tie at a time until every class holds
/// one node per side and `accept` takes the pairing.
fn solve(
    graphs: [&Graph; 2],
    mut colours: [Colours; 2],
    budget: &mut usize,
    accept: &dyn Fn(&[usize], &[usize]) -> bool,
) -> Option<(Vec<usize>, Vec<usize>)> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    refine(graphs, &mut colours);
    let nets = partition(&colours[0].nets, &colours[1].nets);
    let devices = partition(&colours[0].devices, &colours[1].devices);
    let unbalanced = |class: &[Vec<usize>; 2]| class[0].len() != class[1].len();
    if nets.values().any(unbalanced) || devices.values().any(unbalanced) {
        return None;
    }
    let tie = |classes: &BTreeMap<usize, [Vec<usize>; 2]>| {
        classes.values().find(|class| class[0].len() > 1).cloned()
    };
    let fresh = usize::MAX;
    if let Some([a, b]) = tie(&devices) {
        for candidate in b {
            let mut next = colours.clone();
            next[0].devices[a[0]] = fresh;
            next[1].devices[candidate] = fresh;
            if let Some(found) = solve(graphs, next, budget, accept) {
                return Some(found);
            }
        }
        return None;
    }
    if let Some([a, b]) = tie(&nets) {
        for candidate in b {
            let mut next = colours.clone();
            next[0].nets[a[0]] = fresh;
            next[1].nets[candidate] = fresh;
            if let Some(found) = solve(graphs, next, budget, accept) {
                return Some(found);
            }
        }
        return None;
    }
    let mut device_map = vec![0; graphs[0].devices.len()];
    for [a, b] in devices.values() {
        device_map[a[0]] = b[0];
    }
    let mut net_map = vec![0; graphs[0].nets.len()];
    for [a, b] in nets.values() {
        net_map[a[0]] = b[0];
    }
    accept(&device_map, &net_map).then_some((device_map, net_map))
}

/// Groups parameter values that lie within `close` of their neighbour, so
/// both sides give a near-equal value the same class.
fn classes(values: impl Iterator<Item = f64>, close: fn(f64, f64) -> bool) -> Vec<f64> {
    let mut sorted: Vec<f64> = values.collect();
    sorted.sort_by(f64::total_cmp);
    let mut starts = Vec::new();
    let mut previous: Option<f64> = None;
    for value in sorted {
        if previous.is_none_or(|previous| !close(previous, value)) {
            starts.push(value);
        }
        previous = Some(value);
    }
    starts
}

fn class_of(starts: &[f64], value: Option<f64>) -> usize {
    value.map_or(0, |value| {
        starts.partition_point(|start| start.total_cmp(&value).is_le())
    })
}

/// What both sides must agree on before device connections are compared.
pub(crate) struct Parameters<'a> {
    pub(crate) width: &'a dyn Fn(&ExtractedDevice) -> Option<f64>,
    pub(crate) length: &'a dyn Fn(&ExtractedDevice) -> Option<f64>,
    pub(crate) close: fn(f64, f64) -> bool,
    pub(crate) agrees: &'a dyn Fn(&ExtractedDevice, &ExpectedDevice) -> bool,
}

/// One way out of an internal node: the device class and its other terminals.
type Path<'a> = (&'a str, Vec<(u8, usize)>);

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Joins the internal nodes of split series stacks. A multi-finger gate in
/// series can leave each finger's stack with its own internal node, where a
/// netlist names one. Such nodes are interchangeable when they join only
/// transistor channels and have the same transistors, in the same ratio,
/// leading to the same places, down to the named ends; joining them leaves the circuit's function
/// unchanged.
///
/// `fixed` nets (labelled or ports) are never joined. Returns the net that
/// stands for each net.
fn split_gates(graph: &Graph, mosfet: &[bool], fixed: &[bool]) -> Vec<usize> {
    let count = fixed.len();
    let mut channels = vec![Vec::new(); count];
    let mut other_use = vec![false; count];
    for (device, edges) in graph.edges.iter().enumerate() {
        for &(role, net) in edges {
            if mosfet[device] && role == 0 {
                channels[net].push(device);
            } else {
                other_use[net] = true;
            }
        }
    }
    let internal: Vec<usize> = (0..count)
        .filter(|&net| !fixed[net] && !other_use[net] && channels[net].len() >= 2)
        .collect();

    // Colour the internal nodes by what lies beyond them.
    let mut colour: Vec<usize> = (0..count).collect();
    for &net in &internal {
        colour[net] = count;
    }
    for _ in 0..internal.len() {
        let mut ids: BTreeMap<String, usize> = BTreeMap::new();
        let mut next = colour.clone();
        for &net in &internal {
            let mut around: Vec<Path<'_>> = channels[net]
                .iter()
                .map(|&device| {
                    let mut ends: Vec<(u8, usize)> = graph.edges[device]
                        .iter()
                        .filter(|&&(_, end)| end != net)
                        .map(|&(role, end)| (role, colour[end]))
                        .collect();
                    ends.sort_unstable();
                    (graph.exact[device].as_str(), ends)
                })
                .collect();
            around.sort();
            // Only the ratio of the parallel paths sets the node's voltage.
            let mut paths: Vec<(Path<'_>, usize)> = Vec::new();
            for path in around {
                match paths.last_mut() {
                    Some((last, count)) if *last == path => *count += 1,
                    _ => paths.push((path, 1)),
                }
            }
            let shared = paths
                .iter()
                .fold(0, |shared, &(_, count)| gcd(shared, count));
            for (_, count) in &mut paths {
                *count /= shared;
            }
            let fresh = count + 1 + ids.len();
            next[net] = *ids.entry(format!("{paths:?}")).or_insert(fresh);
        }
        if next == colour {
            break;
        }
        colour = next;
    }

    let mut alias: Vec<usize> = (0..count).collect();
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &net in &internal {
        groups.entry(colour[net]).or_default().push(net);
    }
    for group in groups.values() {
        // Never join the two ends of one channel: that would short it.
        let adjacent = group.iter().any(|&net| {
            channels[net].iter().any(|&device| {
                graph.edges[device]
                    .iter()
                    .any(|&(_, end)| end != net && group.contains(&end))
            })
        });
        if !adjacent {
            for &net in group {
                alias[net] = group[0];
            }
        }
    }
    alias
}

/// Finds a verified pairing of the two graphs, if this method can.
pub(crate) fn isomorphism(
    extraction: &Extraction,
    expected: &ExpectedGraph,
    parameters: &Parameters<'_>,
    merge_split_gates: bool,
) -> Option<Isomorphism> {
    let e_devices = &extraction.devices;
    let x_devices = &expected.devices;
    if e_devices.len() != x_devices.len() {
        return None;
    }
    let x_index: BTreeMap<&str, usize> = expected
        .nets
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    // Bulk (netlist terminal 3 of a transistor) is not extracted.
    let x_terminals = |device: &ExpectedDevice| -> Vec<usize> {
        let count = if device.kind == DeviceKind::Mosfet {
            3
        } else {
            device.terminals.len()
        };
        device
            .terminals
            .iter()
            .take(count)
            .filter_map(|net| x_index.get(net.as_str()).copied())
            .collect()
    };

    // A label must name one netlist net, and no two nets the same one.
    let mut named: BTreeMap<usize, usize> = BTreeMap::new();
    let mut labels = BTreeSet::new();
    for (e, net) in extraction.nets.iter().enumerate() {
        if net.labelled {
            let &x = x_index.get(net.name.as_str())?;
            if !labels.insert(x) {
                return None;
            }
            named.insert(e, x);
        }
    }

    let typed = e_devices
        .iter()
        .all(|d| d.kind != DeviceKind::Mosfet || d.model.is_some());
    let widths = classes(
        e_devices
            .iter()
            .filter_map(parameters.width)
            .chain(x_devices.iter().filter_map(|d| d.width)),
        parameters.close,
    );
    let lengths = classes(
        e_devices
            .iter()
            .filter_map(parameters.length)
            .chain(x_devices.iter().filter_map(|d| d.length)),
        parameters.close,
    );
    let colour = |kind: DeviceKind, polarity: Option<&str>, width, length| {
        let polarity = polarity.filter(|_| typed && kind == DeviceKind::Mosfet);
        format!(
            "{kind:?}|{polarity:?}|{}|{}",
            class_of(&widths, width),
            class_of(&lengths, length)
        )
    };
    // Both graphs over all their nets first, then over the nets in use.
    let extracted = Graph {
        nets: Vec::new(),
        devices: e_devices
            .iter()
            .map(|d| {
                colour(
                    d.kind,
                    d.model.as_deref(),
                    (parameters.width)(d),
                    (parameters.length)(d),
                )
            })
            .collect(),
        exact: e_devices
            .iter()
            .map(|d| {
                let size = ((parameters.width)(d), (parameters.length)(d));
                format!("{:?}|{:?}|{size:?}", d.kind, d.model)
            })
            .collect(),
        edges: e_devices
            .iter()
            .map(|d| {
                d.terminals
                    .iter()
                    .enumerate()
                    .map(|(t, terminal)| (role(d.kind, t), terminal.1))
                    .collect()
            })
            .collect(),
    };
    let netlist = Graph {
        nets: Vec::new(),
        devices: x_devices
            .iter()
            .map(|d| {
                colour(
                    d.kind,
                    d.polarity.map(crate::Polarity::as_str),
                    d.width,
                    d.length,
                )
            })
            .collect(),
        exact: x_devices
            .iter()
            .map(|d| {
                let size = (d.width, d.length);
                format!("{:?}|{:?}|{size:?}", d.kind, d.polarity)
            })
            .collect(),
        edges: x_devices
            .iter()
            .map(|d| {
                x_terminals(d)
                    .into_iter()
                    .enumerate()
                    .map(|(t, net)| (role(d.kind, t), net))
                    .collect()
            })
            .collect(),
    };

    let mut extracted = extracted;
    let mut netlist = netlist;
    let pinned: BTreeSet<usize> = named.values().copied().collect();
    if merge_split_gates {
        let ports: BTreeSet<usize> = expected
            .ports
            .iter()
            .filter_map(|port| x_index.get(port.as_str()).copied())
            .collect();
        for (graph, mosfet, fixed) in [
            (
                &mut extracted,
                e_devices
                    .iter()
                    .map(|d| d.kind == DeviceKind::Mosfet)
                    .collect::<Vec<_>>(),
                (0..extraction.nets.len())
                    .map(|net| named.contains_key(&net))
                    .collect::<Vec<_>>(),
            ),
            (
                &mut netlist,
                x_devices
                    .iter()
                    .map(|d| d.kind == DeviceKind::Mosfet)
                    .collect(),
                (0..expected.nets.len())
                    .map(|net| ports.contains(&net) || pinned.contains(&net))
                    .collect(),
            ),
        ] {
            let alias = split_gates(graph, &mosfet, &fixed);
            for edges in &mut graph.edges {
                for edge in edges {
                    edge.1 = alias[edge.1];
                }
            }
        }
    }

    // Only nets the devices reach, or that a label pins, take part.
    let used = |graph: &Graph, pins: &mut dyn Iterator<Item = usize>| -> Vec<usize> {
        let nets: BTreeSet<usize> = graph
            .edges
            .iter()
            .flatten()
            .map(|&(_, net)| net)
            .chain(pins)
            .collect();
        nets.into_iter().collect()
    };
    let e_nets = used(&extracted, &mut named.keys().copied());
    let x_nets = used(&netlist, &mut named.values().copied());
    if e_nets.len() != x_nets.len() {
        return None;
    }
    let e_local: BTreeMap<usize, usize> = e_nets.iter().enumerate().map(|(l, &n)| (n, l)).collect();
    let x_local: BTreeMap<usize, usize> = x_nets.iter().enumerate().map(|(l, &n)| (n, l)).collect();
    let net_colour = |x: Option<usize>| match x {
        Some(x) => format!("={x}"),
        None => String::new(),
    };
    extracted.nets = e_nets
        .iter()
        .map(|e| net_colour(named.get(e).copied()))
        .collect();
    netlist.nets = x_nets
        .iter()
        .map(|x| net_colour(pinned.contains(x).then_some(*x)))
        .collect();
    for edges in &mut extracted.edges {
        for edge in edges {
            edge.1 = e_local[&edge.1];
        }
    }
    for edges in &mut netlist.edges {
        for edge in edges {
            edge.1 = x_local[&edge.1];
        }
    }

    // Initial colour numbers, shared by both sides.
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    for graph in [&extracted, &netlist] {
        for text in graph.nets.iter().chain(&graph.devices) {
            ids.insert(text, 0);
        }
    }
    for (index, id) in ids.values_mut().enumerate() {
        *id = index;
    }
    let initial = |graph: &Graph| Colours {
        nets: graph.nets.iter().map(|s| ids[s.as_str()]).collect(),
        devices: graph.devices.iter().map(|s| ids[s.as_str()]).collect(),
    };
    let colours = [initial(&extracted), initial(&netlist)];

    let accept = |devices: &[usize], nets: &[usize]| {
        named.iter().all(|(e, x)| x_nets[nets[e_local[e]]] == *x)
            && devices.iter().enumerate().all(|(e, &x)| {
                let mut mapped: Vec<(u8, usize)> = extracted.edges[e]
                    .iter()
                    .map(|&(role, net)| (role, nets[net]))
                    .collect();
                let mut wanted = netlist.edges[x].clone();
                mapped.sort_unstable();
                wanted.sort_unstable();
                e_devices[e].kind == x_devices[x].kind
                    && mapped == wanted
                    && (parameters.agrees)(&e_devices[e], &x_devices[x])
            })
    };
    let mut budget = BUDGET;
    let (devices, nets) = solve([&extracted, &netlist], colours, &mut budget, &accept)?;
    Some(Isomorphism {
        devices,
        nets: nets
            .into_iter()
            .enumerate()
            .map(|(local, x)| (e_nets[local], x_nets[x]))
            .collect(),
    })
}
