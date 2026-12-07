//! Front end from the structural SPICE IR into the simulator circuit.
//!
//! This closes the M2 loop `schematic -> netlist -> simulation`: a netlist that
//! the schematic netlister produced is bound to device models and becomes a
//! solvable [`Circuit`]. Values use SPICE scale suffixes; models are looked up
//! by the name in the netlist, so nothing is silently defaulted.
//!
//! Two bindings are provided: [`from_netlist`] with explicit Level-1 MOSFET
//! cards (the historical signature), and [`from_netlist_with_model_package`]
//! with an [`icstudio_models::DeviceModelPackage`] that may mix Level-1 and
//! BSIM4-subset cards.

use std::collections::BTreeMap;

use icstudio_models::{DeviceModel, DeviceModelPackage};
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

/// Binds a validated structural netlist to Level-1 MOSFET models and builds a
/// solvable circuit.
///
/// The netlist's top circuit must contain only primitive instances (flatten it
/// first with the schematic netlister); `X` instances are rejected.
pub fn from_netlist(
    netlist: &Netlist,
    mosfet_models: &BTreeMap<String, MosfetModel>,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<Circuit, SimError> {
    let _ = diode_models;
    build_circuit(netlist, |circuit, instance| {
        bind_level1_mosfet(circuit, instance, mosfet_models)
    })
}

/// Binds a validated structural netlist to a [`DeviceModelPackage`].
///
/// Each MOSFET instance's `model_or_value` is looked up in the package:
/// Level-1 cards become [`crate::Element::Mosfet`] and BSIM4-subset cards
/// become [`crate::Element::Bsim4Mosfet`]. Instance `w`/`l` parameters
/// override the card dimensions for BSIM4 devices (Level-1 keeps the
/// historical default of 1.0 when they are absent). An unknown model name is
/// an error, never a default.
pub fn from_netlist_with_model_package(
    netlist: &Netlist,
    models: &DeviceModelPackage,
) -> Result<Circuit, SimError> {
    build_circuit(netlist, |circuit, instance| {
        bind_package_mosfet(circuit, instance, models)
    })
}

fn build_circuit(
    netlist: &Netlist,
    bind_mosfet: impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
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
        bind_instance(&mut circuit, instance, &bind_mosfet)?;
    }
    Ok(circuit)
}

fn bind_instance(
    circuit: &mut Circuit,
    instance: &Instance,
    bind_mosfet: &impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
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
        DeviceKind::Mosfet => bind_mosfet(circuit, instance)?,
        DeviceKind::Subcircuit => {
            return Err(SimError(format!(
                "instance '{}' is a subcircuit; flatten the netlist before simulation",
                instance.name
            )));
        }
    }
    Ok(())
}

fn bind_level1_mosfet(
    circuit: &mut Circuit,
    instance: &Instance,
    mosfet_models: &BTreeMap<String, MosfetModel>,
) -> Result<(), SimError> {
    let (drain, gate, source, bulk) = mosfet_terminals(circuit, instance)?;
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
    Ok(())
}

fn bind_package_mosfet(
    circuit: &mut Circuit,
    instance: &Instance,
    models: &DeviceModelPackage,
) -> Result<(), SimError> {
    let (drain, gate, source, bulk) = mosfet_terminals(circuit, instance)?;
    let model = models.device(&instance.model_or_value).ok_or_else(|| {
        SimError(format!(
            "unknown MOSFET model '{}' for instance '{}' in model package '{}'",
            instance.model_or_value, instance.name, models.name
        ))
    })?;
    match model {
        DeviceModel::Level1(card) => {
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
                *card,
            );
        }
        DeviceModel::Bsim4(card) => {
            let mut card = *card;
            if let Some(width) = optional_parameter(instance, "w")? {
                card.width = width;
            }
            if let Some(length) = optional_parameter(instance, "l")? {
                card.length = length;
            }
            if card.width <= 0.0 || card.length <= 0.0 {
                return Err(SimError(format!(
                    "instance '{}' has non-positive BSIM4 dimensions (W={}, L={})",
                    instance.name, card.width, card.length
                )));
            }
            circuit.bsim4_mosfet(&instance.name, drain, gate, source, bulk, card);
        }
    }
    Ok(())
}

fn mosfet_terminals(
    circuit: &mut Circuit,
    instance: &Instance,
) -> Result<(usize, usize, usize, usize), SimError> {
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
    Ok((terminal(0)?, terminal(1)?, terminal(2)?, terminal(3)?))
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

fn optional_parameter(instance: &Instance, name: &str) -> Result<Option<f64>, SimError> {
    match instance.parameters.get(name) {
        Some(value) => parse_spice_value(value).map(Some),
        None => Ok(None),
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
