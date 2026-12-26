//! Graph matching between the extracted layout graph and the netlist graph.
//!
//! The algorithm is the classical LVS shape, bounded for small graphs:
//!
//! 1. **Anchors.** Extracted nets carry names from labels; every extracted
//!    labelled net is paired with the netlist net of the same name.
//! 2. **Signature refinement.** Each net is coloured by the multiset of
//!    incident device descriptors (kind plus the colours of the other
//!    terminals). A signature that occurs exactly once on both sides pairs the
//!    two nets; repeat until no new pair is found.
//! 3. **Backtracking.** Extracted devices are paired with netlist devices of
//!    the same kind, scored by agreement with the anchored/refined net map and
//!    by W/L closeness, with a bounded search budget. The best pairing wins.
//! 4. **Net resolution.** Terminal votes of the best pairing become the final
//!    net correspondence; a vote that contradicts an anchor or would merge two
//!    extracted nets into one netlist net is reported as a mismatch. A
//!    minority vote of an unanchored net for a netlist net that no extracted
//!    net ends up corresponding to is likewise reported (possible short);
//!    anchored nets are left to the anchor and port diagnosis.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::DeviceKind;

use crate::extract::{ExtractedDevice, Extraction};
use crate::netlist::{ExpectedDevice, ExpectedGraph};
use crate::report::{Mismatch, MismatchKind};

/// Relative tolerance for extracted W/L and R/C values against the netlist
/// parameters: two values match when they differ by at most 5% of the larger
/// magnitude.
pub const PARAMETER_TOLERANCE: f64 = 0.05;

const MAX_REFINEMENT_ROUNDS: usize = 8;
const MAX_SEARCH_STATES: usize = 200_000;
/// Upper bound on the score one device pairing can contribute: the
/// perfect MOSFET pairing (3 terminals agreed at +3 each, plus a close
/// W and a close L at +2 each = 13) is the maximum over device kinds;
/// R/C reach 8 (2 terminals + value) and diodes 6 (2 terminals).
const PAIR_SCORE_BOUND: i64 = 13;

/// Result of comparing one extraction with one netlist graph.
pub(crate) struct MatchOutcome {
    pub(crate) matched: bool,
    pub(crate) matched_devices: usize,
    pub(crate) net_correspondence: BTreeMap<String, String>,
    pub(crate) device_correspondence: BTreeMap<String, String>,
    pub(crate) mismatches: Vec<Mismatch>,
}

/// A bijective partial net correspondence.
#[derive(Clone)]
struct NetMap {
    e_to_x: Vec<Option<usize>>,
    x_to_e: Vec<Option<usize>>,
}

impl NetMap {
    fn new(extracted: usize, expected: usize) -> Self {
        NetMap {
            e_to_x: vec![None; extracted],
            x_to_e: vec![None; expected],
        }
    }

    /// Pairs two free nets; returns false when either is already mapped.
    fn map(&mut self, extracted: usize, expected: usize) -> bool {
        if self.e_to_x[extracted].is_some() || self.x_to_e[expected].is_some() {
            return false;
        }
        self.e_to_x[extracted] = Some(expected);
        self.x_to_e[expected] = Some(extracted);
        true
    }
}

/// Collector that keeps mismatch order but drops exact duplicates.
#[derive(Default)]
struct Mismatches {
    entries: Vec<Mismatch>,
    seen: BTreeSet<(MismatchKind, String)>,
}

impl Mismatches {
    fn push(&mut self, mismatch: Mismatch) {
        if self.seen.insert((mismatch.kind, mismatch.detail.clone())) {
            self.entries.push(mismatch);
        }
    }
}

pub(crate) fn match_graphs(
    extraction: &Extraction,
    expected: &ExpectedGraph,
    dbu_in_meters: f64,
) -> MatchOutcome {
    let e_nets = &extraction.nets;
    let x_nets = &expected.nets;
    let e_devices = &extraction.devices;
    let x_devices = &expected.devices;

    let x_index: BTreeMap<&str, usize> = x_nets
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let typed = |extracted: &ExtractedDevice, expected: &ExpectedDevice| {
        compatible(extracted, expected)
            && parameter_mismatch(extracted, expected, dbu_in_meters).is_none()
    };
    let parameters = crate::iso::Parameters {
        width: &|device| extracted_width(device, dbu_in_meters),
        length: &|device| extracted_length(device, dbu_in_meters),
        close,
        agrees: &typed,
    };
    // As drawn first, then with split series stacks joined.
    let exact = [false, true].into_iter().find_map(|split| {
        crate::iso::isomorphism(extraction, expected, &parameters, split)
            .filter(|found| ports_reached(expected, found, &x_index))
    });
    if let Some(found) = exact {
        return MatchOutcome {
            matched: true,
            matched_devices: e_devices.len(),
            net_correspondence: found
                .nets
                .iter()
                .map(|(&e, &x)| (e_nets[e].name.clone(), x_nets[x].clone()))
                .collect(),
            device_correspondence: found
                .devices
                .iter()
                .enumerate()
                .map(|(e, &x)| (e_devices[e].id.clone(), x_devices[x].name.clone()))
                .collect(),
            mismatches: Vec::new(),
        };
    }

    let mut mismatches = Mismatches::default();
    let mut map = NetMap::new(e_nets.len(), x_nets.len());

    // 1. Anchors from labels.
    for (e, net) in e_nets.iter().enumerate() {
        if !net.labelled {
            continue;
        }
        match x_index.get(net.name.as_str()) {
            Some(&x) => {
                if !map.map(e, x) {
                    let other = map.x_to_e[x].map(|other| e_nets[other].name.as_str());
                    mismatches.push(Mismatch::new(
                        MismatchKind::LabelConflict,
                        format!(
                            "label '{}' names more than one extracted net (already net '{}')",
                            net.name,
                            other.unwrap_or("?")
                        ),
                        Some(format!("{{\"net\":\"{}\"}}", escape(&net.name))),
                        Some(format!("{{\"net\":\"{}\"}}", escape(&net.name))),
                    ));
                }
            }
            None => mismatches.push(Mismatch::new(
                MismatchKind::NetMismatch,
                format!(
                    "extracted net '{}' has no netlist net of that name",
                    net.name
                ),
                Some(format!("{{\"net\":\"{}\"}}", escape(&net.name))),
                None,
            )),
        }
    }

    // 2. Signature refinement.
    for _ in 0..MAX_REFINEMENT_ROUNDS {
        let e_signatures = net_signatures(extraction, expected, &map);
        let x_signatures = expected_signatures(expected, &map);
        let mut added = false;
        let mut e_unique: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (net, signature) in &e_signatures {
            if !signature.is_empty() {
                e_unique.entry(signature.as_str()).or_default().push(*net);
            }
        }
        let mut x_unique: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (net, signature) in &x_signatures {
            if !signature.is_empty() {
                x_unique.entry(signature.as_str()).or_default().push(*net);
            }
        }
        for (signature, e_nets) in &e_unique {
            if e_nets.len() != 1 {
                continue;
            }
            let Some(x_nets) = x_unique.get(signature) else {
                continue;
            };
            if x_nets.len() != 1 {
                continue;
            }
            if map.e_to_x[e_nets[0]].is_none() && map.x_to_e[x_nets[0]].is_none() {
                map.map(e_nets[0], x_nets[0]);
                added = true;
            }
        }
        if !added {
            break;
        }
    }

    // 3. Backtracking over device pairings.
    let mut order: Vec<usize> = (0..e_devices.len()).collect();
    order.sort_by_key(|&e| {
        let candidates = x_devices
            .iter()
            .filter(|x| compatible(&e_devices[e], x))
            .count();
        (candidates, e_devices[e].id.clone())
    });
    let mut used = vec![false; x_devices.len()];
    let mut pairing = vec![None; e_devices.len()];
    let mut best: Option<(Vec<Option<usize>>, i64)> = None;
    let mut budget = MAX_SEARCH_STATES;
    search(
        e_devices,
        x_devices,
        &x_index,
        &map,
        dbu_in_meters,
        &order,
        0,
        &mut used,
        &mut pairing,
        0,
        &mut best,
        &mut budget,
    );
    let (pairing, _) = best.expect("the empty pairing is always found");

    // 4. Net votes and final correspondence.
    let mut votes: BTreeMap<usize, BTreeMap<usize, i64>> = BTreeMap::new();
    for (e, x) in pairing.iter().enumerate() {
        let Some(x) = x else {
            continue;
        };
        let alignment = best_alignment(&e_devices[e], &x_devices[*x], &x_index, &map);
        for (e_terminal, x_terminal) in alignment {
            let e_net = e_devices[e].terminals[e_terminal].1;
            let x_net = *x_index
                .get(x_devices[*x].terminals[x_terminal].as_str())
                .expect("terminal net is part of the circuit");
            *votes.entry(e_net).or_default().entry(x_net).or_default() += 1;
        }
    }
    let anchored_before: BTreeSet<usize> = map
        .e_to_x
        .iter()
        .enumerate()
        .filter_map(|(e, x)| x.map(|_| e))
        .collect();
    let mut vote_winners: BTreeMap<usize, (usize, i64)> = BTreeMap::new();
    for (e, counts) in &votes {
        let mut ranked: Vec<(usize, i64)> = counts.iter().map(|(x, n)| (*x, *n)).collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let (x, _) = ranked[0];
        vote_winners.insert(*e, ranked[0]);
        if let Some(anchored) = map.e_to_x[*e] {
            if anchored != x {
                mismatches.push(Mismatch::new(
                    MismatchKind::NetMismatch,
                    format!(
                        "extracted net '{}' is anchored to '{}' but the devices pair it with '{}'",
                        e_nets[*e].name, x_nets[anchored], x_nets[x]
                    ),
                    Some(format!("{{\"net\":\"{}\"}}", escape(&e_nets[*e].name))),
                    Some(format!("{{\"net\":\"{}\"}}", escape(&x_nets[x]))),
                ));
            }
            continue;
        }
        if let Some(other) = map.x_to_e[x] {
            mismatches.push(Mismatch::new(
                MismatchKind::NetMismatch,
                format!(
                    "extracted nets '{}' and '{}' both correspond to netlist net '{}'",
                    e_nets[*e].name, e_nets[other].name, x_nets[x]
                ),
                Some(format!("{{\"net\":\"{}\"}}", escape(&e_nets[*e].name))),
                Some(format!("{{\"net\":\"{}\"}}", escape(&x_nets[x]))),
            ));
            continue;
        }
        map.map(*e, x);
    }
    // Minority votes of an unanchored net for a netlist net that ends up
    // unclaimed are a short suspect: two netlist nets' terminals landing
    // on one extracted net must not pass by dropping the losing votes.
    // A minority net claimed by another extracted net (anchored from the
    // start, or assigned its own argmax above) is not reported, and
    // anchored nets keep the anchor/port diagnosis above unchanged.
    for (e, counts) in &votes {
        if anchored_before.contains(e) {
            continue;
        }
        let Some(&(winner, winner_votes)) = vote_winners.get(e) else {
            continue;
        };
        if map.e_to_x[*e] != Some(winner) {
            continue;
        }
        let minorities: Vec<(usize, i64)> = counts
            .iter()
            .filter(|(x, _)| **x != winner && map.x_to_e[**x].is_none())
            .map(|(x, n)| (*x, *n))
            .collect();
        if minorities.is_empty() {
            continue;
        }
        let minority_text = minorities
            .iter()
            .map(|(x, n)| format!("'{}' ({} votes)", x_nets[*x], n))
            .collect::<Vec<_>>()
            .join(", ");
        let minority_json = minorities
            .iter()
            .map(|(x, _)| format!("\"{}\"", escape(&x_nets[*x])))
            .collect::<Vec<_>>()
            .join(",");
        mismatches.push(Mismatch::new(
            MismatchKind::NetMismatch,
            format!(
                "extracted net '{}' is assigned to '{}' ({} votes) but also votes for unclaimed netlist net(s) {} (possible short)",
                e_nets[*e].name, x_nets[winner], winner_votes, minority_text
            ),
            Some(format!("{{\"net\":\"{}\"}}", escape(&e_nets[*e].name))),
            Some(format!("{{\"nets\":[{minority_json}]}}")),
        ));
    }

    // A labelled extracted net paired with a differently-named netlist net is
    // a mislabelled net, even though the graph shape matches.
    for (e, x) in map.e_to_x.iter().enumerate() {
        let Some(x) = x else {
            continue;
        };
        if e_nets[e].labelled && e_nets[e].name != x_nets[*x] {
            mismatches.push(Mismatch::new(
                MismatchKind::NetMismatch,
                format!(
                    "extracted net '{}' corresponds to netlist net '{}'",
                    e_nets[e].name, x_nets[*x]
                ),
                Some(format!("{{\"net\":\"{}\"}}", escape(&e_nets[e].name))),
                Some(format!("{{\"net\":\"{}\"}}", escape(&x_nets[*x]))),
            ));
        }
    }
    for port in &expected.ports {
        let Some(&x) = x_index.get(port.as_str()) else {
            continue;
        };
        // Bodies are not extracted, so a port that only biases them (a
        // foundry cell's well and substrate pins) has no net to match.
        if map.x_to_e[x].is_none() && !bulk_only(x_devices, port) {
            mismatches.push(Mismatch::new(
                MismatchKind::NetMismatch,
                format!("netlist port '{port}' has no corresponding extracted net"),
                None,
                Some(format!("{{\"port\":\"{}\"}}", escape(port))),
            ));
        }
    }

    // Device-level diagnosis.
    let mut matched_devices = 0;
    for (e, device) in e_devices.iter().enumerate() {
        match pairing[e] {
            None => mismatches.push(Mismatch::new(
                MismatchKind::ExtraDevice,
                format!(
                    "extracted device '{}' has no netlist counterpart",
                    device.id
                ),
                Some(device.to_json(e_nets)),
                None,
            )),
            Some(x) => {
                let expected_device = &x_devices[x];
                match parameter_mismatch(device, expected_device, dbu_in_meters) {
                    None => matched_devices += 1,
                    Some(parameter) => mismatches.push(Mismatch::new(
                        MismatchKind::ParameterMismatch,
                        format!(
                            "device '{}' matches '{}' but {parameter}",
                            device.id, expected_device.name
                        ),
                        Some(device.to_json(e_nets)),
                        Some(expected_device.to_json()),
                    )),
                }
            }
        }
    }
    for (x, device) in x_devices.iter().enumerate() {
        if !pairing.iter().flatten().any(|paired| *paired == x) {
            mismatches.push(Mismatch::new(
                MismatchKind::MissingDevice,
                format!(
                    "netlist device '{}' has no extracted counterpart",
                    device.name
                ),
                None,
                Some(device.to_json()),
            ));
        }
    }

    // Votes can tie, and a label then wins silently: hold every paired
    // device to the final correspondence before anything passes.
    if mismatches.entries.is_empty() {
        for (e, x) in pairing.iter().enumerate() {
            let Some(x) = x else {
                continue;
            };
            let wired = alignments(&e_devices[e], &x_devices[*x])
                .into_iter()
                .any(|alignment| {
                    alignment.into_iter().all(|(e_terminal, x_terminal)| {
                        let e_net = e_devices[e].terminals[e_terminal].1;
                        let x_net = x_index[x_devices[*x].terminals[x_terminal].as_str()];
                        map.e_to_x[e_net] == Some(x_net)
                    })
                });
            if !wired {
                mismatches.push(Mismatch::new(
                    MismatchKind::NetMismatch,
                    format!(
                        "device '{}' is not connected as netlist device '{}'",
                        e_devices[e].id, x_devices[*x].name
                    ),
                    Some(e_devices[e].to_json(e_nets)),
                    Some(x_devices[*x].to_json()),
                ));
            }
        }
    }

    let all_paired = pairing.iter().all(Option::is_some)
        && x_devices
            .iter()
            .enumerate()
            .all(|(x, _)| pairing.iter().flatten().any(|paired| *paired == x));
    let matched = all_paired && mismatches.entries.is_empty();

    let net_correspondence = map
        .e_to_x
        .iter()
        .enumerate()
        .filter_map(|(e, x)| x.map(|x| (e_nets[e].name.clone(), x_nets[x].clone())))
        .collect();
    let device_correspondence = pairing
        .iter()
        .enumerate()
        .filter_map(|(e, x)| x.map(|x| (e_devices[e].id.clone(), x_devices[x].name.clone())))
        .collect();

    MatchOutcome {
        matched,
        matched_devices,
        net_correspondence,
        device_correspondence,
        mismatches: mismatches.entries,
    }
}

/// Whether every netlist port that needs a layout net has one.
fn ports_reached(
    expected: &ExpectedGraph,
    found: &crate::iso::Isomorphism,
    x_index: &BTreeMap<&str, usize>,
) -> bool {
    expected.ports.iter().all(|port| {
        x_index.get(port.as_str()).is_none_or(|x| {
            found.nets.values().any(|paired| paired == x) || bulk_only(&expected.devices, port)
        })
    })
}

/// Whether `net` connects to transistor bodies and to nothing else.
fn bulk_only(devices: &[ExpectedDevice], net: &str) -> bool {
    let mut bulk = false;
    for device in devices {
        for (index, terminal) in device.terminals.iter().enumerate() {
            if terminal == net {
                if device.kind != DeviceKind::Mosfet || index != 3 {
                    return false;
                }
                bulk = true;
            }
        }
    }
    bulk
}

/// Whether two devices may be paired: the same class, and for a transistor
/// whose layout type is known, the same type.
fn compatible(extracted: &ExtractedDevice, expected: &ExpectedDevice) -> bool {
    extracted.kind == expected.kind
        && (extracted.kind != DeviceKind::Mosfet
            || extracted.model.as_deref().is_none_or(|layout| {
                expected.polarity.map(crate::Polarity::as_str) == Some(layout)
            }))
}

#[allow(clippy::too_many_arguments)]
fn search(
    e_devices: &[ExtractedDevice],
    x_devices: &[ExpectedDevice],
    x_index: &BTreeMap<&str, usize>,
    map: &NetMap,
    dbu_in_meters: f64,
    order: &[usize],
    depth: usize,
    used: &mut [bool],
    pairing: &mut [Option<usize>],
    score: i64,
    best: &mut Option<(Vec<Option<usize>>, i64)>,
    budget: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    if depth == order.len() {
        if best
            .as_ref()
            .is_none_or(|(_, best_score)| score > *best_score)
        {
            *best = Some((pairing.to_vec(), score));
        }
        return;
    }
    let remaining = (order.len() - depth) as i64;
    if let Some((_, best_score)) = best
        && score + remaining * PAIR_SCORE_BOUND <= *best_score
    {
        return;
    }
    let e = order[depth];
    for (x, candidate) in x_devices.iter().enumerate() {
        if used[x] || !compatible(&e_devices[e], candidate) {
            continue;
        }
        let pair = pair_score(&e_devices[e], candidate, x_index, map, dbu_in_meters);
        used[x] = true;
        pairing[e] = Some(x);
        search(
            e_devices,
            x_devices,
            x_index,
            map,
            dbu_in_meters,
            order,
            depth + 1,
            used,
            pairing,
            score + pair,
            best,
            budget,
        );
        pairing[e] = None;
        used[x] = false;
        if *budget == 0 {
            return;
        }
    }
    // Leave the device unpaired; it may be an extra device.
    search(
        e_devices,
        x_devices,
        x_index,
        map,
        dbu_in_meters,
        order,
        depth + 1,
        used,
        pairing,
        score,
        best,
        budget,
    );
}

/// The best terminal alignment of a pair and its score against `map`.
fn pair_score(
    extracted: &ExtractedDevice,
    expected: &ExpectedDevice,
    x_index: &BTreeMap<&str, usize>,
    map: &NetMap,
    dbu_in_meters: f64,
) -> i64 {
    let mut best = i64::MIN;
    for alignment in alignments(extracted, expected) {
        let mut score = 0;
        for (e_terminal, x_terminal) in &alignment {
            let e_net = extracted.terminals[*e_terminal].1;
            let x_net = *x_index
                .get(expected.terminals[*x_terminal].as_str())
                .expect("terminal net is part of the circuit");
            match map.e_to_x[e_net] {
                Some(mapped) if mapped == x_net => score += 3,
                Some(_) => score -= 3,
                None if map.x_to_e[x_net].is_some() => score -= 3,
                None => {}
            }
        }
        if let (Some(width), Some(expected_width)) =
            (extracted_width(extracted, dbu_in_meters), expected.width)
        {
            score += if close(width, expected_width) { 2 } else { -4 };
        }
        if let (Some(length), Some(expected_length)) =
            (extracted_length(extracted, dbu_in_meters), expected.length)
        {
            score += if close(length, expected_length) {
                2
            } else {
                -4
            };
        }
        if let (Some(value), Some(expected_value)) = (extracted.value, expected.value) {
            score += if close(value, expected_value) { 2 } else { -4 };
        }
        best = best.max(score);
    }
    best
}

/// The alignment with the highest score; the first one on ties.
fn best_alignment(
    extracted: &ExtractedDevice,
    expected: &ExpectedDevice,
    x_index: &BTreeMap<&str, usize>,
    map: &NetMap,
) -> Vec<(usize, usize)> {
    let mut best = Vec::new();
    let mut best_score = i64::MIN;
    for alignment in alignments(extracted, expected) {
        let mut score = 0;
        for (e_terminal, x_terminal) in &alignment {
            let e_net = extracted.terminals[*e_terminal].1;
            let x_net = *x_index
                .get(expected.terminals[*x_terminal].as_str())
                .expect("terminal net is part of the circuit");
            match map.e_to_x[e_net] {
                Some(mapped) if mapped == x_net => score += 3,
                Some(_) => score -= 3,
                None if map.x_to_e[x_net].is_some() => score -= 3,
                None => {}
            }
        }
        if score > best_score {
            best_score = score;
            best = alignment;
        }
    }
    best
}

/// Terminal index pairs for both symmetric orientations of a device.
///
/// A diode has exactly one alignment, the ordered (anode, cathode) →
/// (anode, cathode) pairing: polarity is assigned on the layout side from
/// junction material, so the swap alignment must never be offered for it
/// (that would silently pass a reversed diode). The explicit arm — rather
/// than the identity-only fallback below — pins that contract.
fn alignments(extracted: &ExtractedDevice, expected: &ExpectedDevice) -> Vec<Vec<(usize, usize)>> {
    match extracted.kind {
        DeviceKind::Mosfet => {
            // Extracted order: drain, gate, source. Netlist order: drain, gate,
            // source, bulk. Bulk is unconstrained (not extracted).
            vec![vec![(0, 0), (1, 1), (2, 2)], vec![(0, 2), (1, 1), (2, 0)]]
        }
        DeviceKind::Diode => {
            // Extracted order: anode (p-material net), cathode (n-material
            // net). Netlist order: anode, cathode. Ordered only, never swapped.
            vec![vec![(0, 0), (1, 1)]]
        }
        DeviceKind::Resistor | DeviceKind::Capacitor => {
            vec![vec![(0, 0), (1, 1)], vec![(0, 1), (1, 0)]]
        }
        _ => {
            let count = extracted.terminals.len().min(expected.terminals.len());
            vec![(0..count).map(|index| (index, index)).collect()]
        }
    }
}

/// The first parameter both sides declare that is outside
/// [`PARAMETER_TOLERANCE`]: `W/L` for MOSFETs, `value` for R/C. A diode
/// declares no comparable parameter on either side (no W/L, and its
/// `value` is `None` — model name and the dimensionless `area=` scaler are
/// never compared, see the `netlist` module), so it can never mismatch
/// here; it is scored by kind and ordered net agreement only.
fn parameter_mismatch(
    extracted: &ExtractedDevice,
    expected: &ExpectedDevice,
    dbu_in_meters: f64,
) -> Option<String> {
    let width = compare(
        extracted_width(extracted, dbu_in_meters),
        expected.width,
        expected.width_unparseable,
        "W",
    );
    let length = compare(
        extracted_length(extracted, dbu_in_meters),
        expected.length,
        expected.length_unparseable,
        "L",
    );
    let is_two_terminal = matches!(expected.kind, DeviceKind::Resistor | DeviceKind::Capacitor);
    let value = compare(extracted.value, expected.value, is_two_terminal, "value");
    let problems: Vec<String> = [width, length, value].into_iter().flatten().collect();
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// Compares one parameter pair.
///
/// A parameter the netlist declares but the extraction cannot produce is a
/// mismatch, and so is an unparseable netlist value (`require_expected`). A
/// parameter the netlist simply omits is not compared: the reference
/// schematic may legitimately not carry W/L, and the report has no warnings
/// channel to record it.
fn compare(
    extracted: Option<f64>,
    expected: Option<f64>,
    require_expected: bool,
    name: &str,
) -> Option<String> {
    let label = if name == "W" || name == "L" {
        format!("W/L {name}")
    } else {
        name.to_string()
    };
    match (extracted, expected) {
        (Some(actual), Some(wanted)) => (!close(actual, wanted)).then(|| {
            format!(
                "{label} {actual:e} vs {wanted:e} is outside the {:.0}% tolerance",
                PARAMETER_TOLERANCE * 100.0
            )
        }),
        (None, Some(_)) => Some(format!("{label} could not be extracted")),
        (Some(_), None) if require_expected => {
            Some(format!("{label} is unparseable in the netlist"))
        }
        _ => None,
    }
}

fn extracted_width(device: &ExtractedDevice, dbu_in_meters: f64) -> Option<f64> {
    device
        .width_dbu
        .and_then(|value| some_positive(value, dbu_in_meters))
}

fn extracted_length(device: &ExtractedDevice, dbu_in_meters: f64) -> Option<f64> {
    device
        .length_dbu
        .and_then(|value| some_positive(value, dbu_in_meters))
}

fn some_positive(value: i64, dbu_in_meters: f64) -> Option<f64> {
    (value > 0).then_some(value as f64 * dbu_in_meters)
}

fn close(actual: f64, expected: f64) -> bool {
    let scale = actual.abs().max(expected.abs());
    if scale == 0.0 {
        return true;
    }
    (actual - expected).abs() <= PARAMETER_TOLERANCE * scale
}

fn escape(value: &str) -> String {
    crate::report::escape(value)
}

/// Structural signature of an extracted net: sorted incident descriptors.
/// A diode descriptor is role-aware (`diode@anode|…` / `diode@cathode|…`):
/// anode and cathode nets must not share a signature, or refinement could
/// pair an extracted anode net with a netlist cathode net. All other kinds
/// keep the kind-only descriptor (MOSFET D/S and R/C ends are symmetric).
fn net_signatures(
    extraction: &Extraction,
    expected: &ExpectedGraph,
    map: &NetMap,
) -> BTreeMap<usize, String> {
    let mut signatures = BTreeMap::new();
    for net in 0..extraction.nets.len() {
        let mut descriptors = Vec::new();
        for device in &extraction.devices {
            if !device.terminals.iter().any(|(_, n)| *n == net) {
                continue;
            }
            let others: BTreeSet<String> = device
                .terminals
                .iter()
                .filter(|(_, n)| *n != net)
                .map(|(_, n)| match map.e_to_x[*n] {
                    Some(x) => format!("M:{}", expected.nets[x]),
                    None => "?".to_string(),
                })
                .collect();
            let others = others.into_iter().collect::<Vec<_>>().join(",");
            if device.kind == DeviceKind::Diode {
                let role = device
                    .terminals
                    .iter()
                    .find(|(_, n)| *n == net)
                    .map(|(role, _)| role.as_str())
                    .unwrap_or("?");
                descriptors.push(format!("{}@{role}|{others}", device.kind.canonical_name()));
            } else {
                descriptors.push(format!("{}|{others}", device.kind.canonical_name()));
            }
        }
        descriptors.sort();
        signatures.insert(net, descriptors.join(";"));
    }
    signatures
}

/// Structural signature of a netlist net: sorted incident descriptors.
/// Diode descriptors are role-aware by SPICE position (index 0 anode,
/// index 1 cathode), mirroring [`net_signatures`].
fn expected_signatures(expected: &ExpectedGraph, map: &NetMap) -> BTreeMap<usize, String> {
    let x_index: BTreeMap<&str, usize> = expected
        .nets
        .iter()
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let mut signatures = BTreeMap::new();
    for net in 0..expected.nets.len() {
        let mut descriptors = Vec::new();
        for device in &expected.devices {
            let terminal_indices: Vec<usize> = device
                .terminals
                .iter()
                .filter_map(|name| x_index.get(name.as_str()).copied())
                .collect();
            if !terminal_indices.contains(&net) {
                continue;
            }
            let others: BTreeSet<String> = terminal_indices
                .iter()
                .filter(|index| **index != net)
                .map(|index| {
                    if map.x_to_e[*index].is_some() {
                        format!("M:{}", expected.nets[*index])
                    } else {
                        "?".to_string()
                    }
                })
                .collect();
            let others = others.into_iter().collect::<Vec<_>>().join(",");
            if device.kind == DeviceKind::Diode {
                let role = terminal_indices
                    .iter()
                    .position(|index| *index == net)
                    .map(|position| match position {
                        0 => "anode",
                        1 => "cathode",
                        _ => "?",
                    })
                    .unwrap_or("?");
                descriptors.push(format!("{}@{role}|{others}", device.kind.canonical_name()));
            } else {
                descriptors.push(format!("{}|{others}", device.kind.canonical_name()));
            }
        }
        descriptors.sort();
        signatures.insert(net, descriptors.join(";"));
    }
    signatures
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::{ExtractedNet, TerminalRole};

    fn diode_pair() -> (ExtractedDevice, ExpectedDevice) {
        (
            ExtractedDevice {
                id: "D0".to_string(),
                kind: DeviceKind::Diode,
                terminals: vec![(TerminalRole::Anode, 0), (TerminalRole::Cathode, 1)],
                width_dbu: None,
                length_dbu: None,
                model: None,
                value: None,
            },
            ExpectedDevice {
                name: "D1".to_string(),
                kind: DeviceKind::Diode,
                model: "dmod".to_string(),
                polarity: None,
                terminals: vec!["a".to_string(), "k".to_string()],
                width: None,
                length: None,
                width_unparseable: false,
                length_unparseable: false,
                value: None,
            },
        )
    }

    #[test]
    fn diode_alignment_is_ordered_only() {
        let (extracted, expected) = diode_pair();
        // Exactly one alignment, (anode, cathode) -> (anode, cathode): the
        // swapped pairing that would pass a reversed diode is absent.
        assert_eq!(
            alignments(&extracted, &expected),
            vec![vec![(0, 0), (1, 1)]]
        );
    }

    #[test]
    fn diode_net_signatures_are_role_aware_on_both_sides() {
        let (extracted_device, expected_device) = diode_pair();
        let extraction = Extraction {
            nets: vec![
                ExtractedNet {
                    id: 0,
                    name: "N$0".to_string(),
                    labelled: false,
                    shapes: 1,
                },
                ExtractedNet {
                    id: 1,
                    name: "N$1".to_string(),
                    labelled: false,
                    shapes: 1,
                },
            ],
            devices: vec![extracted_device],
            conflicts: Vec::new(),
        };
        let expected = ExpectedGraph {
            circuit: "top".to_string(),
            ports: vec!["a".to_string(), "k".to_string()],
            nets: vec!["a".to_string(), "k".to_string()],
            devices: vec![expected_device],
        };
        let map = NetMap::new(2, 2);
        let e_signatures = net_signatures(&extraction, &expected, &map);
        let x_signatures = expected_signatures(&expected, &map);
        // Anode and cathode nets carry distinct signatures, and the two
        // sides agree role-for-role, so refinement cannot cross the ends.
        assert_eq!(e_signatures[&0], "diode@anode|?");
        assert_eq!(e_signatures[&1], "diode@cathode|?");
        assert_eq!(x_signatures[&0], e_signatures[&0]);
        assert_eq!(x_signatures[&1], e_signatures[&1]);
    }

    #[test]
    fn unclaimed_minority_vote_is_a_short_mismatch_not_a_pass() {
        // Matcher-side F1 repro, built directly so extraction guards cannot
        // mask it: one extracted resistor whose both terminals sit on the
        // single unanchored net N$0, against netlist R1 x y with y internal
        // (not a port, so the port check cannot rescue it). Tie votes
        // x=1, y=1: x wins and is claimed, y ends unclaimed, so the
        // minority vote must surface as a short-suspect mismatch.
        let extraction = Extraction {
            nets: vec![ExtractedNet {
                id: 0,
                name: "N$0".to_string(),
                labelled: false,
                shapes: 2,
            }],
            devices: vec![ExtractedDevice {
                id: "R0".to_string(),
                kind: DeviceKind::Resistor,
                terminals: vec![(TerminalRole::Plus, 0), (TerminalRole::Minus, 0)],
                width_dbu: None,
                length_dbu: None,
                model: None,
                value: Some(1000.0),
            }],
            conflicts: Vec::new(),
        };
        let expected = ExpectedGraph {
            circuit: "top".to_string(),
            ports: Vec::new(),
            nets: vec!["x".to_string(), "y".to_string()],
            devices: vec![ExpectedDevice {
                name: "R1".to_string(),
                kind: DeviceKind::Resistor,
                model: "1k".to_string(),
                polarity: None,
                terminals: vec!["x".to_string(), "y".to_string()],
                width: None,
                length: None,
                width_unparseable: false,
                length_unparseable: false,
                value: Some(1000.0),
            }],
        };
        let outcome = match_graphs(&extraction, &expected, 1e-9);
        assert!(!outcome.matched, "{:?}", outcome.mismatches);
        assert!(
            outcome
                .mismatches
                .iter()
                .any(|m| m.kind == MismatchKind::NetMismatch
                    && m.detail.contains("N$0")
                    && m.detail.contains("'x'")
                    && m.detail.contains("'y'")
                    && m.detail.contains("possible short")),
            "{:?}",
            outcome.mismatches
        );
    }

    #[test]
    fn pair_score_bound_is_the_perfect_mosfet_score() {
        // F5 derivation from `pair_score`: a terminal agrees with the map
        // for +3, a close W/L/value for +2. Perfect pairing therefore
        // scores MOSFET 3*3 + W2 + L2 = 13, resistor/capacitor
        // 2*3 + value2 = 8, diode 2*3 = 6. The prune bound must be the
        // true maximum (13), or it can prune the winning MOSFET branch.
        let dbu = 1e-9;
        let mosfet = ExtractedDevice {
            id: "M0".to_string(),
            kind: DeviceKind::Mosfet,
            terminals: vec![
                (TerminalRole::Drain, 0),
                (TerminalRole::Gate, 1),
                (TerminalRole::Source, 2),
            ],
            width_dbu: Some(100),
            length_dbu: Some(10),
            model: None,
            value: None,
        };
        let expected_mosfet = ExpectedDevice {
            name: "M1".to_string(),
            kind: DeviceKind::Mosfet,
            model: "nmos".to_string(),
            polarity: None,
            terminals: vec![
                "d".to_string(),
                "g".to_string(),
                "s".to_string(),
                "s".to_string(),
            ],
            width: Some(100.0 * dbu),
            length: Some(10.0 * dbu),
            width_unparseable: false,
            length_unparseable: false,
            value: None,
        };
        let x_index: BTreeMap<&str, usize> = BTreeMap::from([("d", 0), ("g", 1), ("s", 2)]);
        let mut map = NetMap::new(3, 3);
        assert!(map.map(0, 0) && map.map(1, 1) && map.map(2, 2));
        assert_eq!(
            pair_score(&mosfet, &expected_mosfet, &x_index, &map, dbu),
            13
        );
        assert_eq!(PAIR_SCORE_BOUND, 13);

        let resistor = ExtractedDevice {
            id: "R0".to_string(),
            kind: DeviceKind::Resistor,
            terminals: vec![(TerminalRole::Plus, 0), (TerminalRole::Minus, 1)],
            width_dbu: None,
            length_dbu: None,
            model: None,
            value: Some(1000.0),
        };
        let expected_resistor = ExpectedDevice {
            name: "R1".to_string(),
            kind: DeviceKind::Resistor,
            model: "1k".to_string(),
            polarity: None,
            terminals: vec!["a".to_string(), "b".to_string()],
            width: None,
            length: None,
            width_unparseable: false,
            length_unparseable: false,
            value: Some(1000.0),
        };
        let rc_index: BTreeMap<&str, usize> = BTreeMap::from([("a", 0), ("b", 1)]);
        let mut rc_map = NetMap::new(2, 2);
        assert!(rc_map.map(0, 0) && rc_map.map(1, 1));
        assert_eq!(
            pair_score(&resistor, &expected_resistor, &rc_index, &rc_map, dbu),
            8
        );

        let (diode, expected_diode) = diode_pair();
        let diode_index: BTreeMap<&str, usize> = BTreeMap::from([("a", 0), ("k", 1)]);
        let mut diode_map = NetMap::new(2, 2);
        assert!(diode_map.map(0, 0) && diode_map.map(1, 1));
        assert_eq!(
            pair_score(&diode, &expected_diode, &diode_index, &diode_map, dbu),
            6
        );
    }
}
