//! Flattening, net extraction, and device recognition.
//!
//! The hierarchy is walked from the top cell carrying the chain of instance
//! transforms, exactly like the DRC engine. Paths and polygons are reduced to
//! their bounding rectangles: this is a bounded reference implementation over
//! axis-aligned geometry, documented rather than silently approximate.
//!
//! Connectivity is a union-find over flattened shapes. Shapes on the same
//! layer/datatype merge when they touch or overlap. A contact merges every
//! shape it touches, so it bridges the layers it is drawn across. Diffusion is
//! cut by gate shapes before the union: the channel under a gate is not a
//! conductor, so the two sides of a MOSFET stay separate nets. Resistor bodies
//! and capacitor markers are devices, not conductors, so they never merge the
//! nets they touch.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::DeviceKind;
use icstudio_project::{Geometry, Layout, Rect, Transform};

use crate::LvsError;
use crate::deck::{Role, RuleDeck};
use crate::report::{Mismatch, MismatchKind};

/// Length of one micrometre in metres, the unit of deck densities.
const MICRON_METERS: f64 = 1e-6;
/// One femtofarad in farads.
const FEMTOFARAD: f64 = 1e-15;

/// Terminal role of an extracted device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalRole {
    Drain,
    Gate,
    Source,
    Bulk,
    /// First terminal of a two-terminal device (SPICE `n+`, higher end).
    Plus,
    /// Second terminal of a two-terminal device (SPICE `n-`, lower end).
    Minus,
}

impl TerminalRole {
    /// Canonical spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TerminalRole::Drain => "drain",
            TerminalRole::Gate => "gate",
            TerminalRole::Source => "source",
            TerminalRole::Bulk => "bulk",
            TerminalRole::Plus => "plus",
            TerminalRole::Minus => "minus",
        }
    }
}

/// One extracted net: a connected group of shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedNet {
    /// Dense net index in extraction order.
    pub id: usize,
    /// Label name when a label touches the net, else `N$<id>`.
    pub name: String,
    /// Whether the name came from a label instead of being generated.
    pub labelled: bool,
    /// Number of flattened shapes in the net.
    pub shapes: usize,
}

impl ExtractedNet {
    /// One compact JSON object.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"name\":\"{}\",\"labelled\":{},\"shapes\":{}}}",
            crate::report::escape(&self.name),
            self.labelled,
            self.shapes
        )
    }
}

/// One recognised device.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedDevice {
    /// Deterministic id: `M0`, `M1`, ... for MOSFETs, `R0`, ... for resistors,
    /// `C0`, ... for capacitors, each in geometric order.
    pub id: String,
    /// Device class.
    pub kind: DeviceKind,
    /// Terminals in role order.
    pub terminals: Vec<(TerminalRole, usize)>,
    /// Channel width in database units (MOSFETs only).
    pub width_dbu: Option<i64>,
    /// Channel length in database units (MOSFETs only).
    pub length_dbu: Option<i64>,
    /// Model name: the deck binding name for R/C, `None` for MOSFETs.
    pub model: Option<String>,
    /// Device value in SI units: ohms for resistors, farads for capacitors,
    /// `None` for MOSFETs.
    pub value: Option<f64>,
}

impl ExtractedDevice {
    /// The net of a terminal, when it is present.
    pub fn terminal(&self, role: TerminalRole) -> Option<usize> {
        self.terminals
            .iter()
            .find(|(candidate, _)| *candidate == role)
            .map(|(_, net)| *net)
    }

    /// One compact JSON object; net ids are rendered through `nets`.
    pub fn to_json(&self, nets: &[ExtractedNet]) -> String {
        let terminals = self
            .terminals
            .iter()
            .map(|(role, net)| {
                format!(
                    "\"{}\":\"{}\"",
                    role.as_str(),
                    crate::report::escape(&nets[*net].name)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"id\":\"{}\",\"kind\":\"{}\",\"model\":{},\"w\":{},\"l\":{},\"value\":{},\"terminals\":{{{terminals}}}}}",
            crate::report::escape(&self.id),
            self.kind.canonical_name(),
            optional_text(&self.model),
            optional_number(self.width_dbu.map(|value| value as f64)),
            optional_number(self.length_dbu.map(|value| value as f64)),
            optional_number(self.value),
        )
    }
}

fn optional_text(value: &Option<String>) -> String {
    match value {
        Some(text) => format!("\"{}\"", crate::report::escape(text)),
        None => "null".to_string(),
    }
}

fn optional_number(value: Option<f64>) -> String {
    match value {
        Some(number) => format!("{number}"),
        None => "null".to_string(),
    }
}

/// Everything the extractor produced from one layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Extraction {
    /// Nets in deterministic order.
    pub nets: Vec<ExtractedNet>,
    /// Devices in deterministic order.
    pub devices: Vec<ExtractedDevice>,
    /// Label conflicts that make the extraction ambiguous.
    pub conflicts: Vec<Mismatch>,
}

/// One flattened shape with its deck binding.
struct FlatShape {
    spec: usize,
    rect: Rect,
    cell: String,
    path: String,
}

/// Extracts nets and devices from `layout` under `deck`.
///
/// The layout is validated first (hierarchy DAG, geometry, names).
pub fn extract(layout: &Layout, deck: &RuleDeck) -> Result<Extraction, LvsError> {
    layout.validate()?;
    let shapes = flatten(layout, deck)?;
    Ok(build(shapes, deck, layout.dbu_in_meters))
}

fn flatten(layout: &Layout, deck: &RuleDeck) -> Result<Vec<FlatShape>, LvsError> {
    let mut shapes = Vec::new();
    let mut chain = Vec::new();
    let mut path = Vec::new();
    visit(
        layout,
        deck,
        &layout.top,
        &mut chain,
        &mut path,
        &mut shapes,
    )?;
    Ok(shapes)
}

fn visit(
    layout: &Layout,
    deck: &RuleDeck,
    cell_name: &str,
    chain: &mut Vec<(Transform, (i64, i64))>,
    path: &mut Vec<String>,
    out: &mut Vec<FlatShape>,
) -> Result<(), LvsError> {
    let cell = layout.cells.get(cell_name).ok_or_else(|| {
        LvsError(format!(
            "layout hierarchy references missing cell '{cell_name}'"
        ))
    })?;
    for shape in &cell.shapes {
        let Some(spec) = deck.spec_index(shape.layer, shape.datatype) else {
            continue;
        };
        let rect = map_rect(bounding_rect(&shape.geometry), chain)?;
        out.push(FlatShape {
            spec,
            rect,
            cell: cell.name.clone(),
            path: path.join("/"),
        });
    }
    for instance in &cell.instances {
        chain.push((instance.transform, instance.origin));
        path.push(instance.name.clone());
        visit(layout, deck, &instance.cell, chain, path, out)?;
        path.pop();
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
fn map_rect(rect: Rect, chain: &[(Transform, (i64, i64))]) -> Result<Rect, LvsError> {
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

fn to_i64(value: i128, axis: &str) -> Result<i64, LvsError> {
    i64::try_from(value).map_err(|_| {
        LvsError(format!(
            "flattened {axis} coordinate {value} does not fit signed 64-bit database units"
        ))
    })
}

/// Closed-rectangle intersection: edge contact counts as touching.
fn touches(a: Rect, b: Rect) -> bool {
    a.min_x <= b.max_x && b.min_x <= a.max_x && a.min_y <= b.max_y && b.min_y <= a.max_y
}

/// Positive-area intersection.
fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let rect = Rect {
        min_x: a.min_x.max(b.min_x),
        min_y: a.min_y.max(b.min_y),
        max_x: a.max_x.min(b.max_x),
        max_y: a.max_y.min(b.max_y),
    };
    if rect.min_x < rect.max_x && rect.min_y < rect.max_y {
        Some(rect)
    } else {
        None
    }
}

/// `rect` minus `cut`: the up-to-four remaining axis-aligned rectangles.
fn subtract(rect: Rect, cut: Rect) -> Vec<Rect> {
    let Some(inter) = overlap(rect, cut) else {
        return vec![rect];
    };
    let mut out = Vec::with_capacity(4);
    if rect.min_x < inter.min_x {
        out.push(Rect {
            min_x: rect.min_x,
            max_x: inter.min_x,
            ..rect
        });
    }
    if inter.max_x < rect.max_x {
        out.push(Rect {
            min_x: inter.max_x,
            max_x: rect.max_x,
            ..rect
        });
    }
    if rect.min_y < inter.min_y {
        out.push(Rect {
            min_y: rect.min_y,
            max_y: inter.min_y,
            ..inter
        });
    }
    if inter.max_y < rect.max_y {
        out.push(Rect {
            min_y: inter.max_y,
            max_y: rect.max_y,
            ..inter
        });
    }
    out
}

/// Disjoint-set forest with path compression and union by rank.
struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(count: usize) -> Self {
        UnionFind {
            parent: (0..count).collect(),
            rank: vec![0; count],
        }
    }

    fn find(&mut self, mut value: usize) -> usize {
        while self.parent[value] != value {
            self.parent[value] = self.parent[self.parent[value]];
            value = self.parent[value];
        }
        value
    }

    fn union(&mut self, a: usize, b: usize) {
        let (mut a, mut b) = (self.find(a), self.find(b));
        if a == b {
            return;
        }
        if self.rank[a] < self.rank[b] {
            std::mem::swap(&mut a, &mut b);
        }
        self.parent[b] = a;
        if self.rank[a] == self.rank[b] {
            self.rank[a] += 1;
        }
    }
}

/// One connectivity node: a whole shape, or one diffusion piece.
struct Node {
    spec: usize,
    rect: Rect,
}

/// One recognised MOSFET before ids are assigned.
struct DeviceSeed {
    channel: Rect,
    gate: usize,
    diff: usize,
    first: usize,
    second: usize,
    gate_net: usize,
    width: i64,
    length: i64,
}

/// One recognised two-terminal device before ids are assigned.
struct TwoTerminalSeed {
    body: Rect,
    first: usize,
    second: usize,
    value: f64,
    model: String,
    shape: usize,
    plates: (usize, usize),
}

fn build(shapes: Vec<FlatShape>, deck: &RuleDeck, dbu_in_meters: f64) -> Extraction {
    let role_of = |index: usize| deck.layers()[shapes[index].spec].role;
    let gates: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Gate)
        .collect();
    let diffs: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Diff)
        .collect();
    let labels: Vec<usize> = (0..shapes.len())
        .filter(|index| role_of(*index) == Role::Label)
        .collect();

    // One node per conducting shape; diffusion contributes one node per piece
    // left after every gate rectangle is cut out. Labels, resistor bodies, and
    // capacitor markers are not connectivity nodes: a resistor is a device
    // between its end nets, not a short, and a capacitor marker is dielectric.
    let mut nodes: Vec<Node> = Vec::new();
    let mut diff_pieces: Vec<Vec<usize>> = vec![Vec::new(); shapes.len()];
    let mut shape_node: Vec<Option<usize>> = vec![None; shapes.len()];
    for (index, shape) in shapes.iter().enumerate() {
        match role_of(index) {
            Role::Label | Role::Resistor | Role::Capacitor => {}
            Role::Diff => {
                let mut pieces = vec![shape.rect];
                for gate in &gates {
                    pieces = pieces
                        .into_iter()
                        .flat_map(|piece| subtract(piece, shapes[*gate].rect))
                        .collect();
                }
                for piece in pieces {
                    let node = nodes.len();
                    nodes.push(Node {
                        spec: shape.spec,
                        rect: piece,
                    });
                    diff_pieces[index].push(node);
                }
            }
            _ => {
                shape_node[index] = Some(nodes.len());
                nodes.push(Node {
                    spec: shape.spec,
                    rect: shape.rect,
                });
            }
        }
    }

    let mut union_find = UnionFind::new(nodes.len());
    // Same layer/datatype shapes that touch connect.
    for first in 0..nodes.len() {
        for second in first + 1..nodes.len() {
            if nodes[first].spec == nodes[second].spec
                && touches(nodes[first].rect, nodes[second].rect)
            {
                union_find.union(first, second);
            }
        }
    }
    // A contact connects everything it touches.
    for first in 0..nodes.len() {
        if deck.layers()[nodes[first].spec].role != Role::Contact {
            continue;
        }
        for second in 0..nodes.len() {
            if first != second && touches(nodes[first].rect, nodes[second].rect) {
                union_find.union(first, second);
            }
        }
    }

    // Nets in first-node order.
    let mut root_to_net: BTreeMap<usize, usize> = BTreeMap::new();
    let mut net_of_node: Vec<usize> = Vec::with_capacity(nodes.len());
    let mut net_shapes: Vec<usize> = Vec::new();
    for node in 0..nodes.len() {
        let root = union_find.find(node);
        let next = root_to_net.len();
        let net = *root_to_net.entry(root).or_insert(next);
        if net == net_shapes.len() {
            net_shapes.push(0);
        }
        net_shapes[net] += 1;
        net_of_node.push(net);
    }

    // Attach labels to the nets they touch.
    let mut conflicts = Vec::new();
    let mut net_labels: Vec<BTreeSet<String>> = vec![BTreeSet::new(); net_shapes.len()];
    for index in &labels {
        let shape = &shapes[*index];
        let label = &deck.layers()[shape.spec];
        let mut roots: BTreeSet<usize> = BTreeSet::new();
        for (node, entry) in nodes.iter().enumerate() {
            if touches(shape.rect, entry.rect) {
                roots.insert(union_find.find(node));
            }
        }
        let label_json = format!(
            "{{\"label\":\"{}\",\"cell\":\"{}\",\"path\":\"{}\",\"rect\":{}}}",
            crate::report::escape(&label.name),
            crate::report::escape(&shape.cell),
            crate::report::escape(&shape.path),
            rect_json(&shape.rect)
        );
        if roots.is_empty() {
            conflicts.push(Mismatch::new(
                MismatchKind::LabelConflict,
                format!(
                    "label '{}' touches no extracted shape at {} in cell '{}'",
                    label.name,
                    rect_text(&shape.rect),
                    shape.cell
                ),
                None,
                Some(label_json),
            ));
            continue;
        }
        if roots.len() > 1 {
            conflicts.push(Mismatch::new(
                MismatchKind::LabelConflict,
                format!(
                    "label '{}' spans {} disconnected nets at {} in cell '{}'",
                    label.name,
                    roots.len(),
                    rect_text(&shape.rect),
                    shape.cell
                ),
                None,
                Some(label_json),
            ));
        }
        let net = *root_to_net
            .get(roots.first().expect("non-empty roots"))
            .expect("net");
        net_labels[net].insert(label.name.clone());
    }

    let mut nets = Vec::with_capacity(net_shapes.len());
    for (id, labels) in net_labels.iter().enumerate() {
        let (name, labelled) = match labels.len() {
            0 => (format!("N${id}"), false),
            1 => (labels.iter().next().expect("one label").clone(), true),
            _ => {
                let names: Vec<&str> = labels.iter().map(String::as_str).collect();
                conflicts.push(Mismatch::new(
                    MismatchKind::LabelConflict,
                    format!("net N${id} carries conflicting labels {}", names.join(", ")),
                    Some(format!("{{\"net\":\"N${id}\"}}")),
                    Some(format!(
                        "{{\"labels\":[{}]}}",
                        names
                            .iter()
                            .map(|name| format!("\"{}\"", crate::report::escape(name)))
                            .collect::<Vec<_>>()
                            .join(",")
                    )),
                ));
                (names[0].to_string(), true)
            }
        };
        nets.push(ExtractedNet {
            id,
            name,
            labelled,
            shapes: net_shapes[id],
        });
    }

    let mut devices: Vec<ExtractedDevice> = Vec::new();

    // MOSFET recognition: a gate rectangle crossing a diffusion rectangle.
    let mut seeds: Vec<DeviceSeed> = Vec::new();
    for &gate in &gates {
        for &diff in &diffs {
            let Some(channel) = overlap(shapes[gate].rect, shapes[diff].rect) else {
                continue;
            };
            let extent_x = channel.max_x - channel.min_x;
            let extent_y = channel.max_y - channel.min_y;
            let split_x = extent_x <= extent_y;
            let (length, width) = if split_x {
                (extent_x, extent_y)
            } else {
                (extent_y, extent_x)
            };
            let Some(first) = side_net(
                &diff_pieces[diff],
                &nodes,
                &net_of_node,
                channel,
                split_x,
                0,
            ) else {
                continue;
            };
            let Some(second) = side_net(
                &diff_pieces[diff],
                &nodes,
                &net_of_node,
                channel,
                split_x,
                1,
            ) else {
                continue;
            };
            let gate_net = net_of_node[shape_node[gate].expect("gate has a node")];
            seeds.push(DeviceSeed {
                channel,
                gate,
                diff,
                first,
                second,
                gate_net,
                width,
                length,
            });
        }
    }
    seeds.sort_by(|a, b| {
        (a.channel.min_x, a.channel.min_y, a.gate, a.diff).cmp(&(
            b.channel.min_x,
            b.channel.min_y,
            b.gate,
            b.diff,
        ))
    });
    for (index, seed) in seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("M{index}"),
            kind: DeviceKind::Mosfet,
            // The lower-coordinate diffusion side is reported as drain and the
            // higher as source; matching accepts the symmetric swap.
            terminals: vec![
                (TerminalRole::Drain, seed.first),
                (TerminalRole::Gate, seed.gate_net),
                (TerminalRole::Source, seed.second),
            ],
            width_dbu: Some(seed.width),
            length_dbu: Some(seed.length),
            model: None,
            value: None,
        });
    }

    // Resistor recognition: a body shape connects the nets at its two short
    // ends. The long axis is X on ties.
    let mut resistor_seeds: Vec<TwoTerminalSeed> = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        if role_of(index) != Role::Resistor {
            continue;
        }
        let spec = &deck.layers()[shape.spec];
        let sheet = spec
            .density
            .expect("resistor bindings carry a sheet resistance");
        let body = shape.rect;
        let extent_x = body.max_x - body.min_x;
        let extent_y = body.max_y - body.min_y;
        if extent_x <= 0 || extent_y <= 0 {
            continue;
        }
        let horizontal = extent_x >= extent_y;
        let (length, width) = if horizontal {
            (extent_x, extent_y)
        } else {
            (extent_y, extent_x)
        };
        let Some(first) = end_net(&nodes, &net_of_node, body, horizontal, 0) else {
            continue;
        };
        let Some(second) = end_net(&nodes, &net_of_node, body, horizontal, 1) else {
            continue;
        };
        let length_um = length as f64 * dbu_in_meters / MICRON_METERS;
        let width_um = width as f64 * dbu_in_meters / MICRON_METERS;
        resistor_seeds.push(TwoTerminalSeed {
            body,
            first,
            second,
            value: sheet * length_um / width_um,
            model: spec.name.clone(),
            shape: index,
            plates: (first, second),
        });
    }
    resistor_seeds.sort_by_key(|seed| (seed.body.min_x, seed.body.min_y, seed.shape, seed.plates));
    for (index, seed) in resistor_seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("R{index}"),
            kind: DeviceKind::Resistor,
            terminals: vec![
                (TerminalRole::Plus, seed.first),
                (TerminalRole::Minus, seed.second),
            ],
            width_dbu: None,
            length_dbu: None,
            model: Some(seed.model),
            value: Some(seed.value),
        });
    }

    // Capacitor recognition: a marker shape on the capacitor layer. Plate
    // pairs that overlap under the marker contribute their overlap area;
    // a marker without overlapping plates but overlapping exactly two nets
    // contributes its own area.
    let scale = dbu_in_meters / MICRON_METERS;
    let mut capacitor_seeds: Vec<TwoTerminalSeed> = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        if role_of(index) != Role::Capacitor {
            continue;
        }
        let spec = &deck.layers()[shape.spec];
        let density = spec
            .density
            .expect("capacitor bindings carry an areal capacitance");
        let marker = shape.rect;
        if rect_area(marker) == 0 {
            continue;
        }
        let plates: Vec<usize> = (0..nodes.len())
            .filter(|node| overlap(nodes[*node].rect, marker).is_some())
            .collect();
        let mut areas: BTreeMap<(usize, usize), i128> = BTreeMap::new();
        for first in 0..plates.len() {
            for second in first + 1..plates.len() {
                let (a, b) = (plates[first], plates[second]);
                let (net_a, net_b) = (net_of_node[a], net_of_node[b]);
                if net_a == net_b {
                    continue;
                }
                let Some(plate_overlap) = overlap(nodes[a].rect, nodes[b].rect) else {
                    continue;
                };
                let Some(area) = overlap(plate_overlap, marker) else {
                    continue;
                };
                let key = (net_a.min(net_b), net_a.max(net_b));
                *areas.entry(key).or_default() += rect_area(area);
            }
        }
        if !areas.is_empty() {
            for ((first, second), area_dbu2) in areas {
                let area_um2 = area_dbu2 as f64 * scale * scale;
                capacitor_seeds.push(TwoTerminalSeed {
                    body: marker,
                    first,
                    second,
                    value: density * area_um2 * FEMTOFARAD,
                    model: spec.name.clone(),
                    shape: index,
                    plates: (first, second),
                });
            }
            continue;
        }
        let net_set: BTreeSet<usize> = plates.iter().map(|node| net_of_node[*node]).collect();
        if net_set.len() != 2 {
            continue;
        }
        let mut iter = net_set.iter();
        let first = *iter.next().expect("two nets");
        let second = *iter.next().expect("two nets");
        let area_um2 = rect_area(marker) as f64 * scale * scale;
        capacitor_seeds.push(TwoTerminalSeed {
            body: marker,
            first,
            second,
            value: density * area_um2 * FEMTOFARAD,
            model: spec.name.clone(),
            shape: index,
            plates: (first, second),
        });
    }
    capacitor_seeds.sort_by_key(|seed| (seed.body.min_x, seed.body.min_y, seed.shape, seed.plates));
    for (index, seed) in capacitor_seeds.into_iter().enumerate() {
        devices.push(ExtractedDevice {
            id: format!("C{index}"),
            kind: DeviceKind::Capacitor,
            terminals: vec![
                (TerminalRole::Plus, seed.first),
                (TerminalRole::Minus, seed.second),
            ],
            width_dbu: None,
            length_dbu: None,
            model: Some(seed.model),
            value: Some(seed.value),
        });
    }

    Extraction {
        nets,
        devices,
        conflicts,
    }
}

/// Net attached to one short end of a device body.
///
/// `horizontal` means the long axis is X. A node is a candidate when it
/// touches the body and its centre lies at or beyond the end edge; the
/// candidate with the largest overlap along the short axis wins, then the one
/// nearest the end, then the first in node order.
fn end_net(
    nodes: &[Node],
    net_of_node: &[usize],
    body: Rect,
    horizontal: bool,
    side: usize,
) -> Option<usize> {
    let mut best: Option<(i64, i128, usize)> = None;
    for (node, entry) in nodes.iter().enumerate() {
        let rect = entry.rect;
        if !touches(body, rect) {
            continue;
        }
        let (overlap, reach) = if horizontal {
            let overlap = axis_overlap(rect.min_y, rect.max_y, body.min_y, body.max_y);
            let centre2 = i128::from(rect.min_x) + i128::from(rect.max_x);
            if side == 0 {
                if centre2 > i128::from(body.min_x) * 2 {
                    continue;
                }
                (overlap, i128::from(rect.max_x))
            } else {
                if centre2 < i128::from(body.max_x) * 2 {
                    continue;
                }
                (overlap, -i128::from(rect.min_x))
            }
        } else {
            let overlap = axis_overlap(rect.min_x, rect.max_x, body.min_x, body.max_x);
            let centre2 = i128::from(rect.min_y) + i128::from(rect.max_y);
            if side == 0 {
                if centre2 > i128::from(body.min_y) * 2 {
                    continue;
                }
                (overlap, i128::from(rect.max_y))
            } else {
                if centre2 < i128::from(body.max_y) * 2 {
                    continue;
                }
                (overlap, -i128::from(rect.min_y))
            }
        };
        if overlap <= 0 {
            continue;
        }
        if best.is_none_or(|(best_overlap, best_reach, _)| {
            (overlap, reach) > (best_overlap, best_reach)
        }) {
            best = Some((overlap, reach, net_of_node[node]));
        }
    }
    best.map(|(_, _, net)| net)
}

/// Length of the closed-interval intersection of two 1-D extents.
fn axis_overlap(a_min: i64, a_max: i64, b_min: i64, b_max: i64) -> i64 {
    (a_max.min(b_max) - a_min.max(b_min)).max(0)
}

/// Exact area of a rectangle in square database units.
fn rect_area(rect: Rect) -> i128 {
    (i128::from(rect.max_x) - i128::from(rect.min_x))
        * (i128::from(rect.max_y) - i128::from(rect.min_y))
}

fn side_net(
    pieces: &[usize],
    nodes: &[Node],
    net_of_node: &[usize],
    channel: Rect,
    split_x: bool,
    side: usize,
) -> Option<usize> {
    let mut best: Option<(i64, usize)> = None;
    for &piece in pieces {
        let rect = nodes[piece].rect;
        let (eligible, key) = if split_x {
            if side == 0 {
                (rect.max_x <= channel.min_x, rect.max_x)
            } else {
                (rect.min_x >= channel.max_x, -rect.min_x)
            }
        } else if side == 0 {
            (rect.max_y <= channel.min_y, rect.max_y)
        } else {
            (rect.min_y >= channel.max_y, -rect.min_y)
        };
        if !eligible {
            continue;
        }
        if best.is_none_or(|(best_key, _)| key > best_key) {
            best = Some((key, net_of_node[piece]));
        }
    }
    best.map(|(_, net)| net)
}

fn rect_text(rect: &Rect) -> String {
    format!(
        "[{},{}..{},{}]",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}

fn rect_json(rect: &Rect) -> String {
    format!(
        "{{\"minX\":{},\"minY\":{},\"maxX\":{},\"maxY\":{}}}",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}
