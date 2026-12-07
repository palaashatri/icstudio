//! Front end from the structural SPICE IR into the simulator circuit.
//!
//! This closes the M2 loop `schematic -> netlist -> simulation`: a netlist that
//! the schematic netlister produced is bound to device models and becomes a
//! solvable [`Circuit`]. Values use SPICE scale suffixes; models are looked up
//! by the name in the netlist, so nothing is silently defaulted.

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, Instance, Netlist};

use crate::{Circuit, DiodeModel, MosfetModel, SimError};

/// Parses a SPICE numeric literal with an optional scale suffix.
///
/// Supported suffixes (case-insensitive, trailing unit letters ignored):
/// `t` 1e12, `g` 1e9, `meg` 1e6, `k` 1e3, `m` 1e-3, `u` 1e-6, `n` 1e-9,
/// `p` 1e-12, `f` 1e-15.
pub fn parse_spice_value(text: &str) -> Result<f64, SimError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(SimError("empty SPICE value".to_string()));
    }
    let mut split = text.len();
    while split > 0 {
        if let Ok(number) = text[..split].parse::<f64>() {
            let suffix = text[split..].to_ascii_lowercase();
            let scale = if suffix.is_empty() {
                1.0
            } else if suffix.starts_with("meg") {
                1e6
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
                    _ => {
                        return Err(SimError(format!(
                            "unsupported SPICE value suffix in '{text}'"
                        )));
                    }
                }
            };
            return Ok(number * scale);
        }
        split -= 1;
        while split > 0 && !text.is_char_boundary(split) {
            split -= 1;
        }
    }
    Err(SimError(format!("invalid SPICE value '{text}'")))
}

/// Binds a validated structural netlist to device models and builds a solvable circuit.
///
/// The netlist's top circuit must contain only primitive instances (flatten it
/// first with the schematic netlister); `X` instances are rejected.
pub fn from_netlist(
    netlist: &Netlist,
    mosfet_models: &BTreeMap<String, MosfetModel>,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<Circuit, SimError> {
    netlist
        .validate()
        .map_err(|error| SimError(error.to_string()))?;
    let top = netlist
        .circuits()
        .get(netlist.top())
        .ok_or_else(|| SimError(format!("top circuit '{}' does not exist", netlist.top())))?;
    let mut circuit = Circuit::new();
    for instance in top.instances().values() {
        bind_instance(&mut circuit, instance, mosfet_models, diode_models)?;
    }
    Ok(circuit)
}

fn bind_instance(
    circuit: &mut Circuit,
    instance: &Instance,
    mosfet_models: &BTreeMap<String, MosfetModel>,
    _diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<(), SimError> {
    let mut terminal = |index: usize| -> Result<usize, SimError> {
        instance
            .terminals
            .get(index)
            .map(|name| circuit_node(circuit, name))
            .ok_or_else(|| {
                SimError(format!(
                    "instance '{}' is missing terminal {index}",
                    instance.name
                ))
            })
    };
    match instance.kind {
        DeviceKind::Resistor => {
            let (a, b) = (terminal(0)?, terminal(1)?);
            let value = parse_spice_value(&instance.model_or_value)?;
            circuit.resistor(&instance.name, a, b, value);
        }
        DeviceKind::Capacitor => {
            let (a, b) = (terminal(0)?, terminal(1)?);
            let value = parse_spice_value(&instance.model_or_value)?;
            circuit.capacitor(&instance.name, a, b, value);
        }
        DeviceKind::VoltageSource => {
            let (positive, negative) = (terminal(0)?, terminal(1)?);
            let value = parse_spice_value(&instance.model_or_value)?;
            circuit.voltage_source(&instance.name, positive, negative, value);
        }
        DeviceKind::Mosfet => {
            let (drain, gate, source, bulk) =
                (terminal(0)?, terminal(1)?, terminal(2)?, terminal(3)?);
            let model = mosfet_models.get(&instance.model_or_value).ok_or_else(|| {
                SimError(format!(
                    "unknown MOSFET model '{}' for instance '{}'",
                    instance.model_or_value, instance.name
                ))
            })?;
            let width = parameter(instance, "w", 1.0)?;
            let length = parameter(instance, "l", 1.0)?;
            circuit.mosfet(
                &instance.name,
                drain,
                gate,
                source,
                bulk,
                width,
                length,
                *model,
            );
        }
        DeviceKind::Subcircuit => {
            return Err(SimError(format!(
                "instance '{}' is a subcircuit; flatten the netlist before simulation",
                instance.name
            )));
        }
    }
    Ok(())
}

fn circuit_node(circuit: &mut Circuit, name: &str) -> usize {
    circuit.node(name)
}

fn parameter(instance: &Instance, name: &str, default: f64) -> Result<f64, SimError> {
    match instance.parameters.get(name) {
        Some(value) => parse_spice_value(value),
        None => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spice_suffixes_scale() {
        let close = |actual: f64, expected: f64| {
            assert!(
                (actual - expected).abs() <= expected.abs() * 1e-12,
                "expected {expected}, got {actual}"
            );
        };
        close(parse_spice_value("1k").unwrap(), 1e3);
        close(parse_spice_value("2.5u").unwrap(), 2.5e-6);
        close(parse_spice_value("1meg").unwrap(), 1e6);
        close(parse_spice_value("10m").unwrap(), 10e-3);
        close(parse_spice_value("1e-9").unwrap(), 1e-9);
        close(parse_spice_value("3").unwrap(), 3.0);
        close(parse_spice_value("1kohm").unwrap(), 1e3);
        assert!(parse_spice_value("nope").is_err());
    }
}
