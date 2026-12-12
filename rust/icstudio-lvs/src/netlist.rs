//! The netlist side of the comparison: the top circuit of a structural
//! [`Netlist`] rendered as devices with terminal net names, model names, and
//! W/L parameters.
//!
//! Voltage sources and subcircuit instances are not physical devices: sources
//! are stimuli and subcircuits must already be flattened by the netlister, so
//! both are skipped. Diodes are excluded as well, but for a stronger reason
//! than the sources:
//!
//! * The netlist side *can* represent diode polarity: a SPICE diode's
//!   terminals are in SPICE order, index 0 = anode and index 1 = cathode,
//!   with the model name in `model_or_value` (not a value to parse).
//! * The layout side cannot. The deck grammar has no diode (or p-/n-type
//!   diffusion) role, `TerminalRole` has no anode/cathode, and extraction
//!   recognises only MOSFETs, resistors, and capacitors, so no extracted
//!   `DeviceKind::Diode` is ever produced for an expected diode to pair
//!   with (the matcher only pairs equal kinds). Including diodes would
//!   report `missing_device` for every layout, however good the diode
//!   geometry, and routing them through the symmetric resistor/capacitor
//!   alignment would be worse: a reversed diode would silently pass,
//!   because anode/cathode are not interchangeable.
//!
//! Diode comparison is therefore deferred until layout extraction can
//! assign anode/cathode from junction geometry: which material is p-type
//! determines polarity, not coordinate order (the MOSFET drain/source
//! assignment by coordinate is rotation-variant and survives only because
//! that matching accepts the swap). That future work must also make the
//! net signatures role-aware (they are currently kind plus other-terminal
//! nets, blind to which end is the anode) and decide model-name
//! comparison, which no device kind performs today: matching compares
//! only W/L and R/C values. Until then an LVS `matched` result covers
//! only the recognised MOSFET/resistor/capacitor subset, and neither
//! [`ExpectedGraph`] nor the LVS report carries an excluded-device count
//! or flag to make the omission visible there; the exclusion is
//! observable only indirectly, through the device counts. Resistors and
//! capacitors keep their two terminals and their value, parsed with the
//! SPICE SI rules
//! ([`parse_si`]). MOSFET parameters are read case-insensitively as SPICE
//! SI values.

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
    /// Channel width in meters, when `w` is given and parses.
    pub width: Option<f64>,
    /// Channel length in meters, when `l` is given and parses.
    pub length: Option<f64>,
    /// True when a `w` parameter is present but is not a SPICE value. A
    /// missing `w` is not an error; an unparseable one is a mismatch.
    pub width_unparseable: bool,
    /// True when an `l` parameter is present but is not a SPICE value.
    pub length_unparseable: bool,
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
                    let (width, width_unparseable) = parameter_meters(&instance.parameters, "w");
                    let (length, length_unparseable) = parameter_meters(&instance.parameters, "l");
                    devices.push(ExpectedDevice {
                        name: instance.name.clone(),
                        kind: instance.kind,
                        model: instance.model_or_value.clone(),
                        terminals: instance.terminals.clone(),
                        width,
                        length,
                        width_unparseable,
                        length_unparseable,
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
                        width_unparseable: false,
                        length_unparseable: false,
                        value: parse_si(&instance.model_or_value),
                    });
                }
                // Sources are stimuli and subcircuits must be flattened
                // already.
                DeviceKind::VoltageSource | DeviceKind::CurrentSource | DeviceKind::Subcircuit => {}
                // Diodes are excluded deliberately (see the module doc):
                // the netlist side can represent (anode, cathode) order,
                // but layout extraction produces no diode devices to pair
                // with them, and the symmetric R/C alignment must never
                // be reused for a polarity-sensitive device.
                DeviceKind::Diode => {}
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
///
/// Returns `(value, unparseable)`: the second flag is true when the parameter
/// is present but is not a SPICE value, which the matcher reports as a
/// mismatch rather than silently skipping the comparison.
fn parameter_meters(parameters: &BTreeMap<String, String>, name: &str) -> (Option<f64>, bool) {
    match parameters
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
    {
        Some((_, value)) => match parse_si(value) {
            Some(parsed) => (Some(parsed), false),
            None => (None, true),
        },
        None => (None, false),
    }
}

/// Parses a SPICE-style SI literal: a decimal number with an optional
/// case-insensitive suffix. The first suffix letter selects the scale (`t`
/// 1e12, `g` 1e9, `meg` 1e6, `k` 1e3, `m` 1e-3, `u` 1e-6, `n` 1e-9, `p`
/// 1e-12, `f` 1e-15, `a` 1e-18, `mil` 25.4e-6); remaining letters are unit
/// suffixes and are ignored, so `2um`, `150nm` and `1.8V` parse. This mirrors
/// `icstudio_spice::netlist::parse_spice_value` so a value accepted by the
/// simulator is never silently rejected by LVS.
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
        let scale = if suffix.is_empty() {
            1.0
        } else if suffix.starts_with("meg") {
            1e6
        } else if suffix.starts_with("mil") {
            25.4e-6
        } else {
            match suffix.chars().next().unwrap() {
                't' => 1e12,
                'g' => 1e9,
                'k' => 1e3,
                'm' => 1e-3,
                'u' => 1e-6,
                'n' => 1e-9,
                'p' => 1e-12,
                'f' => 1e-15,
                'a' => 1e-18,
                // Unit letters (`V`, `Hz`, `ohm`, ...) carry no scale.
                'v' | 'h' | 'z' | 'o' | 's' | 'w' => 1.0,
                // An unknown letter is a typo, not a unit.
                _ => continue,
            }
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
        assert_eq!(parse_si(""), None);
    }

    #[test]
    fn diode_is_excluded_from_the_expected_graph() {
        // Deferred polarity-sensitive matching (see the module doc): a
        // diode never enters the expected graph, while a resistor on the
        // same nets still does.
        let text = "t\n.subckt top out 0\nD1 out 0 dmod\nR1 out 0 1k\n.ends top\n";
        let netlist = icstudio_netlist::SpiceParser::parse(text).unwrap();
        let graph = ExpectedGraph::from_netlist(&netlist).unwrap();
        let names: Vec<&str> = graph
            .devices
            .iter()
            .map(|device| device.name.as_str())
            .collect();
        assert_eq!(names, ["R1"]);
        assert_eq!(graph.devices[0].kind, DeviceKind::Resistor);
    }

    #[test]
    fn si_literals_accept_units_like_the_spice_engine() {
        // The SPICE engine accepts these; LVS must agree instead of
        // silently dropping the parameter (issue #19).
        assert_eq!(parse_si("2um"), Some(2e-6));
        let nm = parse_si("150nm").expect("150nm parses");
        assert!((nm - 150e-9).abs() < 1e-20, "150nm = {nm}");
        assert_eq!(parse_si("1.8V"), Some(1.8));
        assert_eq!(parse_si("10kohm"), Some(10e3));
        assert_eq!(parse_si("1x"), None);
    }
}
