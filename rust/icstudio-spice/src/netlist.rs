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

use crate::{Circuit, DiodeModel, MosfetModel, SimError, Waveform};

/// Parses a SPICE numeric literal with an optional scale suffix.
///
/// Follows the SPICE3 convention: the leading number is read first, then the
/// first letter of the suffix selects a scale (case-insensitive): `t` 1e12,
/// `g` 1e9, `meg` 1e6, `k` 1e3, `m` 1e-3, `u` 1e-6, `n` 1e-9, `p` 1e-12,
/// `f` 1e-15, `a` 1e-18, `mil` 25.4e-6. Every remaining letter is an ignored
/// unit suffix, so `2um`, `150nm`, `1.8V` and `10kohm` all parse. A suffix
/// whose first letter is not a scale letter is treated as a unit and ignored
/// (`1.8V` is 1.8), matching SPICE.
pub fn parse_spice_value(text: &str) -> Result<f64, SimError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(SimError("empty SPICE value".to_string()));
    }
    let mut split = text.len();
    while split > 0 {
        if let Ok(number) = text[..split].parse::<f64>() {
            let suffix = text[split..].to_ascii_lowercase();
            let Some(scale) = spice_scale(&suffix) else {
                return Err(SimError(format!(
                    "unsupported SPICE value suffix in '{text}'"
                )));
            };
            let value = number * scale;
            return value
                .is_finite()
                .then_some(value)
                .ok_or_else(|| SimError(format!("SPICE value '{text}' overflows")));
        }
        split -= 1;
        while split > 0 && !text.is_char_boundary(split) {
            split -= 1;
        }
    }
    Err(SimError(format!("invalid SPICE value '{text}'")))
}

/// Scale factor of a SPICE suffix.
///
/// A suffix whose first letter is a known unit (`V`, `A`, `Hz`, `ohm`, `s`,
/// `W`, ...) carries no scale; any other letter is rejected as a typo rather
/// than silently read as 1.
fn spice_scale(suffix: &str) -> Option<f64> {
    if suffix.is_empty() {
        return Some(1.0);
    }
    if suffix.starts_with("meg") {
        return Some(1e6);
    }
    if suffix.starts_with("mil") {
        return Some(25.4e-6);
    }
    match suffix.chars().next().unwrap() {
        't' => Some(1e12),
        'g' => Some(1e9),
        'k' => Some(1e3),
        'm' => Some(1e-3),
        'u' => Some(1e-6),
        'n' => Some(1e-9),
        'p' => Some(1e-12),
        'f' => Some(1e-15),
        'a' => Some(1e-18),
        'v' | 'h' | 'z' | 'o' | 's' | 'w' => Some(1.0),
        _ => None,
    }
}

/// Parses a schematic `waveform` parameter into a source waveform.
///
/// Syntax (values are SPICE literals, comma separated):
///
/// - `pulse:v1,v2,td,tr,tf,pw,per` -- trapezoid with independent fall time;
/// - `pulse:v1,v2,td,tr,pw,per` -- fall time defaults to the rise time;
/// - `sine:offset,amplitude,frequency,delay,damping` -- missing trailing
///   fields default to zero.
///
/// A `pwl:` source is not representable yet: [`Waveform`] has no piecewise
/// variant, so it is rejected rather than silently simulated as DC.
pub fn parse_waveform(spec: &str) -> Result<Waveform, SimError> {
    let (kind, arguments) = spec.split_once(':').ok_or_else(|| {
        SimError(format!(
            "waveform '{spec}' must be 'pulse:...' or 'sine:...'"
        ))
    })?;
    let fields: Vec<&str> = if arguments.is_empty() {
        Vec::new()
    } else {
        arguments.split(',').collect()
    };
    let values: Vec<f64> = fields
        .iter()
        .map(|field| parse_spice_value(field))
        .collect::<Result<_, _>>()?;
    match kind.to_ascii_lowercase().as_str() {
        "pulse" => {
            if values.len() != 6 && values.len() != 7 {
                return Err(SimError(format!(
                    "pulse waveform needs 6 or 7 values, got {}",
                    values.len()
                )));
            }
            let (initial, pulsed, delay, rise) = (values[0], values[1], values[2], values[3]);
            let (fall, width, period) = if values.len() == 7 {
                (values[4], values[5], values[6])
            } else {
                (rise, values[4], values[5])
            };
            Ok(Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall,
                width,
                period,
            })
        }
        "sine" => {
            if values.is_empty() || values.len() > 5 {
                return Err(SimError(format!(
                    "sine waveform needs 1 to 5 values, got {}",
                    values.len()
                )));
            }
            let field = |index: usize| values.get(index).copied().unwrap_or(0.0);
            Ok(Waveform::Sine {
                offset: field(0),
                amplitude: field(1),
                frequency: field(2),
                delay: field(3),
                damping: field(4),
            })
        }
        other => Err(SimError(format!(
            "unsupported waveform '{other}'; expected 'pulse' or 'sine'"
        ))),
    }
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
            match instance.parameters.get("waveform") {
                Some(spec) => {
                    let waveform = parse_waveform(spec)?;
                    circuit.voltage_waveform(&instance.name, positive, negative, waveform);
                }
                None => {
                    let value = parse_spice_value(&instance.model_or_value)?;
                    circuit.voltage_source(&instance.name, positive, negative, value);
                }
            }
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

    #[test]
    fn spice_unit_suffixes_after_the_scale_are_ignored() {
        // Real SPICE accepts a unit after the scale letter (issue #19).
        let close = |actual: f64, expected: f64| {
            assert!(
                (actual - expected).abs() <= expected.abs() * 1e-12,
                "expected {expected}, got {actual}"
            );
        };
        close(parse_spice_value("2um").unwrap(), 2e-6);
        close(parse_spice_value("150nm").unwrap(), 150e-9);
        close(parse_spice_value("1.8V").unwrap(), 1.8);
        close(parse_spice_value("10ohm").unwrap(), 10.0);
        close(parse_spice_value("1kHz").unwrap(), 1e3);
        close(parse_spice_value("1mil").unwrap(), 25.4e-6);
    }
}
