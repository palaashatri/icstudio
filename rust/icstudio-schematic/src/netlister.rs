//! Hierarchical flattening and netlisting to structural SPICE.
//!
//! # Flattening
//!
//! A subcircuit instance binds its terminals positionally to the master's
//! ports: terminal `i` is port `i`. Hierarchy is flattened depth-first in
//! instance-name order, so no `X` instances remain. A cycle, a missing master,
//! a terminal/port count mismatch, or a duplicate instance path is an error.
//!
//! # Net mangling
//!
//! A flattened net is named by its scope path plus the local net name:
//!
//! * top-level net `n` is `n`;
//! * net `n` inside instance path `X1/X2` is `X1/X2/n`.
//!
//! Each component (instance names and net names) is percent-encoded first:
//! `%` becomes `%25` and `/` becomes `%2F`. The mapping is therefore injective:
//! a top-level net literally named `X1/mid` becomes `X1%2Fmid` and cannot
//! collide with the internal net `X1/mid` of instance `X1`.
//!
//! # Device names
//!
//! A flattened primitive is named `{designator}_{encoded instance path}`, for
//! example `M_X1/MP` for MOSFET `MP` inside `X1`. The SPICE designator stays
//! the first character and the unique path keeps names unique.
//!
//! # Parameter propagation
//!
//! The top scope starts with the top schematic's parameters. Entering a
//! subcircuit instance, the child scope is the inherited parent scope, then
//! the child schematic's declared parameters (overriding inherited names),
//! then the instance's parameters resolved in the parent scope (overriding
//! both). A model/value or parameter value that is exactly a parameter name is
//! replaced by that parameter's value, recursively; no arithmetic is
//! evaluated. Parameter reference cycles are errors. All parameters are
//! substituted into device fields, so no `.param` lines are emitted.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::{DeviceKind, Netlist, SpiceParser};

use crate::SchematicError;
use crate::ir::{Master, Schematic, validate_name};

/// Flattens `top` through `library` and returns a parsed structural netlist.
///
/// `library` maps schematic names to subcircuit masters. The generated SPICE
/// text is parsed with [`SpiceParser`], so the result is a validated
/// [`Netlist`] with a single top circuit.
pub fn netlist(
    top: &Schematic,
    library: &BTreeMap<String, Schematic>,
) -> Result<Netlist, SchematicError> {
    top.validate()?;
    for (key, schematic) in library {
        if key != schematic.name() {
            return Err(SchematicError(format!(
                "library key '{key}' does not match schematic name '{}'",
                schematic.name()
            )));
        }
        schematic.validate()?;
    }
    let mut state = FlattenState::default();
    state.stack.push(top.name().to_string());
    let result = flatten_scope(
        &mut state,
        library,
        top,
        &[],
        &BTreeMap::new(),
        top.parameters(),
    );
    state.stack.pop();
    result?;
    emit(top, &state.devices)
}

/// One primitive device produced by flattening.
struct Device {
    name: String,
    terminals: Vec<String>,
    model_or_value: String,
    parameters: BTreeMap<String, String>,
}

/// Mutable flattening state.
#[derive(Default)]
struct FlattenState {
    devices: Vec<Device>,
    visited: BTreeSet<String>,
    stack: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn flatten_scope(
    state: &mut FlattenState,
    library: &BTreeMap<String, Schematic>,
    schematic: &Schematic,
    path: &[String],
    bound: &BTreeMap<String, String>,
    parameters: &BTreeMap<String, String>,
) -> Result<(), SchematicError> {
    for instance in schematic.instances().values() {
        let mut instance_path = path.to_vec();
        instance_path.push(instance.name().to_string());
        let path_key = instance_path.join("/");
        if !state.visited.insert(path_key.clone()) {
            return Err(SchematicError(format!(
                "duplicate instance path '{path_key}'"
            )));
        }
        match instance.master() {
            Master::Primitive(kind) => {
                let designator = primitive_designator(*kind)?;
                let name = format!("{designator}_{}", encode_path(&instance_path));
                validate_name("instance", &name)?;
                let terminals = instance
                    .terminals()
                    .iter()
                    .map(|net| net_name(path, bound, net))
                    .collect::<Result<Vec<_>, _>>()?;
                let model_or_value = resolve_parameter(instance.model_or_value(), parameters)?;
                let mut resolved = BTreeMap::new();
                for (key, value) in instance.parameters() {
                    resolved.insert(key.clone(), resolve_parameter(value, parameters)?);
                }
                state.devices.push(Device {
                    name,
                    terminals,
                    model_or_value,
                    parameters: resolved,
                });
            }
            Master::Subcircuit(master_name) => {
                if let Some(position) = state.stack.iter().position(|name| name == master_name) {
                    let mut chain: Vec<&str> =
                        state.stack[position..].iter().map(String::as_str).collect();
                    chain.push(master_name);
                    return Err(SchematicError(format!(
                        "subcircuit cycle detected at instance path '{path_key}': {}",
                        chain.join(" -> ")
                    )));
                }
                let Some(child) = library.get(master_name) else {
                    return Err(SchematicError(format!(
                        "subcircuit '{master_name}' referenced by instance path '{path_key}' is not in the library"
                    )));
                };
                if instance.terminals().len() != child.ports().len() {
                    return Err(SchematicError(format!(
                        "subcircuit instance '{path_key}' of '{master_name}' has {} terminals but the master has {} ports",
                        instance.terminals().len(),
                        child.ports().len()
                    )));
                }
                let mut child_bound = BTreeMap::new();
                for (port, terminal) in child.ports().iter().zip(instance.terminals()) {
                    child_bound.insert(port.clone(), net_name(path, bound, terminal)?);
                }
                let mut child_parameters = parameters.clone();
                for (key, value) in child.parameters() {
                    child_parameters.insert(key.clone(), value.clone());
                }
                for (key, value) in instance.parameters() {
                    child_parameters.insert(key.clone(), resolve_parameter(value, parameters)?);
                }
                state.stack.push(master_name.clone());
                let result = flatten_scope(
                    state,
                    library,
                    child,
                    &instance_path,
                    &child_bound,
                    &child_parameters,
                );
                state.stack.pop();
                result?;
            }
        }
    }
    Ok(())
}

/// The single-character SPICE designator of a primitive device.
fn primitive_designator(kind: DeviceKind) -> Result<&'static str, SchematicError> {
    match kind {
        DeviceKind::Resistor => Ok("R"),
        DeviceKind::Capacitor => Ok("C"),
        DeviceKind::VoltageSource => Ok("V"),
        DeviceKind::Mosfet => Ok("M"),
        DeviceKind::Subcircuit => Err(SchematicError(
            "subcircuit device kind cannot be emitted as a primitive instance".to_string(),
        )),
    }
}

/// Percent-encodes one path component so `/` separators stay unambiguous.
fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '%' => encoded.push_str("%25"),
            '/' => encoded.push_str("%2F"),
            c => encoded.push(c),
        }
    }
    encoded
}

fn encode_path(path: &[String]) -> String {
    path.iter()
        .map(|component| encode_component(component))
        .collect::<Vec<_>>()
        .join("/")
}

/// The flattened name of a local net: bound at ports, path-prefixed otherwise.
fn net_name(
    path: &[String],
    bound: &BTreeMap<String, String>,
    net: &str,
) -> Result<String, SchematicError> {
    if let Some(name) = bound.get(net) {
        return Ok(name.clone());
    }
    let name = if path.is_empty() {
        encode_component(net)
    } else {
        format!("{}/{}", encode_path(path), encode_component(net))
    };
    validate_name("net", &name)?;
    Ok(name)
}

/// Resolves a value that is exactly a parameter name, recursively.
fn resolve_parameter(
    value: &str,
    parameters: &BTreeMap<String, String>,
) -> Result<String, SchematicError> {
    resolve_parameter_inner(value, parameters, &mut Vec::new())
}

fn resolve_parameter_inner(
    value: &str,
    parameters: &BTreeMap<String, String>,
    stack: &mut Vec<String>,
) -> Result<String, SchematicError> {
    let Some(next) = parameters.get(value) else {
        return Ok(value.to_string());
    };
    if let Some(position) = stack.iter().position(|name| name == value) {
        let mut chain = stack[position..].to_vec();
        chain.push(value.to_string());
        return Err(SchematicError(format!(
            "parameter reference cycle: {}",
            chain.join(" -> ")
        )));
    }
    stack.push(value.to_string());
    let resolved = resolve_parameter_inner(next, parameters, stack);
    stack.pop();
    resolved
}

/// Emits the flattened SPICE source and parses it into a validated netlist.
fn emit(top: &Schematic, devices: &[Device]) -> Result<Netlist, SchematicError> {
    let mut source = format!("ICStudio flattened netlist {}\n", top.name());
    source.push_str(&format!(".subckt {}", top.name()));
    for port in top.ports() {
        let name = encode_component(port);
        validate_name("port", &name)?;
        source.push(' ');
        source.push_str(&name);
    }
    source.push('\n');
    for device in devices {
        source.push_str(&device.name);
        for terminal in &device.terminals {
            source.push(' ');
            source.push_str(terminal);
        }
        source.push(' ');
        source.push_str(&device.model_or_value);
        for (key, value) in &device.parameters {
            source.push_str(&format!(" {key}={value}"));
        }
        source.push('\n');
    }
    source.push_str(&format!(".ends {}\n", top.name()));
    SpiceParser::parse(&source)
        .map_err(|error| SchematicError(format!("generated SPICE netlist is invalid: {error}")))
}
