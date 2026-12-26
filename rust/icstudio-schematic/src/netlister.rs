//! Hierarchical flattening and netlisting to structural SPICE.
//!
//! # Flattening
//!
//! A subcircuit instance binds its terminals positionally to the master's
//! ports: terminal `i` is port `i`. Hierarchy is flattened depth-first in
//! instance-name order, so no `X` instances remain. A cycle, a missing master,
//! a terminal/port count mismatch, or a duplicate instance path is an error.
//!
//! # Bus nets
//!
//! Ports and terminals are stored as strings but parsed as
//! [`crate::NetRef`]s: a scalar `name`, a bit-select `name[i]`, or a bus
//! range `name[first:second]`. Ranges are normalized to descending index
//! order regardless of the written direction (see [`crate::NetRef`]), so
//! `data[3:0]` and `data[0:3]` both expand to the scalar nets
//! `data[3]`, `data[2]`, `data[1]`, `data[0]`, in that order.
//!
//! * A bus port expands to one scalar port per bit, in normalized order.
//! * A subcircuit terminal bound to a bus port expands per bit in the same
//!   normalized order and pairs positionally with the port bits. The two
//!   widths must match, or netlisting fails naming both widths.
//! * A scalar (or bit) terminal bound to a scalar master port, or a
//!   primitive terminal, connects exactly one scalar/bit net: assigning a
//!   bit-select connects that bit only. A bus reference on a primitive
//!   terminal is an error, since a primitive takes one net per terminal.
//!
//! # Graphical wires and labels
//!
//! Before a scope is flattened, its pins are resolved through a
//! union-find over `(instance, pin)` endpoints (expanded per scalar bit
//! for bus terminals) plus the named nets: pins sharing a named bit
//! are joined, and each wire joins the corresponding bits of its two
//! pins (an empty terminal adopts the width of the pins it is wired
//! to; wiring pins of different named widths is an error). Each
//! component's scalar name is, in priority order: an explicit label
//! applying to the component (two different applicable labels are an
//! error), else a port bit present in the component, else the first
//! non-empty terminal bit in `(instance, pin)` order, else a synthetic
//! `wire_<n>` numbered from 0 by component order. A schematic with no
//! wires or labels resolves every pin to its own terminal bits, so
//! named-only designs flatten byte-identically to before.
//!
//! Graphical instance orientations are likewise presentational only:
//! a pin is still terminal index `i` of its instance under every
//! orientation, so flattening ignores orientations entirely and an
//! oriented schematic netlists exactly as its `R0` twin does.
//!
//! # Net mangling
//!
//! A flattened net is named by its scope path plus the local net name:
//!
//! * top-level net `n` is `n`;
//! * net `n` inside instance path `X1/X2` is `X1/X2/n`.
//!
//! Each component (instance names and net names) is percent-encoded first:
//! `%` becomes `%25`, `/` becomes `%2F`, `[` becomes `%5B`, and `]` becomes
//! `%5D`. The mapping is therefore injective: a top-level net literally named
//! `X1/mid` becomes `X1%2Fmid` and cannot collide with the internal net
//! `X1/mid` of instance `X1`. Encoding bus brackets the same way means an
//! expanded bus bit `data[3]` flattens to `data%5B3%5D`, while a scalar net
//! containing brackets, say `data[foo]` or `data[3]x`, flattens to
//! `data%5Bfoo%5D` / `data%5B3%5Dx`; a literal `%` is encoded as `%25`, so no
//! scalar name can encode to a bus-bit name or to a path-prefixed name.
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
//!
//! # Parameter-definition enforcement (CDF)
//!
//! When a subcircuit instance is expanded, its parameters are validated
//! against the child schematic's [`ParameterDef`](crate::ParameterDef)s
//! with [`crate::validate_instance_parameters`] *before* any binding for
//! that instance happens; a failure aborts flattening through the same
//! error channel as the other expansion errors and names the full
//! instance path (for example `Xtop/X1`). The check is the pure
//! validator's: parameters with no definition on the master pass
//! through untouched, hidden definitions are validated exactly like
//! visible ones, and a defined `token` parameter accepts parameter
//! references such as `{w}` unchanged (other types check the written
//! instance value as a literal). A master with no definitions imposes
//! no constraint, so def-less designs netlist byte-identically to
//! before enforcement existed.
//!
//! Primitive instances are validated only when a device package is
//! supplied to [`netlist_with_package`]: a primitive whose resolved
//! model or value names a *kind-compatible* device in the package
//! (see [`crate::schematic_kind_for_primitive_device`]) has its
//! *resolved* parameters -- post scope-substitution, the values
//! actually emitted -- checked against the device's
//! `parameter_defs` with [`crate::validate_instance_against_device`],
//! and a failure names the full instance path. A lookup miss (value
//! tokens such as `1k`, voltage/current sources, unknown devices), a
//! kind-incompatible device, and a device with no definitions all
//! pass through untouched (documented passthroughs), so supplying no
//! package -- the legacy [`netlist`] entry point -- netlists
//! byte-identically to before primitive enforcement existed.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::{DeviceKind, Netlist, SpiceParser};
use icstudio_pdk::DevicePackage;

use crate::SchematicError;
use crate::ir::{
    Instance, Master, NetRef, Schematic, schematic_kind_for_primitive_device,
    validate_instance_against_device, validate_instance_parameters, validate_name,
};

/// Flattens `top` through `library` and returns a parsed structural netlist.
///
/// `library` maps schematic names to subcircuit masters. The generated SPICE
/// text is parsed with [`SpiceParser`], so the result is a validated
/// [`Netlist`] with a single top circuit.
pub fn netlist(
    top: &Schematic,
    library: &BTreeMap<String, Schematic>,
) -> Result<Netlist, SchematicError> {
    netlist_with_package(top, library, None)
}

/// [`netlist`] with primitive-parameter enforcement against `package`.
///
/// When `package` is `None` this is exactly [`netlist`] (which
/// delegates here): no primitive is validated and the output is
/// byte-identical to the legacy entry point. When `package` is
/// `Some`, each primitive whose *resolved* model or value names a
/// kind-compatible device in the package has its *resolved*
/// parameters (post scope-substitution, the values actually emitted)
/// validated against the device's `parameter_defs` with
/// [`validate_instance_against_device`]; a failure aborts flattening
/// naming the full instance path, mirroring the subcircuit
/// parameter validation in the module docs. A resolved model or
/// value with no kind-compatible device of that name in the package
/// (value tokens such as `1k`, voltage/current sources, unknown
/// devices), and a device with no definitions, pass through
/// untouched. Subcircuit-master validation is unchanged either way,
/// and device *defaults* are not merged in: only the parameters the
/// netlister actually emits are checked.
pub fn netlist_with_package(
    top: &Schematic,
    library: &BTreeMap<String, Schematic>,
    package: Option<&DevicePackage>,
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
        package,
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
    package: Option<&DevicePackage>,
) -> Result<(), SchematicError> {
    // Resolve wires, labels, and named nets for this scope once; a
    // named-only scope resolves every pin to its own terminal bits.
    let resolved_pins = schematic.resolved_pin_bits()?;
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
                // One scalar net per primitive terminal: a scalar binds
                // itself, a bit-select binds that one bus bit, and a
                // wire-connected empty terminal binds its resolved
                // component name. (A bus reference here was already
                // rejected by validation; this is a defensive re-check
                // with the instance path, applied to the resolved bits
                // so an empty terminal wired to a bus is caught too.)
                let mut terminals = Vec::with_capacity(instance.terminals().len());
                for (pin, net) in instance.terminals().iter().enumerate() {
                    if !net.is_empty() {
                        let reference = NetRef::parse(net)?;
                        if matches!(reference, NetRef::Bus { .. }) {
                            return Err(SchematicError(format!(
                                "instance path '{path_key}' terminal '{net}' is a bus reference but primitive '{}' takes one scalar or bit net per terminal",
                                kind.canonical_name()
                            )));
                        }
                    }
                    let resolved = &resolved_pins[&(instance.name().to_string(), pin)];
                    if resolved.len() != 1 {
                        return Err(SchematicError(format!(
                            "instance path '{path_key}' terminal '{net}' resolves to {} nets ({}) but primitive '{}' takes one scalar or bit net per terminal",
                            resolved.len(),
                            resolved.join(", "),
                            kind.canonical_name()
                        )));
                    }
                    terminals.push(net_name(path, bound, &resolved[0])?);
                }
                let model_or_value = resolve_parameter(instance.model_or_value(), parameters)?;
                let mut resolved = BTreeMap::new();
                for (key, value) in instance.parameters() {
                    resolved.insert(key.clone(), resolve_parameter(value, parameters)?);
                }
                // Primitive parameter enforcement (see the module
                // docs): with a package, a primitive whose resolved
                // model or value names a kind-compatible device is
                // checked on its resolved (emitted) parameters. A
                // lookup miss (value tokens such as `1k`, V/I
                // sources, unknown devices), a kind-incompatible
                // device, and a def-less device all pass through
                // untouched, so the legacy `netlist` entry point
                // (package `None`) is byte-identical to before.
                if let Some(package) = package
                    && let Some(device) = package.device(&model_or_value)
                    && schematic_kind_for_primitive_device(device.kind) == Some(*kind)
                    && !device.parameter_defs.is_empty()
                {
                    let resolved_instance = Instance::from_parts(
                        instance.name().to_string(),
                        instance.master().clone(),
                        instance.terminals().to_vec(),
                        model_or_value.clone(),
                        resolved.clone(),
                    )?;
                    validate_instance_against_device(&resolved_instance, device).map_err(
                        |error| {
                            SchematicError(format!(
                                "invalid parameters at primitive instance '{path_key}' \
                                 of '{}': {}",
                                device.name, error.0
                            ))
                        },
                    )?;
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
                // CDF enforcement (see the module docs): validate the
                // instance's written parameters against the master's
                // parameter definitions before binding or recursing.
                // Parameters with no definition pass through untouched,
                // so a def-less master flattens exactly as before.
                // Primitive instances never reach this arm; they are
                // validated in their own arm when a package is
                // supplied (see above).
                if !child.parameter_defs().is_empty() {
                    validate_instance_parameters(instance, child).map_err(|error| {
                        SchematicError(format!(
                            "invalid parameters at subcircuit instance '{path_key}' of '{master_name}': {}",
                            error.0
                        ))
                    })?;
                }
                // Bind positionally per expanded scalar bit, in normalized
                // (descending-index) order on both sides. A scalar port
                // bound to a bit-select connects that bit only; a bus port
                // needs a connected reference of the same width. The
                // connected reference is the pin's resolved bits, so an
                // empty terminal wired to a named (or bus) net binds
                // that net's bits.
                let mut child_bound = BTreeMap::new();
                for (pin, (port, terminal)) in
                    child.ports().iter().zip(instance.terminals()).enumerate()
                {
                    let port_bits = NetRef::parse(port)?.bits();
                    let terminal_bits = &resolved_pins[&(instance.name().to_string(), pin)];
                    if port_bits.len() != terminal_bits.len() {
                        return Err(SchematicError(format!(
                            "width mismatch at subcircuit instance '{path_key}' of '{master_name}': port '{port}' has width {} but connected terminal '{terminal}' has width {} (resolved nets: {})",
                            port_bits.len(),
                            terminal_bits.len(),
                            terminal_bits.join(", ")
                        )));
                    }
                    for (port_bit, terminal_bit) in port_bits.iter().zip(terminal_bits.iter()) {
                        child_bound.insert(port_bit.clone(), net_name(path, bound, terminal_bit)?);
                    }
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
                    package,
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
        DeviceKind::CurrentSource => Ok("I"),
        DeviceKind::Diode => Ok("D"),
        DeviceKind::Mosfet => Ok("M"),
        DeviceKind::Subcircuit => Err(SchematicError(
            "subcircuit device kind cannot be emitted as a primitive instance".to_string(),
        )),
    }
}

/// Percent-encodes one path component so `/` separators and bus brackets
/// stay unambiguous: `%` → `%25`, `/` → `%2F`, `[` → `%5B`, `]` → `%5D`.
/// Encoding `%` itself keeps the mapping injective over arbitrary names.
fn encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '%' => encoded.push_str("%25"),
            '/' => encoded.push_str("%2F"),
            '[' => encoded.push_str("%5B"),
            ']' => encoded.push_str("%5D"),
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

/// Returns `true` for the reserved SPICE ground net (`"0"` or case-insensitive
/// `"gnd!"`).
pub(crate) fn is_global_ground(net: &str) -> bool {
    net == "0" || net.eq_ignore_ascii_case("gnd!")
}

/// Returns `true` for SPICE-style global nets (`!` suffix such as `vdd!` or
/// `gnd!`).
fn is_global_net(net: &str) -> bool {
    net.ends_with('!')
}

/// The flattened name of one canonical scalar local net (a scalar name or
/// one expanded bus bit such as `data[3]`): bound at ports, where `bound`
/// maps canonical scalar names to flattened names; SPICE ground `0` and global
/// nets (`!`, with `gnd!` case-insensitively normalized to `0`) stay unprefixed
/// across hierarchy when not bound as a formal port; other local nets are
/// path-prefixed under subcircuits.
fn net_name(
    path: &[String],
    bound: &BTreeMap<String, String>,
    net: &str,
) -> Result<String, SchematicError> {
    if let Some(name) = bound.get(net) {
        return Ok(name.clone());
    }
    let name = if is_global_ground(net) {
        "0".to_string()
    } else if path.is_empty() || is_global_net(net) {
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
    // A bus port becomes one scalar port per bit, in normalized order.
    for port in top.ports() {
        for bit in NetRef::parse(port)?.bits() {
            let name = encode_component(&bit);
            validate_name("port", &name)?;
            source.push(' ');
            source.push_str(&name);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Instance, ParameterDef, ParameterType};
    use icstudio_netlist::{DeviceKind, SpiceWriter};

    fn nets(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn ranged_integer(name: &str, min: &str, max: &str) -> ParameterDef {
        ParameterDef {
            name: name.to_string(),
            param_type: ParameterType::Integer,
            values: Vec::new(),
            min: Some(min.to_string()),
            max: Some(max.to_string()),
            visible: true,
        }
    }

    /// Child cell `child` (ports `in`/`out`, declared parameter `n`
    /// defaulting to `5`) with one resistor whose value is `n`.
    fn child(def: Option<ParameterDef>) -> Schematic {
        let mut schematic = Schematic::new("child")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_parameter("n", "5")
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "n").unwrap(),
            )
            .unwrap();
        if let Some(def) = def {
            schematic = schematic.with_parameter_def(def).unwrap();
        }
        schematic.validate().unwrap();
        schematic
    }

    fn subcircuit_instance(name: &str, master: &str, params: &[(&str, &str)]) -> Instance {
        let mut instance = Instance::subcircuit(name, master, nets(&["in", "out"])).unwrap();
        for (key, value) in params {
            instance = instance.with_parameter(*key, *value).unwrap();
        }
        instance
    }

    /// Top cell `top` holding `X1`, a `child` instance overriding `n`.
    fn top(n_value: &str) -> Schematic {
        Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(subcircuit_instance("X1", "child", &[("n", n_value)]))
            .unwrap()
    }

    #[test]
    fn flatten_rejects_out_of_range_integer_instance_parameter_with_path() {
        // `n = 99` violates the child's integer definition (1..=10);
        // the error names the nested instance path, not just `X1`.
        let mid = Schematic::new("mid")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(subcircuit_instance("X1", "child", &[("n", "99")]))
            .unwrap();
        mid.validate().unwrap();
        let top_cell = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(Instance::subcircuit("Xtop", "mid", nets(&["in", "out"])).unwrap())
            .unwrap();
        let mut library = BTreeMap::new();
        library.insert(
            "child".to_string(),
            child(Some(ranged_integer("n", "1", "10"))),
        );
        library.insert("mid".to_string(), mid);
        let error = netlist(&top_cell, &library).unwrap_err();
        assert!(error.0.contains("'Xtop/X1'"), "{error}");
        assert!(error.0.contains("'child'"), "{error}");
        assert!(error.0.contains("parameter 'n'"), "{error}");
        assert!(error.0.contains("'99'"), "{error}");
        assert!(error.0.contains("'10'"), "{error}");

        // The same violation at the top level names the bare path.
        let mut library = BTreeMap::new();
        library.insert(
            "child".to_string(),
            child(Some(ranged_integer("n", "1", "10"))),
        );
        let error = netlist(&top("99"), &library).unwrap_err();
        assert!(error.0.contains("'X1'"), "{error}");
        assert!(error.0.contains("parameter 'n'"), "{error}");
    }

    #[test]
    fn flatten_accepts_in_range_and_undefined_instance_parameters() {
        let mut library = BTreeMap::new();
        library.insert(
            "child".to_string(),
            child(Some(ranged_integer("n", "1", "10"))),
        );
        // In-range defined value passes; an undefined parameter name
        // passes through untouched even though it is not numeric.
        let top = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(subcircuit_instance(
                "X1",
                "child",
                &[("n", "7"), ("other", "banana")],
            ))
            .unwrap();
        let flattened = netlist(&top, &library).unwrap();
        let circuit = flattened.circuits().get("top").unwrap();
        let device = circuit.instances().get("R_X1/R1").unwrap();
        assert_eq!(device.model_or_value, "7");
    }

    #[test]
    fn flatten_token_definition_accepts_parameter_reference_values() {
        // A `token` definition accepts parameter references such as
        // `{ext}` (and SPICE literals) unchanged.
        let labelled_child = {
            let def = ParameterDef::new("label", ParameterType::Token).unwrap();
            let schematic = Schematic::new("child")
                .unwrap()
                .with_port("in")
                .unwrap()
                .with_port("out")
                .unwrap()
                .with_parameter("label", "hello")
                .unwrap()
                .with_parameter_def(def)
                .unwrap()
                .with_instance(
                    Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                        .unwrap(),
                )
                .unwrap();
            schematic.validate().unwrap();
            schematic
        };
        let mut library = BTreeMap::new();
        library.insert("child".to_string(), labelled_child);
        for value in ["{ext}", "ext", "pulse:1,2"] {
            let top = Schematic::new("top")
                .unwrap()
                .with_port("in")
                .unwrap()
                .with_port("out")
                .unwrap()
                .with_parameter("ext", "world")
                .unwrap()
                .with_instance(subcircuit_instance("X1", "child", &[("label", value)]))
                .unwrap();
            netlist(&top, &library)
                .unwrap_or_else(|error| panic!("token value {value:?} rejected: {error}"));
        }
    }

    #[test]
    fn flatten_def_less_child_is_byte_identical_to_defined_valid_child() {
        // A def-less master imposes no constraint: the same design
        // with a satisfied definition (and with no definition at all)
        // produces byte-identical canonical SPICE.
        let texts = [child(None), child(Some(ranged_integer("n", "1", "10")))]
            .into_iter()
            .map(|child| {
                let mut library = BTreeMap::new();
                library.insert("child".to_string(), child);
                let flattened = netlist(&top("99"), &library);
                match flattened {
                    Ok(netlist) => SpiceWriter::canonical_text(&netlist).unwrap(),
                    Err(error) => format!("error: {error}"),
                }
            })
            .collect::<Vec<_>>();
        // The def-less design (value 99, unconstrained) succeeds; the
        // defined design rejects the same value, so compare the
        // def-less success text against the in-range defined text.
        assert!(
            texts[0].starts_with("* ICStudio flattened netlist top"),
            "{}",
            texts[0]
        );
        assert!(texts[0].contains(" 99 "), "{}", texts[0]);
        assert!(texts[1].starts_with("error:"), "{}", texts[1]);

        let mut defined_library = BTreeMap::new();
        defined_library.insert(
            "child".to_string(),
            child(Some(ranged_integer("n", "1", "10"))),
        );
        let defined_ok =
            SpiceWriter::canonical_text(&netlist(&top("7"), &defined_library).unwrap()).unwrap();
        let mut def_less_library = BTreeMap::new();
        def_less_library.insert("child".to_string(), child(None));
        let def_less_ok =
            SpiceWriter::canonical_text(&netlist(&top("7"), &def_less_library).unwrap()).unwrap();
        assert_eq!(defined_ok, def_less_ok);
        // And the def-less 99 text differs from the 7 text only in the
        // substituted value.
        assert_eq!(
            texts[0].replace(" 99 ", " 7 "),
            def_less_ok,
            "{texts:?} vs {def_less_ok}"
        );
    }

    /// Bounded `w` definition (a SPICE number in `1u..=10u`) for the
    /// package-enforcement tests below.
    fn bounded_w_def() -> ParameterDef {
        ParameterDef {
            name: "w".to_string(),
            param_type: ParameterType::Number,
            values: Vec::new(),
            min: Some("1u".to_string()),
            max: Some("10u".to_string()),
            visible: true,
        }
    }

    /// A one-device (`nmos`) package whose `w`/`l` defaults exist;
    /// `defs` become the device's parameter definitions (validated
    /// to name declared parameters, so only `w`/`l` defs are legal).
    fn fet_package(defs: Vec<ParameterDef>) -> DevicePackage {
        use icstudio_pdk::{
            PrimitiveDevice, PrimitiveDeviceKind, PrimitiveTerminal, Technology, default_direction,
        };
        let mut package = DevicePackage::create(
            "testpkg",
            Technology::create("testtech", 1000).unwrap(),
            false,
        )
        .unwrap();
        let terminals = ["d", "g", "s", "b"]
            .iter()
            .enumerate()
            .map(|(index, name)| PrimitiveTerminal {
                name: (*name).to_string(),
                direction: default_direction(PrimitiveDeviceKind::Nmos, index, name),
            })
            .collect();
        let device = PrimitiveDevice::new(
            "nmos",
            PrimitiveDeviceKind::Nmos,
            terminals,
            "nmos",
            BTreeMap::from([
                ("w".to_string(), "1u".to_string()),
                ("l".to_string(), "0.15u".to_string()),
            ]),
            defs,
        )
        .unwrap();
        package.add_device(device).unwrap();
        package
    }

    /// Child cell `child` (ports `d`/`g`/`s`, declared parameter `pw`
    /// defaulting to `2u`) holding MOSFET `M1` (`nmos`) whose `w` is
    /// the parameter reference `pw`.
    fn fet_child() -> Schematic {
        let schematic = Schematic::new("child")
            .unwrap()
            .with_port("d")
            .unwrap()
            .with_port("g")
            .unwrap()
            .with_port("s")
            .unwrap()
            .with_parameter("pw", "2u")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "M1",
                    DeviceKind::Mosfet,
                    nets(&["d", "g", "s", "0"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "pw")
                .unwrap(),
            )
            .unwrap();
        schematic.validate().unwrap();
        schematic
    }

    /// Top cell holding `X1`, a `child` instance overriding `pw`.
    fn fet_top(pw_value: &str) -> Schematic {
        Schematic::new("top")
            .unwrap()
            .with_port("d")
            .unwrap()
            .with_port("g")
            .unwrap()
            .with_port("s")
            .unwrap()
            .with_instance(
                Instance::subcircuit("X1", "child", nets(&["d", "g", "s"]))
                    .unwrap()
                    .with_parameter("pw", pw_value)
                    .unwrap(),
            )
            .unwrap()
    }

    fn fet_library() -> BTreeMap<String, Schematic> {
        let mut library = BTreeMap::new();
        library.insert("child".to_string(), fet_child());
        library
    }

    #[test]
    fn flatten_with_package_accepts_resolved_in_bounds_primitive_parameter() {
        // The instance writes `w = pw`; the value actually emitted is
        // the resolved `2u`, inside the device's `1u..=10u` bounds.
        let package = fet_package(vec![bounded_w_def()]);
        let top = fet_top("2u");
        let flattened = netlist_with_package(&top, &fet_library(), Some(&package)).unwrap();
        let circuit = flattened.circuits().get("top").unwrap();
        let device = circuit.instances().get("M_X1/M1").unwrap();
        assert_eq!(device.model_or_value, "nmos");
        assert_eq!(device.parameters.get("w").map(String::as_str), Some("2u"));
        let text = SpiceWriter::canonical_text(&flattened).unwrap();
        assert!(text.contains("w=2u"), "{text}");
    }

    #[test]
    fn flatten_with_package_rejects_resolved_out_of_bounds_with_full_path() {
        // Same shape, but the resolved `w` is `99u`: validation runs
        // on the emitted value and names the full instance path.
        let package = fet_package(vec![bounded_w_def()]);
        let top = fet_top("99u");
        let error = netlist_with_package(&top, &fet_library(), Some(&package)).unwrap_err();
        assert!(
            error
                .0
                .contains("invalid parameters at primitive instance 'X1/M1'"),
            "{error}"
        );
        assert!(error.0.contains("of 'nmos'"), "{error}");
        assert!(error.0.contains("instance 'M1' parameter 'w'"), "{error}");
        assert!(error.0.contains("found '99u'"), "{error}");
        assert!(error.0.contains("'10u'"), "{error}");
    }

    #[test]
    fn flatten_with_none_package_is_byte_identical_to_legacy_netlist() {
        // The legacy entry point and an explicit `None` package (which
        // it delegates to) produce byte-identical canonical SPICE,
        // including for a value a bounded package would reject.
        let top = fet_top("99u");
        let library = fet_library();
        let legacy = SpiceWriter::canonical_text(&netlist(&top, &library).unwrap()).unwrap();
        let none =
            SpiceWriter::canonical_text(&netlist_with_package(&top, &library, None).unwrap())
                .unwrap();
        assert_eq!(none, legacy);
        // ...and the def-less package imposes no constraint either.
        let def_less = fet_package(Vec::new());
        let def_less_text = SpiceWriter::canonical_text(
            &netlist_with_package(&top, &library, Some(&def_less)).unwrap(),
        )
        .unwrap();
        assert_eq!(def_less_text, legacy);
    }

    #[test]
    fn flatten_with_package_passes_through_unknown_and_kind_mismatched_devices() {
        // A value token (`1k`), an unknown device name, and a
        // kind-incompatible name hit (`nmos` on a capacitor instance)
        // are all documented passthroughs: none is validated, even
        // with a `w` value the package's `nmos` definition rejects.
        let package = fet_package(vec![bounded_w_def()]);
        let top = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap()
                    .with_parameter("w", "banana")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "M1",
                    DeviceKind::Mosfet,
                    nets(&["in", "out", "in", "0"]),
                    "nosuchfet",
                )
                .unwrap()
                .with_parameter("w", "banana")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("C1", DeviceKind::Capacitor, nets(&["in", "out"]), "nmos")
                    .unwrap()
                    .with_parameter("w", "banana")
                    .unwrap(),
            )
            .unwrap();
        netlist_with_package(&top, &BTreeMap::new(), Some(&package)).unwrap();
    }

    #[test]
    fn validate_instance_against_device_matches_the_shared_error_voice() {
        use crate::validate_instance_against_device;
        let package = fet_package(vec![bounded_w_def()]);
        let mut device = package.device("nmos").unwrap().clone();
        let instance = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            nets(&["d", "g", "s", "0"]),
            "nmos",
        )
        .unwrap()
        .with_parameter("w", "99u")
        .unwrap()
        // No definition on the device: passes through untouched.
        .with_parameter("ghost", "anything")
        .unwrap();
        let error = validate_instance_against_device(&instance, &device).unwrap_err();
        assert_eq!(
            error.0,
            "instance 'M1' parameter 'w': expected a number <= '10u' \
             (max bound of parameter definition 'w'), found '99u'"
        );
        // In-bounds (and undefined parameters) pass.
        let in_bounds = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            nets(&["d", "g", "s", "0"]),
            "nmos",
        )
        .unwrap()
        .with_parameter("w", "2u")
        .unwrap()
        .with_parameter("ghost", "anything")
        .unwrap();
        validate_instance_against_device(&in_bounds, &device).unwrap();
        // Hidden definitions are validated exactly like visible ones.
        device.parameter_defs[0].visible = false;
        let hidden = validate_instance_against_device(&instance, &device).unwrap_err();
        assert_eq!(hidden.0, error.0);
    }

    #[test]
    fn flatten_does_not_validate_primitive_instance_parameters() {
        // The legacy entry point supplies no package, so primitive
        // parameters keep the historical unchecked behaviour: the
        // same design is rejected by `netlist_with_package` only
        // when a kind-compatible device definition actually binds.
        let top = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap()
                    .with_parameter("n", "banana")
                    .unwrap(),
            )
            .unwrap();
        netlist(&top, &BTreeMap::new()).unwrap();
    }
}
