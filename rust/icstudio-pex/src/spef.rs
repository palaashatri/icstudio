//! SPEF (IEEE 1481) output of extracted parasitics.
//!
//! The extraction is lumped per net, so each `*D_NET` holds at most one series
//! resistor between `<net>:1` and `<net>:2`, its ground capacitance and its
//! coupling capacitors. A label repeated on disconnected pieces gets a `#n`
//! suffix on the later ones. There is no `*CONN` section: the extractor does not
//! know which instance pins a net reaches. The date is left empty so the same
//! extraction always writes the same bytes.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::{NetParasitic, PexResult};

/// Renders `result` as a SPEF document. Nets without parasitics are omitted.
pub fn to_spef(result: &PexResult) -> String {
    let design = result.layout.replace(['"', '\n', '\r'], "_");
    let mut out = format!(
        "*SPEF \"IEEE 1481-1999\"\n*DESIGN \"{design}\"\n*DATE \"\"\n*VENDOR \"ICStudio\"\n\
         *PROGRAM \"icstudio-pex\"\n*VERSION \"1\"\n*DESIGN_FLOW \"\"\n*DIVIDER /\n\
         *DELIMITER :\n*BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 OHM\n\
         *L_UNIT 1 HENRY\n"
    );
    let mut written = BTreeSet::new();
    for net in result.nets.iter().filter(|net| !net.is_zero()) {
        // Disconnected pieces can carry one label; SPEF needs a name each.
        let mut unique = net.net.clone();
        let mut piece = 1;
        while !written.insert(unique.clone()) {
            piece += 1;
            unique = format!("{}#{piece}", net.net);
        }
        let name = escape(&unique);
        if piece > 1 {
            let _ = write!(
                out,
                "\n// {name} is another piece labelled {}",
                escape(&net.net)
            );
        }
        let total = net.ground_capacitance + net.coupling.values().sum::<f64>();
        let _ = write!(out, "\n*D_NET {name} {total}\n");
        let node = cap_node(&name, net);
        let mut index = 0;
        if total > 0.0 {
            out.push_str("*CAP\n");
        }
        if net.ground_capacitance > 0.0 {
            index += 1;
            let _ = writeln!(out, "{index} {node} {}", net.ground_capacitance);
        }
        for (other, &capacitance) in &net.coupling {
            if capacitance <= 0.0 {
                continue;
            }
            let far = match result.nets.iter().find(|entry| entry.net == *other) {
                Some(entry) => cap_node(&escape(&entry.net), entry),
                None => format!("{}:1", escape(other)),
            };
            index += 1;
            let _ = writeln!(out, "{index} {node} {far} {capacitance}");
        }
        if net.resistance > 0.0 {
            let _ = write!(out, "*RES\n1 {name}:1 {name}:2 {}\n", net.resistance);
        }
        out.push_str("*END\n");
    }
    out
}

/// The node a net's capacitors hang on: behind the resistor when there is one.
fn cap_node(name: &str, net: &NetParasitic) -> String {
    let index = if net.resistance > 0.0 { 2 } else { 1 };
    format!("{name}:{index}")
}

/// SPEF names keep letters, digits, `_`, the declared hierarchy divider `/`
/// and a trailing `[n]` bus index; everything else is escaped.
fn escape(name: &str) -> String {
    let bus = name
        .strip_suffix(']')
        .and_then(|head| head.rsplit_once('['))
        .filter(|(_, bit)| !bit.is_empty() && bit.bytes().all(|b| b.is_ascii_digit()));
    if let Some((head, bit)) = bus {
        return format!("{}[{bit}]", escape(head));
    }
    let mut out = String::with_capacity(name.len());
    for character in name.chars() {
        if !(character.is_ascii_alphanumeric() || character == '_' || character == '/') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn net(name: &str, resistance: f64, ground: f64, other: Option<(&str, f64)>) -> NetParasitic {
        NetParasitic {
            net: name.to_string(),
            resistance,
            ground_capacitance: ground,
            coupling: other
                .map(|(net, value)| (net.to_string(), value))
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
            shapes: 1,
        }
    }

    #[test]
    fn writes_lumped_nets_with_coupling_on_both_sides() {
        let result = PexResult {
            layout: "TOP".to_string(),
            nets: vec![
                net("IN", 2.5, 1.0, Some(("N$1", 0.5))),
                net("N$1", 0.0, 3.0, Some(("IN", 0.5))),
                net("EMPTY", 0.0, 0.0, None),
            ],
            conflicts: Vec::new(),
        };
        let spef = to_spef(&result);
        assert!(spef.starts_with("*SPEF \"IEEE 1481-1999\"\n*DESIGN \"TOP\"\n"));
        let body = &spef[spef.find("\n*D_NET").unwrap()..];
        assert_eq!(
            body,
            "\n*D_NET IN 1.5\n*CAP\n1 IN:2 1\n2 IN:2 N\\$1:1 0.5\n*RES\n1 IN:1 IN:2 2.5\n*END\n\
             \n*D_NET N\\$1 3.5\n*CAP\n1 N\\$1:1 3\n2 N\\$1:1 IN:2 0.5\n*END\n"
        );
    }

    #[test]
    fn bus_names_repeated_labels_and_resistance_only_nets() {
        let result = PexResult {
            layout: "TOP".to_string(),
            nets: vec![
                net("x1/d[3]", 0.0, 1.0, None),
                net("VDD", 1.0, 0.0, None),
                net("VDD", 0.0, 2.0, None),
            ],
            conflicts: Vec::new(),
        };
        let spef = to_spef(&result);
        let body = &spef[spef.find("\n*D_NET").unwrap()..];
        assert_eq!(
            body,
            "\n*D_NET x1/d[3] 1\n*CAP\n1 x1/d[3]:1 1\n*END\n\
             \n*D_NET VDD 0\n*RES\n1 VDD:1 VDD:2 1\n*END\n\
             \n// VDD\\#2 is another piece labelled VDD\n\
             *D_NET VDD\\#2 2\n*CAP\n1 VDD\\#2:1 2\n*END\n"
        );
    }
}
