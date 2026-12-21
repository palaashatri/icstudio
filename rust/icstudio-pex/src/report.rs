//! Deterministic PEX result model and JSON rendering.
//!
//! The full report carries one entry per extracted net with its symmetric
//! coupling map, plus the aggregate totals. The bounded summary keeps the
//! totals and truncates the per-net list to [`MAX_SUMMARY_NETS`] entries,
//! dropping the coupling map in favour of its size.

use std::collections::BTreeMap;

use icstudio_platform::json::{JsonValue, parse};

use crate::PexError;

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

    /// Inverse of the per-net object written by [`PexResult::to_json`].
    ///
    /// Every field is required; unknown fields are ignored so newer writers can
    /// add data without breaking older readers.
    pub fn from_json(value: &JsonValue) -> Result<Self, PexError> {
        let net = string_field(value, "net", "PEX net")?.to_string();
        let resistance = finite_field(value, "resistance", "PEX net")?;
        let ground_capacitance = finite_field(value, "groundCapacitance", "PEX net")?;
        let declared_coupling = count_field(value, "couplingCount", "PEX net")?;
        let coupling = f64_map_field(value, "coupling", &net)?;
        if declared_coupling != coupling.len() {
            return Err(PexError(format!(
                "PEX net '{net}' 'couplingCount' ({declared_coupling}) does not match 'coupling' length ({})",
                coupling.len()
            )));
        }
        let shapes = count_field(value, "shapes", "PEX net")?;
        Ok(NetParasitic {
            net,
            resistance,
            ground_capacitance,
            coupling,
            shapes,
        })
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

/// Type alias matching the persisted PEX report naming convention.
pub type PexReport = PexResult;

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

    /// Parses the canonical JSON written by [`PexResult::to_json`].
    ///
    /// This is the public reader for persisted reports
    /// (`<project>/.icstudio/pex/<runId>/report.json`). Entries keep their
    /// stored order and unknown fields are ignored so newer writers can add
    /// data without breaking older readers.
    pub fn from_json(text: &str) -> Result<Self, PexError> {
        let value = parse(text)
            .map_err(|error| PexError(format!("invalid PEX report JSON: {}", error.0)))?;
        if !matches!(value, JsonValue::Object(_)) {
            return Err(PexError("PEX report JSON must be an object".to_string()));
        }
        let layout = string_field(&value, "layout", "PEX report")?.to_string();
        let declared_nets = count_field(&value, "nets", "PEX report")?;
        let _ = finite_field(&value, "totalResistance", "PEX report")?;
        let _ = finite_field(&value, "totalGroundCapacitance", "PEX report")?;
        let _ = finite_field(&value, "totalCoupling", "PEX report")?;
        let nets = value
            .get("perNet")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| PexError("PEX report is missing 'perNet'".to_string()))?
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                NetParasitic::from_json(entry)
                    .map_err(|error| PexError(format!("perNet {index}: {}", error.0)))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if declared_nets != nets.len() {
            return Err(PexError(format!(
                "PEX report 'nets' count ({declared_nets}) does not match 'perNet' length ({})",
                nets.len()
            )));
        }
        let conflicts = value
            .get("conflicts")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| PexError("PEX report is missing 'conflicts'".to_string()))?
            .iter()
            .enumerate()
            .map(|(index, item)| {
                item.as_str().map(str::to_string).ok_or_else(|| {
                    PexError(format!("PEX report conflict {index} must be a string"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(PexResult {
            layout,
            nets,
            conflicts,
        })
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

fn string_field<'a>(value: &'a JsonValue, key: &str, context: &str) -> Result<&'a str, PexError> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| PexError(format!("{context} is missing string field '{key}'")))
}

fn count_field(value: &JsonValue, key: &str, context: &str) -> Result<usize, PexError> {
    let count = value
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| PexError(format!("{context} is missing integer field '{key}'")))?;
    usize::try_from(count)
        .map_err(|_| PexError(format!("{context} field '{key}' is negative: {count}")))
}

fn finite_field(value: &JsonValue, key: &str, context: &str) -> Result<f64, PexError> {
    let number = value
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| PexError(format!("{context} is missing numeric field '{key}'")))?;
    if !number.is_finite() {
        return Err(PexError(format!(
            "{context} field '{key}' must be finite: {number}"
        )));
    }
    Ok(number)
}

fn f64_map_field(
    value: &JsonValue,
    key: &str,
    net_name: &str,
) -> Result<BTreeMap<String, f64>, PexError> {
    let JsonValue::Object(object) = value.get(key).ok_or_else(|| {
        PexError(format!(
            "PEX net '{net_name}' is missing object field '{key}'"
        ))
    })?
    else {
        return Err(PexError(format!(
            "PEX net '{net_name}' field '{key}' must be an object"
        )));
    };
    let mut map = BTreeMap::new();
    for (entry_key, entry_value) in object.iter() {
        let Some(number) = entry_value.as_f64() else {
            return Err(PexError(format!(
                "PEX net '{net_name}' coupling entry '{entry_key}' must be numeric"
            )));
        };
        if !number.is_finite() {
            return Err(PexError(format!(
                "PEX net '{net_name}' coupling entry '{entry_key}' must be finite"
            )));
        }
        map.insert(entry_key.to_string(), number);
    }
    Ok(map)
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

    #[test]
    fn pex_report_json_round_trip_preserves_all_fields() {
        let report: PexReport = PexResult {
            layout: "ring\"osc\\top\t1".to_string(),
            nets: vec![
                NetParasitic {
                    net: "in\n0".to_string(),
                    resistance: 1.25,
                    ground_capacitance: 4.5,
                    coupling: BTreeMap::from([
                        ("N$1".to_string(), 0.75),
                        ("out\"1".to_string(), 2.125),
                    ]),
                    shapes: 4,
                },
                NetParasitic {
                    net: "out\"1".to_string(),
                    resistance: 0.5,
                    ground_capacitance: 1.0,
                    coupling: BTreeMap::from([("in\n0".to_string(), 2.125)]),
                    shapes: 2,
                },
                NetParasitic {
                    net: "N$1".to_string(),
                    resistance: 0.0,
                    ground_capacitance: 0.25,
                    coupling: BTreeMap::from([("in\n0".to_string(), 0.75)]),
                    shapes: 1,
                },
            ],
            conflicts: vec!["conflicting labels \"A\"\u{001f} and B".to_string()],
        };
        let json = report.to_json();
        let decoded = PexReport::from_json(&json).expect("valid PEX report round-trips");
        assert_eq!(decoded, report);
        assert_eq!(decoded.to_json(), json);
        assert!((decoded.total_coupling() - 2.875).abs() < 1e-12);
    }

    #[test]
    fn pex_report_from_json_ignores_unknown_fields() {
        let json = r#"{
            "layout": "inv",
            "nets": 1,
            "totalResistance": 1.5,
            "totalGroundCapacitance": 3.0,
            "totalCoupling": 0.0,
            "perNet": [{
                "net": "A",
                "resistance": 1.5,
                "groundCapacitance": 3.0,
                "couplingCount": 0,
                "coupling": {},
                "shapes": 2,
                "futureNetMeta": "ignored"
            }],
            "conflicts": [],
            "futureVersion": 2
        }"#;
        let parsed = PexResult::from_json(json).expect("unknown fields ignored");
        assert_eq!(parsed.layout, "inv");
        assert_eq!(parsed.nets.len(), 1);
        assert_eq!(parsed.nets[0].shapes, 2);
    }

    #[test]
    fn pex_report_from_json_rejects_malformed_and_inconsistent_inputs() {
        assert!(PexResult::from_json("{bad").is_err());
        assert!(PexResult::from_json("123").is_err());

        let missing_per_net = r#"{"layout":"a","nets":0,"totalResistance":0.0,"totalGroundCapacitance":0.0,"totalCoupling":0.0,"conflicts":[]}"#;
        let err = PexResult::from_json(missing_per_net).unwrap_err();
        assert!(err.0.contains("perNet"), "{err}");

        let mismatched_nets = r#"{"layout":"a","nets":2,"totalResistance":0.0,"totalGroundCapacitance":0.0,"totalCoupling":0.0,"perNet":[],"conflicts":[]}"#;
        let err = PexResult::from_json(mismatched_nets).unwrap_err();
        assert!(err.0.contains("nets"), "{err}");

        let mismatched_coupling = r#"{"layout":"a","nets":1,"totalResistance":0.0,"totalGroundCapacitance":0.0,"totalCoupling":0.0,"perNet":[{"net":"A","resistance":0.0,"groundCapacitance":0.0,"couplingCount":1,"coupling":{},"shapes":1}],"conflicts":[]}"#;
        let err = PexResult::from_json(mismatched_coupling).unwrap_err();
        assert!(err.0.contains("couplingCount"), "{err}");

        let bad_conflict = r#"{"layout":"a","nets":0,"totalResistance":0.0,"totalGroundCapacitance":0.0,"totalCoupling":0.0,"perNet":[],"conflicts":[42]}"#;
        let err = PexResult::from_json(bad_conflict).unwrap_err();
        assert!(err.0.contains("conflict 0"), "{err}");

        let overflow_float = r#"{"layout":"a","nets":0,"totalResistance":1e999,"totalGroundCapacitance":0.0,"totalCoupling":0.0,"perNet":[],"conflicts":[]}"#;
        let err = PexResult::from_json(overflow_float).unwrap_err();
        assert!(err.0.contains("finite"), "{err}");
    }
}
