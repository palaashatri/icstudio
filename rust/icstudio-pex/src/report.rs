//! Deterministic PEX result model and JSON rendering.
//!
//! The full report carries one entry per extracted net with its symmetric
//! coupling map, plus the aggregate totals. The bounded summary keeps the
//! totals and truncates the per-net list to [`MAX_SUMMARY_NETS`] entries,
//! dropping the coupling map in favour of its size.

use std::collections::BTreeMap;

/// Maximum per-net entries in one bounded summary.
pub const MAX_SUMMARY_NETS: usize = 16;

/// Parasitics aggregated for one extracted net.
#[derive(Debug, Clone, PartialEq)]
pub struct NetParasitic {
    /// Net name (a label, or `N$<id>` when unlabelled).
    pub net: String,
    /// Sum of the conductor-shape resistances, in ohms.
    pub resistance: f64,
    /// Sum of the conductor-shape ground capacitances, in femtofarads.
    pub ground_capacitance: f64,
    /// Mutual coupling to other nets, in femtofarads (symmetric).
    pub coupling: BTreeMap<String, f64>,
    /// Number of flattened shapes (conductors and contacts) in the net.
    pub shapes: usize,
}

impl NetParasitic {
    /// Whether the net carries no resistance, no capacitance, and no coupling.
    pub fn is_zero(&self) -> bool {
        self.resistance == 0.0
            && self.ground_capacitance == 0.0
            && self
                .coupling
                .values()
                .all(|capacitance| *capacitance == 0.0)
    }

    fn coupling_count(&self) -> usize {
        self.coupling.len()
    }

    fn to_json(&self) -> String {
        let coupling = self
            .coupling
            .iter()
            .map(|(net, capacitance)| format!("\"{}\":{}", escape(net), number(*capacitance)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"net\":\"{}\",\"resistance\":{},\"groundCapacitance\":{},\
\"couplingCount\":{},\"coupling\":{{{coupling}}},\"shapes\":{}}}",
            escape(&self.net),
            number(self.resistance),
            number(self.ground_capacitance),
            self.coupling_count(),
            self.shapes
        )
    }

    fn summary_json(&self) -> String {
        format!(
            "{{\"net\":\"{}\",\"resistance\":{},\"groundCapacitance\":{},\"couplingCount\":{}}}",
            escape(&self.net),
            number(self.resistance),
            number(self.ground_capacitance),
            self.coupling_count()
        )
    }
}

/// Everything the extractor produced from one layout.
#[derive(Debug, Clone, PartialEq)]
pub struct PexResult {
    /// Layout library name.
    pub layout: String,
    /// Nets in deterministic extraction order.
    pub nets: Vec<NetParasitic>,
    /// Label conflicts that make net naming ambiguous.
    pub conflicts: Vec<String>,
}

impl PexResult {
    /// Sum of every net resistance, in ohms.
    pub fn total_resistance(&self) -> f64 {
        self.nets.iter().map(|net| net.resistance).sum()
    }

    /// Sum of every net ground capacitance, in femtofarads.
    pub fn total_ground_capacitance(&self) -> f64 {
        self.nets.iter().map(|net| net.ground_capacitance).sum()
    }

    /// Sum of every mutual coupling, counting each unordered pair once.
    ///
    /// Coupling is listed under both nets, so an entry is counted only when
    /// the net name ordering is ascending. Exact when net names are distinct,
    /// which holds unless labels conflict (reported in `conflicts`).
    pub fn total_coupling(&self) -> f64 {
        let mut total = 0.0;
        for net in &self.nets {
            for (other, capacitance) in &net.coupling {
                if net.net.as_str() < other.as_str() {
                    total += capacitance;
                }
            }
        }
        total
    }

    /// Full report JSON, stable key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"layout\":\"{}\",\"nets\":{},\"totalResistance\":{},\
\"totalGroundCapacitance\":{},\"totalCoupling\":{},\"perNet\":[{}],\"conflicts\":[{}]}}",
            escape(&self.layout),
            self.nets.len(),
            number(self.total_resistance()),
            number(self.total_ground_capacitance()),
            number(self.total_coupling()),
            self.nets
                .iter()
                .map(NetParasitic::to_json)
                .collect::<Vec<_>>()
                .join(","),
            self.conflicts
                .iter()
                .map(|conflict| format!("\"{}\"", escape(conflict)))
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    /// Bounded summary JSON: totals plus the first [`MAX_SUMMARY_NETS`] nets.
    pub fn summary_json(&self) -> String {
        self.summary_json_with(MAX_SUMMARY_NETS)
    }

    /// Bounded summary JSON with an explicit per-net cap.
    pub fn summary_json_with(&self, maximum: usize) -> String {
        format!(
            "{{\"layout\":\"{}\",\"nets\":{},\"totalResistance\":{},\
\"totalGroundCapacitance\":{},\"totalCoupling\":{},\"perNet\":[{}]}}",
            escape(&self.layout),
            self.nets.len(),
            number(self.total_resistance()),
            number(self.total_ground_capacitance()),
            number(self.total_coupling()),
            self.nets
                .iter()
                .take(maximum)
                .map(NetParasitic::summary_json)
                .collect::<Vec<_>>()
                .join(",")
        )
    }
}

/// Shortest round-trip rendering of a finite JSON number.
fn number(value: f64) -> String {
    format!("{value}")
}

/// Escapes a value for inclusion inside a JSON string literal.
fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            c if is_iso_control(c) => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output
}

/// `Character.isISOControl`: C0 0x00-0x1F + C1 0x7F-0x9F.
fn is_iso_control(character: char) -> bool {
    let value = character as u32;
    value < 0x20 || (0x7f..=0x9f).contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(name: &str, resistance: f64, ground: f64, coupling: &[(&str, f64)]) -> NetParasitic {
        NetParasitic {
            net: name.to_string(),
            resistance,
            ground_capacitance: ground,
            coupling: coupling
                .iter()
                .map(|(other, value)| (other.to_string(), *value))
                .collect(),
            shapes: 1,
        }
    }

    #[test]
    fn totals_count_mutual_coupling_once() {
        let result = PexResult {
            layout: "demo".to_string(),
            nets: vec![
                net("A", 1.0, 10.0, &[("B", 3.0)]),
                net("B", 0.5, 4.0, &[("A", 3.0)]),
            ],
            conflicts: Vec::new(),
        };
        assert_eq!(result.total_resistance(), 1.5);
        assert_eq!(result.total_ground_capacitance(), 14.0);
        assert_eq!(result.total_coupling(), 3.0);
    }

    #[test]
    fn summary_truncates_per_net_entries() {
        let nets = (0..20)
            .map(|index| net(&format!("N{index}"), 1.0, 1.0, &[]))
            .collect();
        let result = PexResult {
            layout: "many".to_string(),
            nets,
            conflicts: Vec::new(),
        };
        let summary = result.summary_json();
        assert!(summary.contains("\"nets\":20"));
        assert!(summary.contains("\"perNet\":["));
        assert_eq!(summary.matches("\"couplingCount\"").count(), 16);
        let full = result.to_json();
        assert_eq!(full.matches("\"couplingCount\"").count(), 20);
    }

    #[test]
    fn zero_parasitic_nets_are_recognised() {
        assert!(net("A", 0.0, 0.0, &[]).is_zero());
        assert!(!net("A", 0.0, 1.0, &[]).is_zero());
        assert!(!net("A", 0.0, 0.0, &[("B", 1.0)]).is_zero());
    }
}
