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
//! BSIM4-subset cards. [`from_netlist_with_verilog_a`] additionally binds
//! `X`-spelling instances to companion Verilog-A modules from a registry;
//! see its documentation for the (exact) precedence and bounds.

use std::collections::BTreeMap;

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_netlist::{DeviceKind, Instance, Netlist};

use crate::{Circuit, DiodeModel, MosfetModel, SimError, VerilogAModule, Waveform};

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
///   fields default to zero;
/// - `pwl:t1,v1,t2,v2,...` -- piecewise-linear source: an even number of
///   time/value fields forming at least two points with strictly
///   increasing times (see [`Waveform::Pwl`]). The value before the first
///   point is the first value, after the last point the last value, and
///   between points it is linearly interpolated.
///
/// Operating-point and DC semantics follow every other waveform: the
/// source contributes its value at `t = 0` (interpolated or held per the
/// rules above), set when the source element is built.
pub fn parse_waveform(spec: &str) -> Result<Waveform, SimError> {
    let (kind, arguments) = spec.split_once(':').ok_or_else(|| {
        SimError(format!(
            "waveform '{spec}' must be 'pulse:...', 'sine:...', or 'pwl:...'"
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
        "pwl" => {
            if !values.len().is_multiple_of(2) {
                return Err(SimError(format!(
                    "pwl waveform needs an even number of time/value fields (time/value pairs), got {}",
                    values.len()
                )));
            }
            let points: Vec<(f64, f64)> = values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| (pair[0], pair[1]))
                .collect();
            // `Waveform::pwl` names the remaining failures: fewer than two
            // points, a non-finite time/value, or non-increasing times.
            Waveform::pwl(points)
        }
        other => Err(SimError(format!(
            "unsupported waveform '{other}'; expected 'pulse', 'sine', or 'pwl'"
        ))),
    }
}

/// Parses a standard SPICE netlist PWL source value, `PWL(t1 v1 t2 v2 ...)`,
/// as written in a source's value field (`Vname n+ n- PWL(...)` or
/// `Iname n+ n- PWL(...)`).
///
/// Fields inside the parentheses are SPICE literals separated by commas
/// and/or whitespace -- the schematic `pwl:` parameter and the netlist
/// form share the same value parser and the same point validation
/// (even field count, at least two points, finite fields, strictly
/// increasing times), and the same interpolation and hold rules as
/// [`Waveform::Pwl`].
///
/// This is the generic source path in this crate's binder: a voltage or
/// current source whose value field is a `PWL(...)` literal (and which
/// carries no schematic `waveform` parameter) is bound as a PWL waveform
/// source. `SIN(...)`/`PULSE(...)` value literals have no generic binder
/// path -- they flow only through the schematic `waveform` parameter,
/// exactly as before. The structural netlist IR now has a current-source
/// device kind (`I<name> n+ n- <value>`), so an `Iname ... PWL(...)` line
/// reaches this binder through the structural path just like `V`; note the
/// structural SPICE parser keeps the parenthesised literal as one token
/// only when it contains no spaces, so the spaced textbook spelling
/// `PWL(t1 v1 ...)` still does not survive structural parsing for either
/// source kind (use the comma/no-space form, or the `waveform` parameter).
pub fn parse_netlist_pwl(text: &str) -> Result<Waveform, SimError> {
    let text = text.trim();
    let malformed = || {
        SimError(format!(
            "pwl source '{text}' must have the form PWL(t1 v1 t2 v2 ...)"
        ))
    };
    let Some(rest) = text
        .get(..3)
        .filter(|prefix| prefix.eq_ignore_ascii_case("pwl"))
        .map(|_| &text[3..])
    else {
        return Err(malformed());
    };
    let inner = rest
        .trim()
        .strip_prefix('(')
        .and_then(|body| body.trim_end().strip_suffix(')'))
        .ok_or_else(malformed)?;
    let fields: Vec<&str> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|field| !field.is_empty())
        .collect();
    if !fields.len().is_multiple_of(2) {
        return Err(SimError(format!(
            "pwl source needs an even number of time/value fields (time/value pairs), got {}",
            fields.len()
        )));
    }
    let values: Vec<f64> = fields
        .iter()
        .map(|field| parse_spice_value(field))
        .collect::<Result<_, _>>()?;
    let points: Vec<(f64, f64)> = values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0], pair[1]))
        .collect();
    Waveform::pwl(points)
}

/// Whether a source value field is written in `PWL(...)` netlist form.
fn is_netlist_pwl(text: &str) -> bool {
    text.trim()
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("pwl"))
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
    build_circuit(
        netlist,
        |circuit, instance| bind_level1_mosfet(circuit, instance, mosfet_models),
        &BTreeMap::new(),
    )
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
    build_circuit(
        netlist,
        |circuit, instance| bind_package_mosfet(circuit, instance, models),
        &BTreeMap::new(),
    )
}

/// Binds a validated structural netlist to a [`DeviceModelPackage`] plus a
/// companion Verilog-A module registry: the
/// [`from_netlist_with_model_package`] binding extended for `X`-spelling
/// instances.
///
/// The structural parser has no `A` designator: a Verilog-A instance is
/// written with the ordinary subcircuit spelling
/// (`X1 in out va_resistor`), so the parser yields a
/// [`DeviceKind::Subcircuit`] instance whose last (and only non-terminal)
/// token -- `model_or_value` -- names the module. The binder first looks
/// that name up in `registry`:
///
/// - present: the instance's terminal count must equal the module's
///   terminal count (a named error echoing the instance, the module, and
///   both counts otherwise), the nets are mapped in order through the same
///   terminal resolution as every other device, and the instance is bound
///   with [`Circuit::verilog_a`] and no parameter overrides. The registry
///   wins over any structural subcircuit of the same name: an unflattened
///   netlist already errors today, so no previously bindable netlist
///   changes meaning.
/// - absent: the historical flatten-first error, byte-identical.
///
/// Bounds of v1: instance parameter overrides are not supported. The
/// `X`-spelling last-token rule leaves no slot for them (any `name=value`
/// token before the module name would be read as a terminal by the
/// structural parser), so a bound Verilog-A instance always uses the
/// module's declared parameter defaults. An empty registry reproduces
/// [`from_netlist_with_model_package`] exactly; both existing entry
/// points delegate with an empty registry.
pub fn from_netlist_with_verilog_a(
    netlist: &Netlist,
    models: &DeviceModelPackage,
    registry: &BTreeMap<String, VerilogAModule>,
) -> Result<Circuit, SimError> {
    build_circuit(
        netlist,
        |circuit, instance| bind_package_mosfet(circuit, instance, models),
        registry,
    )
}

fn build_circuit(
    netlist: &Netlist,
    bind_mosfet: impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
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
        bind_instance(&mut circuit, instance, &bind_mosfet, verilog_a_registry)?;
    }
    Ok(circuit)
}

fn bind_instance(
    circuit: &mut Circuit,
    instance: &Instance,
    bind_mosfet: &impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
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
                None if is_netlist_pwl(&instance.model_or_value) => {
                    // Generic netlist form `Vname n+ n- PWL(...)`: the value
                    // field itself carries the waveform.
                    let waveform = parse_netlist_pwl(&instance.model_or_value)?;
                    circuit.voltage_waveform(&instance.name, positive, negative, waveform);
                }
                None => {
                    let value = parse_spice_value(&instance.model_or_value)?;
                    circuit.voltage_source(&instance.name, positive, negative, value);
                }
            }
        }
        DeviceKind::CurrentSource => {
            // Mirrors the voltage-source binding exactly, with the current
            // source's terminals in `Circuit::current_*` order: the first
            // terminal is the positive (injection) node and the second the
            // negative node, so `I1 out 0 1m` into a 1 kohm resistor to
            // ground gives +1 V at `out` in this engine's convention.
            let (positive, negative) = (terminal(0)?, terminal(1)?);
            match instance.parameters.get("waveform") {
                Some(spec) => {
                    let waveform = parse_waveform(spec)?;
                    circuit.current_waveform(&instance.name, positive, negative, waveform);
                }
                None if is_netlist_pwl(&instance.model_or_value) => {
                    // Generic netlist form `Iname n+ n- PWL(...)`: the value
                    // field itself carries the waveform (see
                    // `parse_netlist_pwl` for the single-token caveat).
                    let waveform = parse_netlist_pwl(&instance.model_or_value)?;
                    circuit.current_waveform(&instance.name, positive, negative, waveform);
                }
                None => {
                    let value = parse_spice_value(&instance.model_or_value)?;
                    circuit.current_source(&instance.name, positive, negative, value);
                }
            }
        }
        DeviceKind::Mosfet => bind_mosfet(circuit, instance)?,
        DeviceKind::Subcircuit => {
            // Companion-file binding (see `from_netlist_with_verilog_a`):
            // the registry is consulted first and wins over any structural
            // subcircuit of the same name. Absent, the flatten-first error
            // below is the historical one, byte-identical.
            if let Some(module) = verilog_a_registry.get(&instance.model_or_value) {
                if instance.terminals.len() != module.terminals.len() {
                    return Err(SimError(format!(
                        "instance '{}' connects {} terminal(s) to Verilog-A module '{}', which has {} terminal(s)",
                        instance.name,
                        instance.terminals.len(),
                        module.name,
                        module.terminals.len()
                    )));
                }
                let mut mapped = Vec::with_capacity(instance.terminals.len());
                for index in 0..instance.terminals.len() {
                    mapped.push((index, terminal(index)?));
                }
                circuit.verilog_a(&instance.name, module, &mapped, &BTreeMap::new())?;
            } else {
                return Err(SimError(format!(
                    "instance '{}' is a subcircuit; flatten the netlist before simulation",
                    instance.name
                )));
            }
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

/// Splits one `.model` line into `(name, type, parameters)` with parameter
/// keys upper-cased. Parentheses and commas are mere separators, so both
/// `.model n NMOS (VTO=0.4 KP=2m)` and the parenthesis-free spelling parse.
/// Every parameter token must be `key=value` with a SPICE numeric value,
/// and a repeated key is an error rather than a silent last-wins.
fn model_card_tokens(
    line: &str,
    label: &str,
) -> Result<(String, String, BTreeMap<String, f64>), SimError> {
    let cleaned: String = line
        .chars()
        .map(|c| {
            if c == '(' || c == ')' || c == ',' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    let head = tokens.first().copied().unwrap_or("");
    if !head.eq_ignore_ascii_case(".model") || tokens.len() < 3 {
        return Err(SimError(format!(
            "{label} model card must have the form '.model <name> <type> (<param>=<value> ...)', got '{}'",
            line.trim()
        )));
    }
    let name = tokens[1].to_string();
    let model_type = tokens[2].to_string();
    let mut parameters = BTreeMap::new();
    for token in tokens.iter().skip(3) {
        let Some((key, value)) = token.split_once('=') else {
            return Err(SimError(format!(
                "invalid {label} model parameter '{token}' in model '{name}' (expected key=value)"
            )));
        };
        let key = key.to_ascii_uppercase();
        if key.is_empty() || value.is_empty() {
            return Err(SimError(format!(
                "invalid {label} model parameter '{token}' in model '{name}' (expected key=value)"
            )));
        }
        let parsed = parse_spice_value(value)?;
        if parameters.insert(key.clone(), parsed).is_some() {
            return Err(SimError(format!(
                "duplicate {label} model parameter '{key}' in model '{name}'"
            )));
        }
    }
    Ok((name, model_type, parameters))
}

/// Parses one Level-1 `.model` line,
/// `.model <name> NMOS|PMOS (LEVEL=1 VTO=.. KP=.. LAMBDA=.. GAMMA=.. PHI=..
/// KT1=.. UTE=..)`, into its name and [`MosfetModel`] card.
///
/// SPICE spelling is case-insensitive, values take the usual SPICE
/// suffixes ([`parse_spice_value`]), and omitted parameters keep the
/// [`MosfetModel::nmos`]/[`MosfetModel::pmos`] constructor defaults
/// (`VTO`/`KP`/`LAMBDA`/`GAMMA`/`KT1`/`UTE` zero, `PHI` 0.6). A PMOS
/// `VTO` is stored as the positive threshold *magnitude* the card uses,
/// so the conventional negative SPICE spelling is accepted. `KT1`/`UTE`
/// are the optional temperature coefficients documented on
/// [`MosfetModel`]. Only `LEVEL=1` is supported, and any other parameter
/// is an error naming it: this parser is strict rather than silently
/// dropping parameters it does not model. The structural
/// `icstudio-netlist` parser has no `.model` support (it rejects the
/// directive), so callers extract `.model` lines with this parser and
/// bind the returned cards by name through [`from_netlist`].
pub fn parse_level1_model_card(line: &str) -> Result<(String, MosfetModel), SimError> {
    let (name, model_type, parameters) = model_card_tokens(line, "level-1")?;
    let mut model = if model_type.eq_ignore_ascii_case("nmos") {
        MosfetModel::nmos(0.0, 0.0)
    } else if model_type.eq_ignore_ascii_case("pmos") {
        MosfetModel::pmos(0.0, 0.0)
    } else {
        return Err(SimError(format!(
            "unsupported level-1 model type '{model_type}' for model '{name}'; expected NMOS or PMOS"
        )));
    };
    for (key, value) in &parameters {
        match key.as_str() {
            "LEVEL" => {
                if *value != 1.0 {
                    return Err(SimError(format!(
                        "unsupported LEVEL={value} in level-1 model '{name}'; only LEVEL=1 is supported"
                    )));
                }
            }
            "VTO" => {
                model.vto = if model_type.eq_ignore_ascii_case("pmos") {
                    value.abs()
                } else {
                    *value
                };
            }
            "KP" => model.kp = *value,
            "LAMBDA" => model.lambda = *value,
            "GAMMA" => model.gamma = *value,
            "PHI" => model.phi = *value,
            "KT1" => model.kt1 = *value,
            "UTE" => model.ute = *value,
            other => {
                return Err(SimError(format!(
                    "unsupported level-1 model parameter '{other}' in model '{name}'"
                )));
            }
        }
    }
    if !model.is_valid() {
        return Err(SimError(format!(
            "level-1 model '{name}' is not a valid card (check for non-finite or non-physical parameters such as KP<0 or PHI<=0)"
        )));
    }
    Ok((name, model))
}

/// Parses one diode `.model` line, `.model <name> D (IS=.. N=.. XTI=..)`,
/// into its name and [`DiodeModel`] card. Omitted parameters keep the
/// [`DiodeModel::default`] values. `XTI` is the optional
/// saturation-current temperature exponent in the documented subset
/// power-law form (see [`DiodeModel::xti`]); the full SPICE `EG`
/// band-gap factor is not modelled, so `EG` -- like every other
/// unrecognised parameter -- is an error naming it rather than being
/// silently dropped.
pub fn parse_diode_model_card(line: &str) -> Result<(String, DiodeModel), SimError> {
    let (name, model_type, parameters) = model_card_tokens(line, "diode")?;
    if !model_type.eq_ignore_ascii_case("D") {
        return Err(SimError(format!(
            "unsupported diode model type '{model_type}' for model '{name}'; expected D"
        )));
    }
    let mut model = DiodeModel::default();
    for (key, value) in &parameters {
        match key.as_str() {
            "IS" => model.saturation_current = *value,
            "N" => model.emission = *value,
            "XTI" => model.xti = *value,
            other => {
                return Err(SimError(format!(
                    "unsupported diode model parameter '{other}' in model '{name}'"
                )));
            }
        }
    }
    if !model.saturation_current.is_finite() || model.saturation_current <= 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' saturation current IS must be finite and positive, got {}",
            model.saturation_current
        )));
    }
    if !model.emission.is_finite() || model.emission <= 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' emission coefficient N must be finite and positive, got {}",
            model.emission
        )));
    }
    if !model.xti.is_finite() {
        return Err(SimError(format!(
            "diode model '{name}' XTI must be finite, got {}",
            model.xti
        )));
    }
    Ok((name, model))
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

    #[test]
    fn pwl_waveform_parameter_parses_time_value_pairs() {
        assert!(matches!(
            parse_waveform("pwl:0,0,1n,1.8,2n,1.8").unwrap(),
            Waveform::Pwl { points }
            if points == [(0.0, 0.0), (1e-9, 1.8), (2e-9, 1.8)]
        ));
        // Kind is case-insensitive, like pulse/sine.
        assert!(matches!(
            parse_waveform("PWL:0,0,1u,1m").unwrap(),
            Waveform::Pwl { points } if points == [(0.0, 0.0), (1e-6, 1e-3)]
        ));
    }

    #[test]
    fn pwl_waveform_parameter_names_its_errors() {
        // Odd field count: a dangling time with no value.
        let odd = parse_waveform("pwl:0,0,1n").unwrap_err();
        assert!(odd.0.contains("even"), "{odd}");
        // One point only.
        let one = parse_waveform("pwl:0,0").unwrap_err();
        assert!(one.0.contains("at least 2 points"), "{one}");
        // No points at all.
        assert!(
            parse_waveform("pwl:")
                .unwrap_err()
                .0
                .contains("at least 2 points")
        );
        // Equal times are not strictly increasing.
        let equal = parse_waveform("pwl:0,0,0,1").unwrap_err();
        assert!(equal.0.contains("strictly increasing"), "{equal}");
        // Decreasing times.
        let decreasing = parse_waveform("pwl:2n,0,1n,1").unwrap_err();
        assert!(decreasing.0.contains("strictly increasing"), "{decreasing}");
        // A bad SPICE literal inside the pairs.
        let bad = parse_waveform("pwl:0,0,nope,1").unwrap_err();
        assert!(bad.0.contains("invalid SPICE value"), "{bad}");
        // Missing kind separator now names pwl among the expected kinds.
        let bare = parse_waveform("pwl").unwrap_err();
        assert!(bare.0.contains("'pwl:...'"), "{bare}");
    }

    #[test]
    fn netlist_pwl_source_parses_the_generic_form() {
        // Space separated, the textbook SPICE spelling.
        assert!(matches!(
            parse_netlist_pwl("PWL(0 0 1n 1.8)").unwrap(),
            Waveform::Pwl { points } if points == [(0.0, 0.0), (1e-9, 1.8)]
        ));
        // Comma separated, lowercase, as a single netlist token.
        assert!(matches!(
            parse_netlist_pwl("pwl(0,0,1u,1m,2u,0)").unwrap(),
            Waveform::Pwl { points }
            if points == [(0.0, 0.0), (1e-6, 1e-3), (2e-6, 0.0)]
        ));
        // Same named errors as the schematic parameter.
        assert!(
            parse_netlist_pwl("PWL(0 0 1n)")
                .unwrap_err()
                .0
                .contains("even")
        );
        assert!(
            parse_netlist_pwl("PWL(0 0)")
                .unwrap_err()
                .0
                .contains("at least 2 points")
        );
        assert!(
            parse_netlist_pwl("PWL(0 0 0 1)")
                .unwrap_err()
                .0
                .contains("strictly increasing")
        );
        assert!(parse_netlist_pwl("PWL(0 0 nope 1)").is_err());
        assert!(parse_netlist_pwl("PWL 0 0 1n 1").is_err());
        assert!(parse_netlist_pwl("PWL(0 0 1n 1").is_err());
        assert!(parse_netlist_pwl("1.8").is_err());
    }

    #[test]
    fn level1_model_card_parses_temperature_parameters_and_defaults() {
        let (name, card) = parse_level1_model_card(
            ".model nch NMOS (LEVEL=1 VTO=0.4 KP=2e-3 LAMBDA=0.01 GAMMA=0.3 PHI=0.6 KT1=-1e-3 UTE=-1.5)",
        )
        .unwrap();
        assert_eq!(name, "nch");
        assert_eq!(card.kind, crate::MosfetKind::Nmos);
        assert_eq!(card.vto, 0.4);
        assert_eq!(card.kp, 2.0e-3);
        assert_eq!(card.lambda, 0.01);
        assert_eq!(card.gamma, 0.3);
        assert_eq!(card.phi, 0.6);
        assert_eq!(card.kt1, -1.0e-3);
        assert_eq!(card.ute, -1.5);
        assert!(card.is_valid());

        // Lower-case, parenthesis-free, comma-separated spelling, and a
        // PMOS VTO in the conventional negative SPICE form (stored as
        // the card's positive magnitude); omitted params keep the
        // constructor defaults (temperature coefficients disabled).
        let (name, card) = parse_level1_model_card(".model pch pmos vto=-0.4, kp=1m").unwrap();
        assert_eq!(name, "pch");
        assert_eq!(card.kind, crate::MosfetKind::Pmos);
        assert_eq!(card.vto, 0.4);
        assert_eq!(card.kp, 1.0e-3);
        assert_eq!(card.kt1, 0.0);
        assert_eq!(card.ute, 0.0);
        assert_eq!(card.phi, 0.6);
    }

    #[test]
    fn level1_model_card_rejects_unknown_parameters_and_levels() {
        // Unknown parameters stay errors (never silently dropped)...
        let error = parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=1m FOO=2)").unwrap_err();
        assert!(error.0.contains("FOO"), "{error}");
        // ...as do levels other than 1, wrong device types, malformed
        // tokens, duplicates, and non-physical values.
        let error = parse_level1_model_card(".model nch NMOS (LEVEL=2 VTO=0.4 KP=1m)").unwrap_err();
        assert!(error.0.contains("LEVEL"), "{error}");
        assert!(parse_level1_model_card(".model bjt NPN (VTO=0.4)").is_err());
        assert!(parse_level1_model_card(".model nch NMOS (VTO)").is_err());
        assert!(parse_level1_model_card(".model nch NMOS (VTO=0.4 VTO=0.5)").is_err());
        assert!(parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=-1m)").is_err());
        assert!(parse_level1_model_card("nch NMOS (VTO=0.4)").is_err());
    }

    #[test]
    fn diode_model_card_parses_xti_and_rejects_unknown_parameters() {
        let (name, card) = parse_diode_model_card(".model dmod D (IS=1e-14 N=1.2 XTI=2)").unwrap();
        assert_eq!(name, "dmod");
        assert_eq!(card.saturation_current, 1e-14);
        assert_eq!(card.emission, 1.2);
        assert_eq!(card.xti, 2.0);
        assert_eq!(card.thermal_voltage, DiodeModel::default().thermal_voltage);

        // Defaults: XTI disabled.
        let (_, card) = parse_diode_model_card(".model dmod D (IS=5f)").unwrap();
        assert!(
            (card.saturation_current - 5.0e-15).abs() <= 1e-12 * 5.0e-15,
            "IS=5f parsed as {}",
            card.saturation_current
        );
        assert_eq!(card.xti, 0.0);

        // EG belongs to the full SPICE formulation this subset omits:
        // it is rejected by name, like any unknown parameter.
        let error = parse_diode_model_card(".model dmod D (IS=1e-14 EG=1.11 XTI=2)").unwrap_err();
        assert!(error.0.contains("EG"), "{error}");
        assert!(parse_diode_model_card(".model dmod NPN (IS=1e-14)").is_err());
        assert!(parse_diode_model_card(".model dmod D (IS=-1e-14)").is_err());
        assert!(parse_diode_model_card(".model dmod D (N=0)").is_err());
    }
}
