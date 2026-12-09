//! The netlist side of the comparison: the top circuit of a structural
//! [`Netlist`] rendered as devices with terminal net names, model names, and
//! W/L parameters.
//!
//! Voltage sources and subcircuit instances are not physical devices: sources
//! are stimuli and subcircuits must already be flattened by the netlister, so
//! both are skipped. Resistors and capacitors keep their two terminals and
//! their value, parsed with the SPICE SI rules ([`parse_si`]). MOSFET
//! parameters are read case-insensitively as SPICE SI values.

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, Netlist};

use crate::LvsError;

/// One netlist device in the comparison graph.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedDevice {
    /// Instance name from the netlist.
    pub name: String,
    pub kind: DeviceKind,
    /// Model name (MOSFET) or value text (R/C).
    pub model: String,
    /// Terminal net names in SPICE order.
    pub terminals: Vec<String>,
    /// Channel width in meters, when `w` is given.
    pub width: Option<f64>,
    /// Channel length in meters, when `l` is given.
    pub length: Option<f64>,
    /// Two-terminal value in SI units (ohms for R, farads for C), parsed from
    /// the SPICE value text with [`parse_si`]; `None` for MOSFETs or when the
    /// text is not a SPICE value.
    pub value: Option<f64>,
}

impl ExpectedDevice {
    /// One compact JSON object.
    pub fn to_json(&self) -> String {
        let terminals = self
            .terminals
            .iter()
            .map(|net| format!("\"{}\"", crate::report::escape(net)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"name\":\"{}\",\"kind\":\"{}\",\"model\":\"{}\",\"w\":{},\"l\":{},\"value\":{},\"terminals\":[{terminals}]}}",
            crate::report::escape(&self.name),
            self.kind.canonical_name(),
            crate::report::escape(&self.model),
            optional_number(self.width),
            optional_number(self.length),
            optional_number(self.value)
        )
    }
}

fn optional_number(value: Option<f64>) -> String {
    match value {
        Some(number) => format!("{number}"),
        None => "null".to_string(),
    }
}

/// The netlist comparison graph of one circuit.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectedGraph {
    /// Top circuit name.
    pub circuit: String,
    /// Top circuit ports, in declaration order.
    pub ports: Vec<String>,
    /// Every net referenced by the circuit, sorted.
    pub nets: Vec<String>,
    /// Comparable devices in instance-name order.
    pub devices: Vec<ExpectedDevice>,
}

impl ExpectedGraph {
    /// Builds the comparison graph of the netlist's top circuit.
    pub fn from_netlist(netlist: &Netlist) -> Result<Self, LvsError> {
        let circuit = netlist.circuits().get(netlist.top()).ok_or_else(|| {
            LvsError(format!(
                "netlist top circuit '{}' does not exist",
                netlist.top()
            ))
        })?;
        let mut devices = Vec::new();
        for instance in circuit.instances().values() {
            match instance.kind {
                DeviceKind::Mosfet => {
                    if instance.terminals.len() != 4 {
                        return Err(LvsError(format!(
                            "MOSFET '{}' has {} terminals; expected drain gate source bulk",
                            instance.name,
                            instance.terminals.len()
                        )));
                    }
                    devices.push(ExpectedDevice {
                        name: instance.name.clone(),
                        kind: instance.kind,
                        model: instance.model_or_value.clone(),
                        terminals: instance.terminals.clone(),
                        width: parameter_meters(&instance.parameters, "w"),
                        length: parameter_meters(&instance.parameters, "l"),
                        value: None,
                    });
                }
                DeviceKind::Resistor | DeviceKind::Capacitor => {
                    if instance.terminals.len() != 2 {
                        return Err(LvsError(format!(
                            "{} '{}' has {} terminals; expected 2",
                            instance.kind.canonical_name(),
                            instance.name,
                            instance.terminals.len()
                        )));
                    }
                    devices.push(ExpectedDevice {
                        name: instance.name.clone(),
                        kind: instance.kind,
                        model: instance.model_or_value.clone(),
                        terminals: instance.terminals.clone(),
                        width: None,
                        length: None,
                        value: parse_si(&instance.model_or_value),
                    });
                }
                DeviceKind::VoltageSource | DeviceKind::Subcircuit => {}
            }
        }
        Ok(ExpectedGraph {
            circuit: circuit.name().to_string(),
            ports: circuit.ports().to_vec(),
            nets: circuit.nets().iter().cloned().collect(),
            devices,
        })
    }
}

/// A parameter value in meters, read case-insensitively.
fn parameter_meters(parameters: &BTreeMap<String, String>, name: &str) -> Option<f64> {
    parameters
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| parse_si(value))
}

/// Parses a SPICE-style SI literal: a decimal number with an optional
/// case-insensitive suffix (`f`, `p`, `n`, `u`, `m`, `k`, `meg`, `g`, `t`).
///
/// Returns `None` for malformed text or a non-finite result.
pub fn parse_si(text: &str) -> Option<f64> {
    let lower = text.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // Try every split so `1e-9` stays an exponent while `1u` is a suffix.
    for split in (1..=lower.len()).rev() {
        let (number, suffix) = lower.split_at(split);
        let Ok(value) = number.parse::<f64>() else {
            continue;
        };
        let scale = match suffix {
            "" => 1.0,
            "f" => 1e-15,
            "p" => 1e-12,
            "n" => 1e-9,
            "u" => 1e-6,
            "m" => 1e-3,
            "k" => 1e3,
            "meg" => 1e6,
            "g" => 1e9,
            "t" => 1e12,
            _ => continue,
        };
        let result = value * scale;
        return result.is_finite().then_some(result);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn si_literals_parse_with_spice_suffixes() {
        assert_eq!(parse_si("1"), Some(1.0));
        assert_eq!(parse_si("10n"), Some(10e-9));
        assert_eq!(parse_si("0.1u"), Some(0.1e-6));
        assert_eq!(parse_si("2MEG"), Some(2e6));
        assert_eq!(parse_si("1e-9"), Some(1e-9));
        assert_eq!(parse_si("1.5e3"), Some(1500.0));
        assert_eq!(parse_si("nope"), None);
        assert_eq!(parse_si("1x"), None);
        assert_eq!(parse_si(""), None);
    }
}
