//! Back-annotation of extracted parasitics into a structural netlist.
//!
//! The netlist is rebuilt as SPICE text and validated by re-parsing it with
//! [`icstudio_netlist::SpiceParser`]. For every circuit, a net with non-zero
//! parasitics gets a series resistor from the original net to `<net>#par`;
//! every original device terminal on the net is reconnected to `<net>#par`;
//! the ground capacitance and the mutual coupling capacitances attach at the
//! extracted node. Ports keep their original names, so the parasitic sits
//! between the port and the devices.
//!
//! Skips, by design: nets with zero parasitics, nets that do not occur in the
//! circuit, and a mutual capacitance whose other net does not occur in the
//! same circuit. When a net has zero extracted resistance no series resistor
//! is inserted and its parasitics attach to the original net.
//!
//! Units: [`PexResult`] reports resistance in ohms and capacitance in
//! femtofarads, so every inserted capacitor is written with the SPICE `f`
//! suffix. A bare number would be read as farads by the simulator and make a
//! 10 fF parasitic look like 10 F (issue #20).

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::{Circuit, Netlist, SpiceParser};

use crate::{NetParasitic, PexError, PexResult};

/// Suffix of the extracted node of a back-annotated net.
const PAR_SUFFIX: &str = "#par";
/// Maximum length of a netlist name, mirroring [`icstudio_netlist`].
const NAME_LIMIT: usize = 128;

/// Returns `netlist` with the parasitics of `parasitics` inserted.
///
/// The result is re-parsed from the generated SPICE text, so it is a
/// validated [`Netlist`]. The title is preserved when it can be written as a
/// SPICE title line (non-empty and not starting with `.` or `*`); otherwise
/// the parsed title is empty.
pub fn back_annotate(netlist: &Netlist, parasitics: &PexResult) -> Result<Netlist, PexError> {
    let text = annotated_text(netlist, parasitics)?;
    SpiceParser::parse(&text)
        .map_err(|error| PexError(format!("back-annotated netlist is invalid: {}", error.0)))
}

fn annotated_text(netlist: &Netlist, parasitics: &PexResult) -> Result<String, PexError> {
    let mut out = String::new();
    let title = netlist.title();
    if !title.is_empty() && !title.starts_with('.') && !title.starts_with('*') {
        out.push_str(title);
        out.push('\n');
    }
    // The top circuit is written first: the parser takes the first .subckt as
    // the top circuit.
    out.push_str(&circuit_text(
        netlist
            .circuits()
            .get(netlist.top())
            .ok_or_else(|| PexError(format!("top circuit '{}' is missing", netlist.top())))?,
        parasitics,
    )?);
    for (name, circuit) in netlist.circuits() {
        if name == netlist.top() {
            continue;
        }
        out.push_str(&circuit_text(circuit, parasitics)?);
    }
    Ok(out)
}

fn circuit_text(circuit: &Circuit, parasitics: &PexResult) -> Result<String, PexError> {
    // First non-zero parasitic entry per circuit net, in net order.
    let mut matched: BTreeMap<&str, &NetParasitic> = BTreeMap::new();
    for net in circuit.nets() {
        if let Some(entry) = parasitics
            .nets
            .iter()
            .find(|entry| entry.net == *net && !entry.is_zero())
        {
            matched.insert(net.as_str(), entry);
        }
    }
    for (net, entry) in &matched {
        if entry.resistance > 0.0 && net.len() + PAR_SUFFIX.len() > NAME_LIMIT {
            return Err(PexError(format!(
                "extracted node name '{net}{PAR_SUFFIX}' exceeds the {NAME_LIMIT}-byte netlist name limit"
            )));
        }
    }

    let mut out = String::new();
    out.push_str(&format!(".subckt {}", circuit.name()));
    for port in circuit.ports() {
        out.push(' ');
        out.push_str(port);
    }
    out.push('\n');
    if !circuit.parameters().is_empty() {
        out.push_str(".param");
        for (parameter, value) in circuit.parameters() {
            out.push_str(&format!(" {parameter}={value}"));
        }
        out.push('\n');
    }
    for instance in circuit.instances().values() {
        out.push_str(&instance.name);
        for terminal in &instance.terminals {
            out.push(' ');
            match matched.get(terminal.as_str()) {
                Some(entry) if entry.resistance > 0.0 => {
                    out.push_str(&format!("{terminal}{PAR_SUFFIX}"));
                }
                _ => out.push_str(terminal),
            }
        }
        out.push(' ');
        out.push_str(&instance.model_or_value);
        for (parameter, value) in &instance.parameters {
            out.push_str(&format!(" {parameter}={value}"));
        }
        out.push('\n');
    }

    let mut used: BTreeSet<String> = circuit.instances().keys().cloned().collect();
    // Series resistance and ground capacitance of every matched net.
    for (net, entry) in &matched {
        if entry.resistance > 0.0 {
            let name = unique_name(&mut used, format!("Rpar_{net}"));
            out.push_str(&format!(
                "{name} {net} {net}{PAR_SUFFIX} {}\n",
                number(entry.resistance)
            ));
        }
        if entry.ground_capacitance > 0.0 {
            let name = unique_name(&mut used, format!("Cgnd_{net}"));
            out.push_str(&format!(
                "{name} {} 0 {}\n",
                extracted_node(net, &matched),
                farads(entry.ground_capacitance)
            ));
        }
    }
    // One mutual capacitor per unordered pair present in this circuit.
    for (net, entry) in &matched {
        for (other, capacitance) in &entry.coupling {
            if *capacitance <= 0.0 || *net >= other.as_str() {
                continue;
            }
            if !matched.contains_key(other.as_str()) {
                continue;
            }
            let name = unique_name(&mut used, format!("Ccc_{net}_{other}"));
            out.push_str(&format!(
                "{name} {} {} {}\n",
                extracted_node(net, &matched),
                extracted_node(other, &matched),
                farads(*capacitance)
            ));
        }
    }
    out.push_str(&format!(".ends {}\n", circuit.name()));
    Ok(out)
}

/// The node a net's parasitics attach to: `<net>#par` when a series resistor
/// separates it from the original net, else the net itself.
fn extracted_node(net: &str, matched: &BTreeMap<&str, &NetParasitic>) -> String {
    match matched.get(net) {
        Some(entry) if entry.resistance > 0.0 => format!("{net}{PAR_SUFFIX}"),
        _ => net.to_string(),
    }
}

/// Inserts `base` into `used`, appending `_2`, `_3`, ... until unique.
fn unique_name(used: &mut BTreeSet<String>, base: String) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let mut counter = 2;
    loop {
        let candidate = format!("{base}_{counter}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
    }
}

/// Shortest round-trip rendering of a finite SPICE value.
fn number(value: f64) -> String {
    format!("{value}")
}

/// A capacitance in femtofarads as SPICE text in farads (`10` -> `10f`).
fn farads(femtofarads: f64) -> String {
    format!("{}f", number(femtofarads))
}
