//! Front end from the structural SPICE IR into the simulator circuit.
//!
//! This closes the M2 loop `schematic -> netlist -> simulation`: a netlist that
//! the schematic netlister produced is bound to device models and becomes a
//! solvable [`Circuit`]. Values use SPICE scale suffixes; models are looked up
//! by the name in the netlist, so nothing is silently defaulted.
//!
//! Two bindings are provided: [`from_netlist`] with explicit Level-1 MOSFET
//! cards (the historical signature), and [`from_netlist_with_model_package`]
//! with an [`icstudio_models::DeviceModelPackage`] that may mix Level-1,
//! BSIM4-subset, and diode cards. [`from_netlist_with_verilog_a`] additionally binds
//! `X`-spelling instances to companion Verilog-A modules from a registry;
//! see its documentation for the (exact) precedence and bounds.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage};
use icstudio_netlist::{DeviceKind, Instance, Netlist};

use crate::{
    Circuit, Complex, DiodeModel, Element, MosfetModel, SimError, VerilogAModule, Waveform,
};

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
///   every timing field (`td`/`tr`/`tf`/`pw`/`per`) must be finite and
///   non-negative; a zero `per` is the single-pulse form [`Waveform::value`]
///   defines (no repetition), while a negative timing is a named error;
/// - `sine:offset,amplitude,frequency,delay,damping` -- missing trailing
///   fields default to zero, except that the frequency must be finite and
///   positive and the damping finite and non-negative;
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
            // Timing fields are durations: finite and non-negative. Zero
            // is legitimate throughout -- a zero delay/rise/fall/width
            // collapses that edge in `Waveform::value`/`breakpoints_until`,
            // and a zero period is the single-pulse (no-repeat) form those
            // evaluations define. A negative duration is degenerate and
            // would otherwise be silently evaluated as its absolute
            // timing.
            for (label, timing) in [
                ("delay", delay),
                ("rise", rise),
                ("fall", fall),
                ("width", width),
                ("period", period),
            ] {
                if !timing.is_finite() || timing < 0.0 {
                    return Err(SimError(format!(
                        "pulse waveform {label} time must be finite and non-negative, got {timing}"
                    )));
                }
            }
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
            let frequency = field(2);
            if !frequency.is_finite() || frequency <= 0.0 {
                return Err(SimError(format!(
                    "sine waveform frequency must be finite and positive, got {frequency}"
                )));
            }
            let damping = field(4);
            if !damping.is_finite() || damping < 0.0 {
                return Err(SimError(format!(
                    "sine waveform damping must be finite and non-negative, got {damping}"
                )));
            }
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
/// first with the schematic netlister); `X` instances are rejected. Diode
/// (`D`) instances are looked up by model name in `diode_models` exactly as
/// MOSFET instances are looked up in `mosfet_models` (see [`bind_diode`]):
/// an unknown name is a named error, never a default card.
pub fn from_netlist(
    netlist: &Netlist,
    mosfet_models: &BTreeMap<String, MosfetModel>,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<Circuit, SimError> {
    build_circuit(
        netlist,
        |circuit, instance| bind_level1_mosfet(circuit, instance, mosfet_models),
        diode_models,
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
/// an error, never a default. A BSIM4 card carrying a nonzero binning
/// coefficient (`LVTH0`/`WVTH0`/`PVTH0`/`LK1`/`WK1`/`PK1`/`LU0`/`WU0`/`PU0`)
/// is refused by name at bind time -- the subset implements no binning
/// interpolation (see [`Bsim4Subset::binning_refusal`]).
///
/// Diode (`D`) instances bind from the package's
/// [`DeviceModel::Diode`] cards: the diode-model map is derived from
/// the package keyed by model name (see [`diode_models_from_package`]),
/// and the instance's `model_or_value` names the card exactly as in
/// [`from_netlist`] (see [`bind_diode`]). A name with no diode card in
/// the package fails at bind time with the named
/// `unknown diode model '<name>' for instance '<instance>'` error
/// rather than silently defaulting.
pub fn from_netlist_with_model_package(
    netlist: &Netlist,
    models: &DeviceModelPackage,
) -> Result<Circuit, SimError> {
    let diode_models = diode_models_from_package(models);
    build_circuit(
        netlist,
        |circuit, instance| bind_package_mosfet(circuit, instance, models),
        &diode_models,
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
/// points delegate with an empty registry. Like the package entry point,
/// its diode-model map is derived from the package's
/// [`DeviceModel::Diode`] cards, so a `D` instance with no such card
/// fails with the named `unknown diode model ...` error.
pub fn from_netlist_with_verilog_a(
    netlist: &Netlist,
    models: &DeviceModelPackage,
    registry: &BTreeMap<String, VerilogAModule>,
) -> Result<Circuit, SimError> {
    let diode_models = diode_models_from_package(models);
    build_circuit(
        netlist,
        |circuit, instance| bind_package_mosfet(circuit, instance, models),
        &diode_models,
        registry,
    )
}

/// The diode-model map derived from a [`DeviceModelPackage`]: every
/// [`DeviceModel::Diode`] card keyed by its package model name (the key
/// a `D` instance's `model_or_value` names, exactly as in Slice A).
/// MOSFET cards contribute nothing here; they are read directly from
/// the package by the MOSFET closure (see [`bind_package_mosfet`]).
fn diode_models_from_package(models: &DeviceModelPackage) -> BTreeMap<String, DiodeModel> {
    models
        .models
        .iter()
        .filter_map(|(name, model)| match model {
            DeviceModel::Diode(card) => Some((name.clone(), *card)),
            DeviceModel::Level1(_) | DeviceModel::Bsim4(_) => None,
        })
        .collect()
}

fn build_circuit(
    netlist: &Netlist,
    bind_mosfet: impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
    diode_models: &BTreeMap<String, DiodeModel>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
) -> Result<Circuit, SimError> {
    netlist
        .validate()
        .map_err(|error| SimError(error.to_string()))?;
    // A registered Verilog-A module wins over a subcircuit of the same name.
    let modules = verilog_a_registry.keys().map(String::as_str).collect();
    let netlist = netlist
        .flatten_except(netlist.top(), &modules)
        .map_err(|error| SimError(error.to_string()))?;
    let top = netlist
        .circuits()
        .get(netlist.top())
        .ok_or_else(|| SimError(format!("top circuit '{}' does not exist", netlist.top())))?;
    let mut circuit = Circuit::new();
    for instance in top.instances().values() {
        bind_instance(
            &mut circuit,
            instance,
            &bind_mosfet,
            diode_models,
            verilog_a_registry,
        )?;
    }
    Ok(circuit)
}

/// The raw value of one instance parameter, if present. The lookup is
/// case-insensitive (SPICE parameter names are), with an exact key winning
/// over a differently-cased duplicate -- the rule the `area`/`ac` lookups
/// already followed, applied uniformly so `W=`/`L=`/`WAVEFORM=` bind
/// exactly like their lowercase spellings instead of silently falling
/// back to defaults.
fn instance_parameter<'a>(instance: &'a Instance, name: &str) -> Option<&'a str> {
    instance
        .parameters
        .get(name)
        .map(String::as_str)
        .or_else(|| {
            instance
                .parameters
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        })
}

/// Rejects instance parameters this binder does not read for `instance`'s
/// kind, by name, listing the allowed set.
///
/// Binder honesty: a parameter the binder silently ignores (an `m=2`
/// multiplicity, an `ad=` junction area, a `tc1=` temperature coefficient)
/// would otherwise change nothing while looking applied. The allowed set
/// per kind is exactly the parameters read today: MOSFET `w`/`l`, diode
/// `area`, voltage/current sources `waveform`/`ac`/`acphase`, and no
/// parameters for resistors, capacitors, or subcircuit (Verilog-A)
/// instances, whose values ride in the model/value token. Keys are
/// matched case-insensitively; the first offending key in the map's
/// sorted order is named.
fn check_instance_parameters(instance: &Instance) -> Result<(), SimError> {
    let allowed: &[&str] = match instance.kind {
        DeviceKind::Mosfet => &["w", "l"],
        DeviceKind::Diode => &["area"],
        DeviceKind::VoltageSource | DeviceKind::CurrentSource => &["waveform", "ac", "acphase"],
        DeviceKind::Resistor | DeviceKind::Capacitor | DeviceKind::Subcircuit => &[],
    };
    let mut seen_folded: BTreeMap<String, &str> = BTreeMap::new();
    for key in instance.parameters.keys() {
        if !allowed.iter().any(|name| key.eq_ignore_ascii_case(name)) {
            let allowed_text = if allowed.is_empty() {
                "(none)".to_string()
            } else {
                allowed.join(", ")
            };
            return Err(SimError(format!(
                "instance '{}' ({}) has unknown parameter '{key}'; allowed parameters are: {allowed_text}",
                instance.name,
                instance.kind.canonical_name()
            )));
        }
        let folded = key.to_ascii_lowercase();
        if let Some(first) = seen_folded.insert(folded, key.as_str()) {
            return Err(SimError(format!(
                "instance '{}' ({}) has duplicate parameter '{key}' (already set as '{first}')",
                instance.name,
                instance.kind.canonical_name()
            )));
        }
    }
    Ok(())
}

fn bind_instance(
    circuit: &mut Circuit,
    instance: &Instance,
    bind_mosfet: &impl Fn(&mut Circuit, &Instance) -> Result<(), SimError>,
    diode_models: &BTreeMap<String, DiodeModel>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
) -> Result<(), SimError> {
    check_instance_parameters(instance)?;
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
            // Named here, at the binder, rather than by the builder's
            // programmer-error assert in `Circuit::resistor` (which stays).
            if !value.is_finite() || value <= 0.0 {
                return Err(SimError(format!(
                    "instance '{}' has non-positive resistance (R={value})",
                    instance.name
                )));
            }
            circuit.resistor(&instance.name, a, b, value);
        }
        DeviceKind::Capacitor => {
            let (a, b) = (terminal(0)?, terminal(1)?);
            let value = parse_spice_value(&instance.model_or_value)?;
            if !value.is_finite() || value <= 0.0 {
                return Err(SimError(format!(
                    "instance '{}' has non-positive capacitance (C={value})",
                    instance.name
                )));
            }
            circuit.capacitor(&instance.name, a, b, value);
        }
        DeviceKind::VoltageSource => {
            let (positive, negative) = (terminal(0)?, terminal(1)?);
            let ac = source_ac_phasor(instance)?;
            match instance_parameter(instance, "waveform") {
                Some(spec) => {
                    let waveform = parse_waveform(spec)?;
                    circuit.voltage_waveform(&instance.name, positive, negative, waveform);
                    if let Some(ac) = ac {
                        set_bound_source_ac(circuit, instance, ac)?;
                    }
                }
                None if is_netlist_pwl(&instance.model_or_value) => {
                    // Generic netlist form `Vname n+ n- PWL(...)`: the value
                    // field itself carries the waveform.
                    let waveform = parse_netlist_pwl(&instance.model_or_value)?;
                    circuit.voltage_waveform(&instance.name, positive, negative, waveform);
                    if let Some(ac) = ac {
                        set_bound_source_ac(circuit, instance, ac)?;
                    }
                }
                None => {
                    let value = parse_spice_value(&instance.model_or_value)?;
                    match ac {
                        Some(ac) => {
                            circuit.voltage_source_ac(
                                &instance.name,
                                positive,
                                negative,
                                value,
                                ac,
                            );
                        }
                        None => {
                            circuit.voltage_source(&instance.name, positive, negative, value);
                        }
                    }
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
            let ac = source_ac_phasor(instance)?;
            match instance_parameter(instance, "waveform") {
                Some(spec) => {
                    let waveform = parse_waveform(spec)?;
                    circuit.current_waveform(&instance.name, positive, negative, waveform);
                    if let Some(ac) = ac {
                        set_bound_source_ac(circuit, instance, ac)?;
                    }
                }
                None if is_netlist_pwl(&instance.model_or_value) => {
                    // Generic netlist form `Iname n+ n- PWL(...)`: the value
                    // field itself carries the waveform (see
                    // `parse_netlist_pwl` for the single-token caveat).
                    let waveform = parse_netlist_pwl(&instance.model_or_value)?;
                    circuit.current_waveform(&instance.name, positive, negative, waveform);
                    if let Some(ac) = ac {
                        set_bound_source_ac(circuit, instance, ac)?;
                    }
                }
                None => {
                    let value = parse_spice_value(&instance.model_or_value)?;
                    match ac {
                        Some(ac) => {
                            circuit.current_source_ac(
                                &instance.name,
                                positive,
                                negative,
                                value,
                                ac,
                            );
                        }
                        None => {
                            circuit.current_source(&instance.name, positive, negative, value);
                        }
                    }
                }
            }
        }
        DeviceKind::Diode => bind_diode(circuit, instance, diode_models)?,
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

/// The AC phasor named by a voltage/current source instance's `ac` and
/// optional `acphase` parameters, or `None` when `ac` is absent.
///
/// This is the standard SPICE AC-source specification: `ac` is the phasor
/// magnitude and `acphase` its phase in degrees. Both values go through
/// [`parse_spice_value`], like every other value in this binder, so SPICE
/// suffix scaling applies (`ac=1m` is a 1e-3 phasor); the usual spelling is
/// a plain number. Any finite magnitude is accepted, including a negative
/// one (standard SPICE: a negative magnitude is a 180-degree phase flip,
/// which [`Complex::polar`] represents directly). [`Complex::polar`] takes
/// its angle in radians, so the degree value is converted here.
///
/// `acphase` without `ac` is a named error, not silently dropped: phase is
/// a known parameter of this pair -- unlike the unrelated parameter names
/// a binder kind ignores, following the `bind_diode` `area` precedent --
/// and a magnitude-less phase would otherwise hide exactly the
/// silently-zero AC excitation this binding exists to prevent. When `ac`
/// is absent the caller keeps the historical `Complex::ZERO` phasor,
/// identically to before, and any waveform branch still drives transient
/// from its waveform while AC reads this phasor: the element carries both.
fn source_ac_phasor(instance: &Instance) -> Result<Option<Complex>, SimError> {
    let raw_ac = source_parameter(instance, "ac");
    let raw_phase = source_parameter(instance, "acphase");
    let Some(raw_ac) = raw_ac else {
        return match raw_phase {
            None => Ok(None),
            Some(raw_phase) => Err(SimError(format!(
                "instance '{}' source parameter 'acphase' value '{raw_phase}' requires an 'ac' magnitude parameter",
                instance.name
            ))),
        };
    };
    let magnitude = parse_spice_value(raw_ac).map_err(|error| {
        SimError(format!(
            "instance '{}' source parameter 'ac' value '{raw_ac}' is invalid: {error}",
            instance.name
        ))
    })?;
    if !magnitude.is_finite() {
        return Err(SimError(format!(
            "instance '{}' source parameter 'ac' must be finite, got '{raw_ac}'",
            instance.name
        )));
    }
    let degrees = match raw_phase {
        None => 0.0,
        Some(raw_phase) => {
            let degrees = parse_spice_value(raw_phase).map_err(|error| {
                SimError(format!(
                    "instance '{}' source parameter 'acphase' value '{raw_phase}' is invalid: {error}",
                    instance.name
                ))
            })?;
            if !degrees.is_finite() {
                return Err(SimError(format!(
                    "instance '{}' source parameter 'acphase' must be finite, got '{raw_phase}'",
                    instance.name
                )));
            }
            degrees
        }
    };
    let phasor = Complex::polar(magnitude, degrees.to_radians());
    if !phasor.re.is_finite() || !phasor.im.is_finite() {
        return Err(SimError(format!(
            "instance '{}' source parameter 'ac' value '{raw_ac}' with 'acphase' value '{}' is not a finite phasor",
            instance.name,
            raw_phase.unwrap_or("0")
        )));
    }
    Ok(Some(phasor))
}

/// The raw `ac`/`acphase` parameter of a source instance, if present. The
/// lookup is case-insensitive (SPICE parameter names are), with an exact
/// key winning over a differently-cased duplicate -- the same rule as
/// [`diode_area`].
fn source_parameter<'a>(instance: &'a Instance, name: &str) -> Option<&'a str> {
    instance_parameter(instance, name)
}

/// Sets the AC phasor on the source element just pushed by a `*_waveform`
/// constructor (those constructors take no phasor and leave
/// `Complex::ZERO`). The element is the last one pushed: the waveform
/// constructors push exactly that element, and nothing runs between the
/// push and this call.
fn set_bound_source_ac(
    circuit: &mut Circuit,
    instance: &Instance,
    ac: Complex,
) -> Result<(), SimError> {
    match circuit.elements_mut().last_mut() {
        Some(Element::VoltageSource { ac: slot, .. } | Element::CurrentSource { ac: slot, .. }) => {
            *slot = ac;
            Ok(())
        }
        _ => Err(SimError(format!(
            "instance '{}' source was not bound as a voltage or current source",
            instance.name
        ))),
    }
}

/// Binds one `D` instance: anode/cathode are terminals 0/1 (SPICE order),
/// the model is looked up by instance model name with the same named
/// error wording as the MOSFET lookup, and an optional `area` instance
/// parameter scales the saturation current on a copy of the card.
///
/// Area scaling is exact for this crate's Shockley subset: the diode
/// current is `Isat * (exp(Vd / (N * Vt)) - 1)` (below the Newton limiter),
/// linear in `Isat`, so a device of area `A` is a card whose
/// `saturation_current` is multiplied by `A`; and because the `XTI` law
/// multiplies `saturation_current` by `(T / TNOM)^xti`, the area factor
/// commutes with temperature scaling. The completeness currents/capacitances
/// scale the same way (`CJO` and `IBV` multiply by `A`, the per-area
/// series resistance `RS` divides by `A`); `TT`/`BV`/`PB`/`M` are
/// intensive and unchanged. `Element::Diode` has no area field,
/// so the scaled copy is what is bound. The `area` value must be a finite
/// positive SPICE number; anything else is a named error echoing the
/// instance, as for the BSIM4 dimension check. Parameters other than
/// `area` never reach this function: `bind_instance` rejects unknown
/// instance parameters by name before dispatch (see
/// `check_instance_parameters`), so nothing is silently ignored.
fn bind_diode(
    circuit: &mut Circuit,
    instance: &Instance,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<(), SimError> {
    let (anode, cathode) = diode_terminals(circuit, instance)?;
    let model = diode_models.get(&instance.model_or_value).ok_or_else(|| {
        SimError(format!(
            "unknown diode model '{}' for instance '{}'",
            instance.model_or_value, instance.name
        ))
    })?;
    let mut model = *model;
    if let Some(raw_area) = diode_area(instance) {
        let area = parse_spice_value(raw_area).map_err(|error| {
            SimError(format!(
                "instance '{}' diode parameter 'area' value '{raw_area}' is invalid: {error}",
                instance.name
            ))
        })?;
        if !area.is_finite() || area <= 0.0 {
            return Err(SimError(format!(
                "instance '{}' diode parameter 'area' must be finite and positive, got '{raw_area}'",
                instance.name
            )));
        }
        model.saturation_current *= area;
        model.cjo *= area;
        model.ibv *= area;
        model.rs /= area;
        if !model.saturation_current.is_finite() || model.saturation_current <= 0.0 {
            return Err(SimError(format!(
                "instance '{}' diode parameter 'area' '{raw_area}' scales the saturation \
                 current to a non-finite or non-positive value ({})",
                instance.name, model.saturation_current
            )));
        }
    }
    circuit.diode(&instance.name, anode, cathode, model);
    Ok(())
}

/// The raw `area` parameter of a diode instance, if present. The lookup is
/// case-insensitive (SPICE parameter names are), with an exact `area` key
/// winning over a differently-cased duplicate.
fn diode_area(instance: &Instance) -> Option<&str> {
    instance_parameter(instance, "area")
}

fn diode_terminals(circuit: &mut Circuit, instance: &Instance) -> Result<(usize, usize), SimError> {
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
    Ok((terminal(0)?, terminal(1)?))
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
    check_mosfet_dimensions(instance, width, length)?;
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
            check_mosfet_dimensions(instance, width, length)?;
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
            if !card.width.is_finite()
                || card.width <= 0.0
                || !card.length.is_finite()
                || card.length <= 0.0
            {
                return Err(SimError(format!(
                    "instance '{}' has non-positive BSIM4 dimensions (W={}, L={})",
                    instance.name, card.width, card.length
                )));
            }
            // Binning honesty: a nonzero VTH0/K1/U0 binning coefficient
            // would change the effective parameter at this instance's
            // geometry in a full BSIM4 evaluation, and the subset
            // implements no binning interpolation -- so refuse by the
            // coefficient's name instead of binding a card that
            // silently drops it. Zero/absent coefficients (and any
            // declared BINUNIT/geometry range, which are inert alone)
            // bind unchanged. The refusal is unit-independent: no
            // BINUNIT conversion is applied to instance W/L here.
            if let Some((parameter, value)) = card.binning_refusal() {
                return Err(SimError(format!(
                    "instance '{}' (model '{}', W={}, L={}) has nonzero BSIM4 binning coefficient {parameter}={value}: \
                     the BSIM4-subset evaluator implements no binning interpolation for {parameter} \
                     at the instance geometry, so binding it would silently drop {parameter}; \
                     refuse instead (zero or absent binning coefficients bind unchanged)",
                    instance.name, instance.model_or_value, card.width, card.length
                )));
            }
            circuit.bsim4_mosfet(&instance.name, drain, gate, source, bulk, card);
        }
        DeviceModel::Diode(_) => {
            return Err(SimError(format!(
                "unknown MOSFET model '{}' for instance '{}' in model package '{}'",
                instance.model_or_value, instance.name, models.name
            )));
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
    match instance_parameter(instance, name) {
        Some(value) => parse_spice_value(value).map_err(|error| {
            SimError(format!(
                "instance '{}' parameter '{name}' value '{value}' is invalid: {error}",
                instance.name
            ))
        }),
        None => Ok(default),
    }
}

fn optional_parameter(instance: &Instance, name: &str) -> Result<Option<f64>, SimError> {
    match instance_parameter(instance, name) {
        Some(value) => parse_spice_value(value).map(Some).map_err(|error| {
            SimError(format!(
                "instance '{}' parameter '{name}' value '{value}' is invalid: {error}",
                instance.name
            ))
        }),
        None => Ok(None),
    }
}

/// Level-1 MOSFET dimension check, in the BSIM4 binder's voice: a
/// non-positive or non-finite width/length is a named binder error here,
/// never the `Circuit::mosfet` builder assert (which stays as a
/// programmer-error guard for hand-built circuits).
fn check_mosfet_dimensions(instance: &Instance, width: f64, length: f64) -> Result<(), SimError> {
    if !width.is_finite() || width <= 0.0 || !length.is_finite() || length <= 0.0 {
        return Err(SimError(format!(
            "instance '{}' has non-positive MOSFET dimensions (W={}, L={})",
            instance.name, width, length
        )));
    }
    Ok(())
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
/// KT1=.. UTE=.. KF=.. AF=..)`, into its name and [`MosfetModel`] card.
/// `KF`/`AF` are the optional per-device flicker overrides
/// (`flicker_kf`/`flicker_af`: omitted stays `None`, the
/// fall-back-to-global default; a negative `KF` is rejected by the
/// card validity check below, exactly like a negative `KP`).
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
            "KF" => model.flicker_kf = Some(*value),
            "AF" => model.flicker_af = Some(*value),
            other => {
                return Err(SimError(format!(
                    "unsupported level-1 model parameter '{other}' in model '{name}'"
                )));
            }
        }
    }
    if !model.is_valid() {
        return Err(SimError(format!(
            "level-1 model '{name}' is not a valid card (check for non-finite or non-physical parameters such as KP<0, LAMBDA<0, GAMMA<0 or PHI<=0)"
        )));
    }
    Ok((name, model))
}

/// Parses one BSIM4-subset `.model` line,
/// `.model <name> NMOS|PMOS (LEVEL=54 VTH0=.. U0=.. ...)`, into its name and
/// [`Bsim4Subset`] card, mirroring [`parse_level1_model_card`]'s strictness:
/// every parameter is either mapped to a subset field by name, handled by
/// an explicit rule below, or a named error -- nothing is silently dropped.
///
/// This parser reads *subset-unit* text, not a general ngspice BSIM4 card.
/// Values are the units documented on [`Bsim4Subset`]'s fields (lengths in
/// m, `U0` in cm^2/(V s), `TEMP` in kelvin), parsed with
/// [`parse_spice_value`], and omitted parameters keep the
/// [`Bsim4Subset::default`] values. Accepted spellings are the subset
/// field names: `VTH0 K1 ETA0 NFACTOR U0 VSAT LAMBDA W L TOXE PHI TEMP
/// KT1 UTE UA RDS CGSO CGDO CJ PB JUNCTION_LENGTH KF AF` (`TEMP` sets
/// `temperature_k`; `JUNCTION_LENGTH` is the subset spelling of
/// `junction_length`; `KF`/`AF` set the per-device flicker overrides),
/// plus the stage-b geometry/binning declarations stored on the card:
/// `BINUNIT LMIN LMAX WMIN WMAX PMIN PMAX LVTH0 WVTH0 PVTH0 LK1 WK1 PK1
/// LU0 WU0 PU0` (see the binning bullet below).
/// Brace-expression values (`CGSO={...}`) are never evaluated: for a
/// mapped parameter they are a named parse error.
///
/// Bounds, each a named refusal rather than a silent drop:
///
/// - The `NMOS` and `PMOS` types are accepted and set the card's
///   `kind` (`MosfetKind::Nmos`/`Pmos`, exactly as
///   [`parse_level1_model_card`] routes on the type token); any other
///   type is refused by name. A PMOS `VTH0` is stored as the positive
///   threshold *magnitude* the subset card uses, so the conventional
///   negative BSIM spelling (`VTH0=-0.9`) and the magnitude spelling
///   (`VTH0=0.9`) parse to the same card -- the Level-1 `VTO` rule. All
///   other parameters keep their written values for either polarity:
///   the card's evaluator mirrors the biases for a PMOS card, so `K1`,
///   `ETA0`, `KT1`, etc. are magnitude coefficients in both cases.
/// - `LEVEL`, if present, must be exactly `54` (the ngspice BSIM4 level,
///   used here purely as routing to this parser). The subset declares no
///   BSIM4 version and is not BSIM4-conformant, so any `VERSION` value is
///   refused by name, and `TNOM` is accepted only at the subset's fixed
///   nominal temperature ([`icstudio_models::NOMINAL_TEMPERATURE_K`]).
/// - Geometry/binning declarations: `BINUNIT` is accepted only as `1`
///   or `2` and stored verbatim (any other value refuses by name);
///   `LMIN`/`LMAX`/`WMIN`/`WMAX`/`PMIN`/`PMAX` are stored as written in
///   subset units (m), inert alone; and the nine `VTH0`/`K1`/`U0`
///   binning coefficients (`LVTH0`/`WVTH0`/`PVTH0`, `LK1`/`WK1`/`PK1`,
///   `LU0`/`WU0`/`PU0`) are stored verbatim. No `BINUNIT` conversion is
///   applied anywhere in the subset: the declared range/unit never
///   change an evaluation, zero coefficients are inert, and any
///   nonzero coefficient is refused by name at bind time (see
///   [`Bsim4Subset::binning_refusal`]) instead of being silently dropped
///   by an evaluator with no binning interpolation. Binning
///   coefficients for parameters outside `VTH0`/`K1`/`U0` (e.g. `LVSAT`,
///   `LMLT`/`WMLT`) remain unsupported parameters below.
/// - Selector parameters are named modes, classified against the subset
///   equations (public BSIM4 manual selector table for the `0` meanings):
///   the provably-off values `IGCMOD=0`, `IGBMOD=0`, `RBODYMOD=0`,
///   `TRNQSMOD=0`, `ACNQSMOD=0`, and `RGATEMOD=0` are accepted (the subset
///   has no gate tunnelling, no substrate-resistance network, quasi-static
///   charges with no charge-deficit NQS model, and no gate resistance, so
///   `0` is semantically the subset behaviour and stores nothing); every
///   nonzero value of those, and every value of `CAPMOD`, `MOBMOD`,
///   `NOIMOD`, `FNOIMOD`, `TNOIMOD`, `RDSMOD`, `DIOMOD`, `TEMPMOD`,
///   `PERMOD`, and `GEOMOD`, refuses by name with the subset reason: no
///   value of those selectors is provably the subset's documented
///   equations (Level-1 Ward-Dutton charges, `UA`-degradation mobility,
///   constant `RDS`, depletion-only junctions, fixed-`TNOM` `KT1`/`UTE`
///   temperature law, engine `KF`/`AF` noise, `W·junction_length`
///   junction area), so none is silently mapped onto them.
/// - Any other parameter is an error naming it, in textual card order --
///   the first unsupported parameter in the card is the one named. Real
///   foundry BSIM4 cards (hundreds of binning, geometry, noise, and
///   junction parameters, plus selector modes) therefore refuse wholesale
///   on their first such parameter instead of being partially applied.
///
/// Unlike the single logical line [`parse_level1_model_card`] takes, this
/// parser accepts one logical card spanning `+` continuation lines (the
/// structural SPICE parser joins neither continuations nor `.model`
/// lines, and rejects `.model` directives outright, so -- exactly as for
/// Level-1 -- callers extract `.model` lines with this parser and bind the
/// returned cards by name). Both `key=value` and the spaced `key = value`
/// spellings parse. Bind through a package, as with programmatic cards:
/// `DeviceModel::Bsim4(card)` in a [`DeviceModelPackage`] passed to
/// [`from_netlist_with_model_package`], whose instance `w`/`l` parameters
/// override the card `W`/`L` exactly as for programmatic BSIM4 cards.
pub fn parse_bsim4_model_card(line: &str) -> Result<(String, Bsim4Subset), SimError> {
    let (name, model_type, parameters) = bsim4_model_card_tokens(line)?;
    let kind = if model_type.eq_ignore_ascii_case("nmos") {
        icstudio_models::MosfetKind::Nmos
    } else if model_type.eq_ignore_ascii_case("pmos") {
        icstudio_models::MosfetKind::Pmos
    } else {
        return Err(SimError(format!(
            "unsupported BSIM4-subset model type '{model_type}' for model '{name}'; expected NMOS or PMOS"
        )));
    };
    let is_pmos = kind == icstudio_models::MosfetKind::Pmos;
    let mut card = Bsim4Subset {
        kind,
        ..Bsim4Subset::default()
    };
    for (key, raw) in &parameters {
        match key.as_str() {
            "LEVEL" => {
                let value = bsim4_model_value(&name, key, raw)?;
                if value != 54.0 {
                    return Err(SimError(format!(
                        "unsupported LEVEL={raw} in BSIM4 model '{name}'; only LEVEL=54 (the ngspice BSIM4 level) routes to this parser, and the subset declares no BSIM4 version (it is not BSIM4-conformant)"
                    )));
                }
            }
            "VERSION" => {
                validate_bsim4_version(&name, raw)?;
            }
            "TNOM" => {
                let value = bsim4_model_value(&name, key, raw)?;
                if value != icstudio_models::NOMINAL_TEMPERATURE_K {
                    return Err(SimError(format!(
                        "unsupported TNOM={raw} in BSIM4 model '{name}': the BSIM4-subset nominal temperature is fixed at TNOM={} K and card temperatures are read in kelvin; omit TNOM or set it to that value",
                        icstudio_models::NOMINAL_TEMPERATURE_K
                    )));
                }
            }
            // BINUNIT: a declared binning-unit mode, stored verbatim.
            // Only the two subset spellings (1, 2) are declarations the
            // subset names; no conversion is applied from the declared
            // unit (geometry is stored as written in m, and nonzero
            // binning coefficients refuse at bind time for every unit).
            "BINUNIT" => {
                let value = bsim4_model_value(&name, key, raw)?;
                if value != 1.0 && value != 2.0 {
                    return Err(SimError(format!(
                        "unsupported BSIM4 selector parameter '{key}={raw}' in model '{name}': the BSIM4-subset card accepts BINUNIT only as 1 or 2 (stored verbatim as the declared binning-unit mode, with no unit conversion applied); omit BINUNIT or set it to 1 or 2"
                    )));
                }
                card.binunit = Some(value);
            }
            // Provably-off selectors: value 0 is semantically the subset
            // behaviour (no gate tunnelling, no substrate-resistance
            // network, no charge-deficit NQS model, no gate resistance),
            // so it parses and stores nothing -- the parsed card is the
            // otherwise-equal card without the selector. Any nonzero
            // value selects a mechanism the subset does not implement.
            "IGCMOD" | "IGBMOD" | "RBODYMOD" | "TRNQSMOD" | "ACNQSMOD" | "RGATEMOD" => {
                let value = bsim4_model_value(&name, key, raw)?;
                if value != 0.0 {
                    let mechanism = match key.as_str() {
                        "IGCMOD" => {
                            "gate-to-channel tunnelling current (subset gate current is zero)"
                        }
                        "IGBMOD" => {
                            "gate-to-substrate tunnelling current (subset gate current is zero)"
                        }
                        "RBODYMOD" => {
                            "a substrate resistance network (subset bulk terminal is ideal)"
                        }
                        "TRNQSMOD" => {
                            "a transient charge-deficit NQS model (subset charges are quasi-static Q(V))"
                        }
                        "ACNQSMOD" => {
                            "an AC charge-deficit NQS model (subset AC stamps the conductive point only)"
                        }
                        _ => "a gate resistance (subset gate terminal has no series resistance)",
                    };
                    return Err(SimError(format!(
                        "unsupported BSIM4 selector parameter '{key}={raw}' in model '{name}': the BSIM4-subset card implements no {key} selector (it has no {mechanism}, so only {key}=0 is the subset behaviour); omit {key} or set it to 0"
                    )));
                }
            }
            // Remaining selectors: no value is provably the subset's
            // documented equations, so every value refuses by name with
            // the subset reason for that selector.
            "CAPMOD" | "MOBMOD" | "NOIMOD" | "FNOIMOD" | "TNOIMOD" | "RDSMOD" | "DIOMOD"
            | "TEMPMOD" | "PERMOD" | "GEOMOD" => {
                let reason = match key.as_str() {
                    "CAPMOD" => {
                        "subset charges are the documented Level-1 Ward-Dutton partition, not a BSIM4 CAPMOD charge/CV mode"
                    }
                    "MOBMOD" => {
                        "subset mobility is the documented U0 temperature power law with UA degradation, not a BSIM4 MOBMOD mobility mode"
                    }
                    "NOIMOD" => {
                        "subset noise uses the engine KF/AF flicker and thermal terms, not a BSIM4 NOIMOD noise model"
                    }
                    "FNOIMOD" => {
                        "subset flicker is the engine KF/AF term (with per-device KF/AF overrides), not a BSIM4 FNOIMOD flicker mode"
                    }
                    "TNOIMOD" => {
                        "subset thermal noise is the engine thermal term, not a BSIM4 TNOIMOD charge-based thermal-noise mode"
                    }
                    "RDSMOD" => {
                        "subset RDS is a constant series resistance, not a BSIM4 RDSMOD bias-dependent Rds(V) mode"
                    }
                    "DIOMOD" => {
                        "subset junctions are depletion charges only (CJ/PB), with no BSIM4 DIOMOD junction diode-current model"
                    }
                    "TEMPMOD" => {
                        "subset temperature law is the documented KT1/UTE factors at the fixed TNOM, not a BSIM4 TEMPMOD mode"
                    }
                    "PERMOD" => {
                        "subset junction area is W times junction_length with no PS/PD perimeter for PERMOD to select"
                    }
                    _ => {
                        "subset has no geometry-dependent S/D diffusion parasitics for GEOMOD to select"
                    }
                };
                return Err(SimError(format!(
                    "unsupported BSIM4 selector parameter '{key}={raw}' in model '{name}': the BSIM4-subset card implements no {key} selector ({reason}); omit {key}"
                )));
            }
            // PMOS threshold magnitude (the Level-1 `VTO` rule): the
            // conventional negative BSIM spelling is stored positive.
            "VTH0" => {
                let value = bsim4_model_value(&name, key, raw)?;
                card.vth0 = if is_pmos { value.abs() } else { value };
            }
            "K1" => card.k1 = bsim4_model_value(&name, key, raw)?,
            "ETA0" => card.eta0 = bsim4_model_value(&name, key, raw)?,
            "NFACTOR" => card.nfactor = bsim4_model_value(&name, key, raw)?,
            "U0" => card.u0 = bsim4_model_value(&name, key, raw)?,
            "VSAT" => card.vsat = bsim4_model_value(&name, key, raw)?,
            "LAMBDA" => card.lambda = bsim4_model_value(&name, key, raw)?,
            "W" => card.width = bsim4_model_value(&name, key, raw)?,
            "L" => card.length = bsim4_model_value(&name, key, raw)?,
            "TOXE" => card.toxe = bsim4_model_value(&name, key, raw)?,
            "PHI" => card.phi = bsim4_model_value(&name, key, raw)?,
            "TEMP" => card.temperature_k = bsim4_model_value(&name, key, raw)?,
            "KT1" => card.kt1 = bsim4_model_value(&name, key, raw)?,
            "UTE" => card.ute = bsim4_model_value(&name, key, raw)?,
            "UA" => card.ua = bsim4_model_value(&name, key, raw)?,
            "RDS" => card.rds = bsim4_model_value(&name, key, raw)?,
            "CGSO" => card.cgso = bsim4_model_value(&name, key, raw)?,
            "CGDO" => card.cgdo = bsim4_model_value(&name, key, raw)?,
            "CJ" => card.cj = bsim4_model_value(&name, key, raw)?,
            "PB" => card.pb = bsim4_model_value(&name, key, raw)?,
            "JUNCTION_LENGTH" => card.junction_length = bsim4_model_value(&name, key, raw)?,
            "KF" => card.flicker_kf = Some(bsim4_model_value(&name, key, raw)?),
            "AF" => card.flicker_af = Some(bsim4_model_value(&name, key, raw)?),
            // Declared geometry range: stored as written in subset
            // units (m), inert alone (see Bsim4Subset range fields).
            "LMIN" => card.lmin = Some(bsim4_model_value(&name, key, raw)?),
            "LMAX" => card.lmax = Some(bsim4_model_value(&name, key, raw)?),
            "WMIN" => card.wmin = Some(bsim4_model_value(&name, key, raw)?),
            "WMAX" => card.wmax = Some(bsim4_model_value(&name, key, raw)?),
            "PMIN" => card.pmin = Some(bsim4_model_value(&name, key, raw)?),
            "PMAX" => card.pmax = Some(bsim4_model_value(&name, key, raw)?),
            // VTH0/K1/U0 binning coefficients: stored verbatim. Zero is
            // inert; nonzero is refused by name at bind time (see
            // Bsim4Subset::binning_refusal), never silently dropped.
            "LVTH0" => card.lvth0 = bsim4_model_value(&name, key, raw)?,
            "WVTH0" => card.wvth0 = bsim4_model_value(&name, key, raw)?,
            "PVTH0" => card.pvth0 = bsim4_model_value(&name, key, raw)?,
            "LK1" => card.lk1 = bsim4_model_value(&name, key, raw)?,
            "WK1" => card.wk1 = bsim4_model_value(&name, key, raw)?,
            "PK1" => card.pk1 = bsim4_model_value(&name, key, raw)?,
            "LU0" => card.lu0 = bsim4_model_value(&name, key, raw)?,
            "WU0" => card.wu0 = bsim4_model_value(&name, key, raw)?,
            "PU0" => card.pu0 = bsim4_model_value(&name, key, raw)?,
            other => {
                return Err(SimError(format!(
                    "unsupported BSIM4 model parameter '{other}' in model '{name}'"
                )));
            }
        }
    }
    if let Err(error) = card.validate() {
        return Err(SimError(format!(
            "bsim4 model '{name}' is not a valid card ({error}; check for non-finite or non-physical parameters such as U0<=0, TOXE<=0, UA<0, RDS<0, BINUNIT outside 1..2, or a geometry range with a negative bound or MIN>MAX)"
        )));
    }
    Ok((name, card))
}

/// The numeric value of one mapped BSIM4-subset parameter, named on error
/// (brace expressions and other non-numeric text are refused here, never
/// evaluated).
fn bsim4_model_value(model: &str, key: &str, raw: &str) -> Result<f64, SimError> {
    parse_spice_value(raw).map_err(|error| {
        SimError(format!(
            "invalid BSIM4 model parameter '{key}={raw}' in model '{model}': {error}"
        ))
    })
}

type Bsim4ModelCardTokens = (String, String, Vec<(String, String)>);

/// Splits one BSIM4-subset `.model` card into its name, type, and
/// `(key, raw value)` pairs in textual card order, so the parser's named
/// refusals name the first offending parameter as written. Physical `+`
/// continuation lines are joined into the one logical card first (a
/// second, non-continuation logical line is an error), and both
/// `key=value` and spaced `key = value` spellings are accepted -- `=`,
/// parentheses, and commas are separators, and a `{...}` brace expression
/// scans as one value token. Keys are upper-cased; a repeated key is an
/// error rather than a silent last-wins, as in [`model_card_tokens`].
fn bsim4_model_card_tokens(line: &str) -> Result<Bsim4ModelCardTokens, SimError> {
    let mut logical = String::new();
    for raw_line in line.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('+') {
            if logical.is_empty() {
                return Err(SimError(format!(
                    "BSIM4 model card continuation '{trimmed}' has no previous line"
                )));
            }
            logical.push(' ');
            logical.push_str(rest.trim_start());
            continue;
        }
        if !logical.is_empty() {
            return Err(SimError(format!(
                "BSIM4 model card must be one logical '.model' line (join continuation lines with '+'), got extra line '{trimmed}'"
            )));
        }
        logical.push_str(trimmed);
    }
    let form = "'.model <name> NMOS|PMOS (LEVEL=54 <param>=<value> ...)'";
    if logical.is_empty() {
        return Err(SimError(format!(
            "BSIM4 model card must have the form {form}, got '{}'",
            line.trim()
        )));
    }
    let tokens = bsim4_scan_tokens(&logical)?;
    if tokens.len() < 3 || !tokens[0].eq_ignore_ascii_case(".model") {
        return Err(SimError(format!(
            "BSIM4 model card must have the form {form}, got '{logical}'"
        )));
    }
    let name = tokens[1].clone();
    let model_type = tokens[2].clone();
    let mut parameters = Vec::new();
    let mut seen = BTreeSet::new();
    let mut index = 3;
    while index < tokens.len() {
        // A bare '+' token left by a caller that joined physical lines
        // with whitespace instead of this parser's own joining.
        if tokens[index] == "+" {
            index += 1;
            continue;
        }
        let key_token = &tokens[index];
        if key_token == "="
            || tokens.get(index + 1).map(String::as_str) != Some("=")
            || tokens.get(index + 2).is_none()
        {
            return Err(SimError(format!(
                "invalid BSIM4 model parameter '{key_token}' in model '{name}' (expected key=value)"
            )));
        }
        let key = key_token.to_ascii_uppercase();
        let raw_value = tokens[index + 2].clone();
        index += 3;
        if !seen.insert(key.clone()) {
            return Err(SimError(format!(
                "duplicate BSIM4 model parameter '{key}' in model '{name}'"
            )));
        }
        parameters.push((key, raw_value));
    }
    Ok((name, model_type, parameters))
}

/// Scans one logical `.model` line into tokens: whitespace, parentheses,
/// and commas separate, `=` is a token of its own (so spaced and unspaced
/// `key = value` spellings scan identically), and a `{...}` brace
/// expression is one token, spaces included.
fn bsim4_scan_tokens(logical: &str) -> Result<Vec<String>, SimError> {
    let is_separator = |c: char| c.is_whitespace() || c == '(' || c == ')' || c == ',';
    let mut tokens = Vec::new();
    let mut chars = logical.chars().peekable();
    while let Some(c) = chars.next() {
        if is_separator(c) {
            continue;
        }
        if c == '=' {
            tokens.push("=".to_string());
            continue;
        }
        if c == '{' {
            let mut token = "{".to_string();
            loop {
                match chars.next() {
                    Some('}') => {
                        token.push('}');
                        break;
                    }
                    Some(next) => token.push(next),
                    None => {
                        return Err(SimError(format!(
                            "invalid BSIM4 model parameter '{token}' (unterminated brace expression)"
                        )));
                    }
                }
            }
            tokens.push(token);
            continue;
        }
        let mut token = c.to_string();
        while let Some(&next) = chars.peek() {
            if is_separator(next) || next == '=' || next == '{' {
                break;
            }
            token.push(chars.next().expect("peeked char"));
        }
        tokens.push(token);
    }
    Ok(tokens)
}

/// Parses one diode `.model` line,
/// `.model <name> D (IS=.. N=.. XTI=.. RS=.. CJO=.. M=.. PB=.. TT=..
/// BV=.. IBV=..)`, into its name and [`DiodeModel`] card. Omitted
/// parameters keep the [`DiodeModel::default`] values (every
/// completeness parameter defaults to `0.0` = off). `XTI` is the
/// optional saturation-current temperature exponent in the
/// documented subset power-law form (see [`DiodeModel::xti`]); the
/// full SPICE `EG` band-gap factor is not modelled, so `EG` -- like
/// every other unrecognised parameter -- is an error naming it
/// rather than being silently dropped. `CJO > 0` requires `PB` in
/// `(0, 10]` (see [`DiodeModel::validate`]).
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
            "RS" => model.rs = *value,
            "CJO" => model.cjo = *value,
            "M" => model.m = *value,
            "PB" => model.pb = *value,
            "TT" => model.tt = *value,
            "BV" => model.bv = *value,
            "IBV" => model.ibv = *value,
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
    if !model.rs.is_finite() || model.rs < 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' series resistance RS must be finite and non-negative, got {}",
            model.rs
        )));
    }
    if !model.cjo.is_finite() || model.cjo < 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' zero-bias junction capacitance CJO must be finite and non-negative, got {}",
            model.cjo
        )));
    }
    if !model.pb.is_finite() {
        return Err(SimError(format!(
            "diode model '{name}' built-in potential PB must be finite, got {}",
            model.pb
        )));
    }
    if model.cjo > 0.0 && !(model.pb > 0.0 && model.pb <= 10.0) {
        return Err(SimError(format!(
            "diode model '{name}' built-in potential PB must be in (0, 10] when CJO > 0, got {}",
            model.pb
        )));
    }
    if !model.m.is_finite() || !(0.0..=1.0).contains(&model.m) {
        return Err(SimError(format!(
            "diode model '{name}' junction grading coefficient M must be in [0, 1], got {}",
            model.m
        )));
    }
    if !model.tt.is_finite() || model.tt < 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' transit time TT must be finite and non-negative, got {}",
            model.tt
        )));
    }
    if !model.bv.is_finite() || model.bv < 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' breakdown voltage BV must be finite and non-negative, got {}",
            model.bv
        )));
    }
    if !model.ibv.is_finite() || model.ibv < 0.0 {
        return Err(SimError(format!(
            "diode model '{name}' breakdown current IBV must be finite and non-negative, got {}",
            model.ibv
        )));
    }
    Ok((name, model))
}

/// Validates a BSIM4 `VERSION` parameter (`4.0..=4.8`, such as `4.5`, `4.5.0`,
/// or `4.8.2`), rejecting non-BSIM4 versions such as `3.1`, negative numbers,
/// or non-numeric strings.
fn validate_bsim4_version(model_name: &str, raw: &str) -> Result<(), SimError> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    let parts: Vec<&str> = trimmed.split('.').collect();
    if !(2..=3).contains(&parts.len())
        || parts
            .iter()
            .any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(SimError(format!(
            "unsupported VERSION={raw} in BSIM4 model '{model_name}': expected a BSIM4 version in 4.0..=4.8 (such as 4.5, 4.5.0, or 4.8.2)"
        )));
    }
    let Ok(major) = parts[0].parse::<u32>() else {
        return Err(SimError(format!(
            "unsupported VERSION={raw} in BSIM4 model '{model_name}': expected a BSIM4 version in 4.0..=4.8"
        )));
    };
    let Ok(minor) = parts[1].parse::<u32>() else {
        return Err(SimError(format!(
            "unsupported VERSION={raw} in BSIM4 model '{model_name}': expected a BSIM4 version in 4.0..=4.8"
        )));
    };
    if major != 4 || minor > 8 || (parts.len() == 3 && parts[2].parse::<u32>().is_err()) {
        return Err(SimError(format!(
            "unsupported VERSION={raw} in BSIM4 model '{model_name}': expected a BSIM4 version in 4.0..=4.8 (such as 4.5, 4.5.0, or 4.8.2)"
        )));
    }
    Ok(())
}

/// Extracted `.model` cards from a SPICE deck alongside the cleaned circuit
/// text with claimed `.model` cards (and their `+` continuations) blanked so
/// original line numbers are preserved for downstream structural errors.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExtractedModels {
    pub cleaned_text: String,
    pub diodes: BTreeMap<String, DiodeModel>,
    pub level1: BTreeMap<String, MosfetModel>,
    pub bsim4: BTreeMap<String, Bsim4Subset>,
}

/// Expands `.lib <file> <section>` and `.include <file>` directives in SPICE
/// deck text.
///
/// Paths are resolved relative to `base_dir` (when provided). Only the lines
/// inside `.lib <section> ... .endl` (case-insensitive section match, e.g.
/// `tt`, `ff`, `ss`, `fs`, `sf`) are included from a library file, with nested
/// `.lib` / `.include` calls expanded recursively up to depth 16 and guarded
/// against cycles.
pub fn expand_lib_directives(text: &str, base_dir: Option<&Path>) -> Result<String, SimError> {
    let mut stack: Vec<PathBuf> = Vec::new();
    let mut output = Vec::new();
    expand_lines_into(text, base_dir, &mut stack, &mut output)?;
    Ok(output.join("\n"))
}

fn expand_lines_into(
    text: &str,
    base_dir: Option<&Path>,
    stack: &mut Vec<PathBuf>,
    output: &mut Vec<String>,
) -> Result<(), SimError> {
    const MAX_LIB_DEPTH: usize = 16;
    if stack.len() > MAX_LIB_DEPTH {
        return Err(SimError(format!(
            ".lib include depth exceeded {MAX_LIB_DEPTH} levels"
        )));
    }
    for raw in text.lines() {
        let code = raw.split(';').next().unwrap_or_default().trim();
        if code.is_empty() || code.starts_with('*') {
            output.push(raw.to_string());
            continue;
        }
        let tokens = tokenize_directive(code);
        if tokens.is_empty() {
            output.push(raw.to_string());
            continue;
        }
        if tokens[0].eq_ignore_ascii_case(".endl") {
            return Err(SimError(
                "unexpected '.endl' outside a '.lib' section".to_string(),
            ));
        }
        if tokens[0].eq_ignore_ascii_case(".lib") {
            if tokens.len() != 3 {
                return Err(SimError(format!(
                    ".lib directive requires '.lib <file> <section>', got '{code}'"
                )));
            }
            let file_path = resolve_directive_path(base_dir, &tokens[1]);
            let section_lines = read_lib_section(&file_path, &tokens[2], stack)?;
            let child_base = file_path.parent();
            let canonical = std::fs::canonicalize(&file_path).unwrap_or_else(|_| file_path.clone());
            stack.push(canonical);
            let res = expand_lines_into(&section_lines.join("\n"), child_base, stack, output);
            stack.pop();
            res?;
            continue;
        }
        if tokens[0].eq_ignore_ascii_case(".include") {
            if tokens.len() != 2 {
                return Err(SimError(format!(
                    ".include directive requires '.include <file>', got '{code}'"
                )));
            }
            let file_path = resolve_directive_path(base_dir, &tokens[1]);
            let canonical = std::fs::canonicalize(&file_path).unwrap_or_else(|_| file_path.clone());
            if stack.contains(&canonical) {
                return Err(SimError(format!(
                    "cyclic .include directive referencing '{}'",
                    file_path.display()
                )));
            }
            let content = std::fs::read_to_string(&file_path).map_err(|error| {
                SimError(format!(
                    "cannot read .include file '{}': {error}",
                    file_path.display()
                ))
            })?;
            let child_base = file_path.parent();
            stack.push(canonical);
            let res = expand_lines_into(&content, child_base, stack, output);
            stack.pop();
            res?;
            continue;
        }
        output.push(raw.to_string());
    }
    Ok(())
}

fn resolve_directive_path(base_dir: Option<&Path>, raw_path: &str) -> PathBuf {
    let candidate = Path::new(raw_path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else if let Some(dir) = base_dir {
        dir.join(candidate)
    } else {
        candidate.to_path_buf()
    }
}

fn read_lib_section(
    path: &Path,
    target_section: &str,
    stack: &[PathBuf],
) -> Result<Vec<String>, SimError> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if stack.contains(&canonical) {
        return Err(SimError(format!(
            "cyclic .lib directive referencing '{}'",
            path.display()
        )));
    }
    let content = std::fs::read_to_string(path).map_err(|error| {
        SimError(format!(
            "cannot read .lib file '{}': {error}",
            path.display()
        ))
    })?;
    let mut sections_seen: Vec<String> = Vec::new();
    let mut block_depth = 0usize;
    let mut in_target = false;
    let mut found = false;
    let mut collected = Vec::new();

    for raw in content.lines() {
        let code = raw.split(';').next().unwrap_or_default().trim();
        let tokens = if code.is_empty() || code.starts_with('*') {
            Vec::new()
        } else {
            tokenize_directive(code)
        };
        if block_depth == 0 {
            if tokens
                .first()
                .is_some_and(|head| head.eq_ignore_ascii_case(".lib"))
                && tokens.len() == 2
            {
                let sec = &tokens[1];
                sections_seen.push(sec.clone());
                block_depth = 1;
                if sec.eq_ignore_ascii_case(target_section) {
                    in_target = true;
                    found = true;
                }
            }
            continue;
        }
        if tokens
            .first()
            .is_some_and(|head| head.eq_ignore_ascii_case(".endl"))
        {
            block_depth -= 1;
            if block_depth == 0 {
                in_target = false;
            }
            continue;
        }
        if tokens
            .first()
            .is_some_and(|head| head.eq_ignore_ascii_case(".lib"))
            && tokens.len() == 2
        {
            block_depth += 1;
            if in_target {
                collected.push(raw.to_string());
            }
            continue;
        }
        if in_target {
            collected.push(raw.to_string());
        }
    }

    if block_depth > 0 {
        return Err(SimError(format!(
            "unterminated .lib section in '{}'",
            path.display()
        )));
    }
    if !found {
        let available = if sections_seen.is_empty() {
            "none".to_string()
        } else {
            sections_seen.join(", ")
        };
        return Err(SimError(format!(
            "unknown .lib section '{target_section}' in '{}'; available: {available}",
            path.display()
        )));
    }
    Ok(collected)
}

fn tokenize_directive(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' || c == '\'' {
            let quote = chars.next().unwrap();
            let mut token = String::new();
            for ch in chars.by_ref() {
                if ch == quote {
                    break;
                }
                token.push(ch);
            }
            tokens.push(token);
            continue;
        }
        let mut token = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() {
                break;
            }
            token.push(ch);
            chars.next();
        }
        tokens.push(token);
    }
    tokens
}

/// Extracts diode (`D`), Level-1 (`NMOS`/`PMOS`), and BSIM4 (`NMOS`/`PMOS`
/// with `LEVEL=54`) `.model` cards (including physical `+` continuation lines)
/// from SPICE deck text, blanking claimed lines so structural line numbers
/// are preserved.
pub fn extract_deck_models(text: &str) -> Result<ExtractedModels, SimError> {
    let physical: Vec<&str> = text.lines().collect();
    let mut cleaned: Vec<String> = Vec::with_capacity(physical.len());
    let mut diodes = BTreeMap::new();
    let mut level1 = BTreeMap::new();
    let mut bsim4 = BTreeMap::new();
    let mut index = 0usize;

    while index < physical.len() {
        let raw = physical[index];
        let code = raw.split(';').next().unwrap_or_default();
        let trimmed = code.trim();
        let Some(card_kind) = classify_model_header(trimmed) else {
            cleaned.push(raw.to_string());
            index += 1;
            continue;
        };

        // Gather the logical `.model` card and any physical `+` continuation lines
        // (skipping intervening blank/`*` comment lines only if another `+`
        // continuation line follows them).
        let mut block = vec![code.to_string()];
        let mut end = index + 1;
        while end < physical.len() {
            let mut probe = end;
            while probe < physical.len() {
                let probe_code = physical[probe].split(';').next().unwrap_or_default().trim();
                if probe_code.is_empty() || probe_code.starts_with('*') {
                    probe += 1;
                    continue;
                }
                break;
            }
            if probe < physical.len() {
                let probe_code = physical[probe].split(';').next().unwrap_or_default().trim();
                if probe_code.starts_with('+') {
                    for line in physical.iter().take(probe + 1).skip(end) {
                        block.push(line.split(';').next().unwrap_or_default().to_string());
                    }
                    end = probe + 1;
                    continue;
                }
            }
            break;
        }

        let joined_for_detect = join_continuation_lines(&block);
        match card_kind {
            ModelCardKind::Diode => {
                let (name, card) = parse_diode_model_card(&joined_for_detect)?;
                if diodes.insert(name.clone(), card).is_some() {
                    return Err(SimError(format!("duplicate diode model '{name}'")));
                }
            }
            ModelCardKind::Mosfet => {
                if has_level_54(&joined_for_detect) {
                    let logical_multiline = block.join("\n");
                    let (name, card) = parse_bsim4_model_card(&logical_multiline)?;
                    if bsim4.insert(name.clone(), card).is_some() {
                        return Err(SimError(format!("duplicate BSIM4 model '{name}'")));
                    }
                } else {
                    let (name, card) = parse_level1_model_card(&joined_for_detect)?;
                    if level1.insert(name.clone(), card).is_some() {
                        return Err(SimError(format!("duplicate level-1 model '{name}'")));
                    }
                }
            }
        }
        for _ in index..end {
            cleaned.push(String::new());
        }
        index = end;
    }

    Ok(ExtractedModels {
        cleaned_text: cleaned.join("\n"),
        diodes,
        level1,
        bsim4,
    })
}

/// Folds extracted `.model` cards into `models`, refusing collisions with any
/// existing model name in `models`.
pub fn merge_extracted_models(
    mut models: DeviceModelPackage,
    extracted: &ExtractedModels,
) -> Result<DeviceModelPackage, SimError> {
    for (name, card) in &extracted.diodes {
        if models.models.contains_key(name) {
            return Err(SimError(format!(
                "diode model '{name}' collides with an existing model in model package '{}'",
                models.name
            )));
        }
        models
            .models
            .insert(name.clone(), DeviceModel::Diode(*card));
    }
    for (name, card) in &extracted.level1 {
        if models.models.contains_key(name) {
            return Err(SimError(format!(
                "level-1 model '{name}' collides with an existing model in model package '{}'",
                models.name
            )));
        }
        models
            .models
            .insert(name.clone(), DeviceModel::Level1(*card));
    }
    for (name, card) in &extracted.bsim4 {
        if models.models.contains_key(name) {
            return Err(SimError(format!(
                "BSIM4 model '{name}' collides with an existing model in model package '{}'",
                models.name
            )));
        }
        models
            .models
            .insert(name.clone(), DeviceModel::Bsim4(*card));
    }
    Ok(models)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelCardKind {
    Diode,
    Mosfet,
}

fn classify_model_header(trimmed: &str) -> Option<ModelCardKind> {
    if trimmed.starts_with('*') {
        return None;
    }
    let normalized: String = trimmed
        .chars()
        .map(|c| {
            if c == '(' || c == ')' || c == ',' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut tokens = normalized.split_whitespace();
    if !tokens
        .next()
        .is_some_and(|head| head.eq_ignore_ascii_case(".model"))
    {
        return None;
    }
    let _name = tokens.next()?;
    let model_type = tokens.next()?;
    if model_type.eq_ignore_ascii_case("D") {
        Some(ModelCardKind::Diode)
    } else if model_type.eq_ignore_ascii_case("NMOS") || model_type.eq_ignore_ascii_case("PMOS") {
        Some(ModelCardKind::Mosfet)
    } else {
        None
    }
}

fn join_continuation_lines(lines: &[String]) -> String {
    let mut joined = String::new();
    for raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('+') {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(rest.trim_start());
        } else {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(trimmed);
        }
    }
    joined
}

fn has_level_54(logical: &str) -> bool {
    let normalized: String = logical
        .chars()
        .map(|c| {
            if c == '(' || c == ')' || c == ',' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let spaced_eq = normalized.replace('=', " = ");
    let tokens: Vec<&str> = spaced_eq.split_whitespace().collect();
    let mut i = 3usize;
    while i + 2 < tokens.len() {
        if tokens[i].eq_ignore_ascii_case("LEVEL") && tokens[i + 1] == "=" {
            return tokens[i + 2] == "54";
        }
        i += 1;
    }
    false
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
        // Omitted flicker overrides keep the fall-back-to-global
        // default; present KF/AF parse like every other parameter.
        assert_eq!(card.flicker_kf, None);
        assert_eq!(card.flicker_af, None);
        let (name, card) =
            parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=2e-3 KF=4e-25 AF=2)").unwrap();
        assert_eq!(name, "nch");
        assert_eq!(card.flicker_kf, Some(4.0e-25));
        assert_eq!(card.flicker_af, Some(2.0));
        assert!(card.is_valid());
        // A negative AF alone parses (the per-analysis guard owns
        // it), but a negative KF is rejected by the card validity
        // check with the invalid-card wording.
        let (_, card) = parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=2e-3 AF=-1)").unwrap();
        assert_eq!(card.flicker_af, Some(-1.0));
        let error = parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=2e-3 KF=-1)").unwrap_err();
        println!("level-1 KF<0 rejection: {}", error.0);
        assert!(
            error.0.contains("level-1 model 'nch' is not a valid card"),
            "{error}"
        );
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

        // Completeness parameters parse (SPICE suffixes included) and
        // omitted ones keep the 0.0 (off) defaults.
        let (_, card) = parse_diode_model_card(
            ".model dmod D (IS=1e-14 RS=10 CJO=2p M=0.5 PB=0.8 TT=1n BV=5 IBV=1m)",
        )
        .unwrap();
        assert_eq!(card.rs, 10.0);
        assert_eq!(card.cjo, 2.0e-12);
        assert_eq!(card.m, 0.5);
        assert_eq!(card.pb, 0.8);
        assert_eq!(card.tt, 1.0e-9);
        assert_eq!(card.bv, 5.0);
        assert_eq!(card.ibv, 1.0e-3);
        card.validate().unwrap();

        // Invalid completeness combinations refuse by name.
        let error = parse_diode_model_card(".model dmod D (CJO=2p)").unwrap_err();
        assert!(
            error
                .0
                .contains("built-in potential PB must be in (0, 10] when CJO > 0"),
            "{error}"
        );
        for line in [
            ".model dmod D (RS=-1)",
            ".model dmod D (CJO=-2p PB=0.8)",
            ".model dmod D (M=1.5)",
            ".model dmod D (TT=-1n)",
            ".model dmod D (BV=-5)",
            ".model dmod D (IBV=-1m)",
            ".model dmod D (CJO=2p PB=0)",
            ".model dmod D (CJO=2p PB=11)",
        ] {
            assert!(parse_diode_model_card(line).is_err(), "{line}");
        }
    }

    fn diode_model_map() -> BTreeMap<String, DiodeModel> {
        let (_, card) = parse_diode_model_card(".model dmod D (IS=1e-14 N=1)").unwrap();
        BTreeMap::from([("dmod".to_string(), card)])
    }

    /// The default-accuracy Newton band for a voltage of this magnitude:
    /// the moderate mode's `vntol + reltol * |v|` step tolerance
    /// (`AccuracyMode::Moderate`: 1e-9 V + 1e-6 relative).
    fn newton_band(volts: f64) -> f64 {
        1e-9 + 1e-6 * volts.abs()
    }

    /// Closed-form diode voltage for a forced total current with a
    /// parallel resistor: KCL at the output node gives the diode current
    /// `Id = I_src - Vd/Rp`, and inverting the Shockley law gives
    /// `Vd = N*Vt*ln(Id/Is + 1)`. Solved by fixed-point iteration (the
    /// contraction factor `Vt/(Rp*Id)` is ~1e-5 here, so a few rounds
    /// settle it to machine precision).
    fn expected_diode_voltage(is: f64, vt: f64, i_src: f64, rp: f64) -> f64 {
        let mut vd = vt * (i_src / is + 1.0).ln();
        for _ in 0..10 {
            vd = vt * ((i_src - vd / rp) / is + 1.0).ln();
        }
        vd
    }

    /// Operating point of the bound detector: a 1 mA current source into
    /// the diode, with a 1 Mohm parallel resistor.
    ///
    /// The parallel resistor is a Newton aid, recorded deliberately: a
    /// bare current-source/diode node has no conductance but the diode's
    /// vanishing conductance at zero bias and the 1e-12 gmin shunt, so
    /// the first Newton step is ~I/gmin (~1e9 V at 1 mA) and the engine's
    /// relative voltage tolerance falsely accepts it (measured vd =
    /// 7.2e8 V for the bare topology) instead of falling back to gmin
    /// stepping. With 1 Mohm in parallel the direct attempt fails
    /// cleanly and the gmin ladder tracks the operating point; the
    /// resistor draws ~0.65 uA (0.065% of the forced current), which
    /// [`expected_diode_voltage`] accounts for exactly.
    fn detector_voltage(diode_line: &str) -> f64 {
        let text = format!(
            "diode detector\n.subckt top out 0\nI1 out 0 1m\n{diode_line}\nR1 out 0 1meg\n.ends top\n"
        );
        let netlist = icstudio_netlist::SpiceParser::parse(&text).unwrap();
        let circuit = from_netlist(&netlist, &BTreeMap::new(), &diode_model_map()).unwrap();
        circuit.operating_point().unwrap().voltage("out").unwrap()
    }

    #[test]
    fn netlist_diode_operating_point_matches_the_shockley_closed_form() {
        let vd = detector_voltage("D1 out 0 dmod");

        let model = DiodeModel::default();
        let vt = model.emission * model.thermal_voltage;
        let expected = expected_diode_voltage(model.saturation_current, vt, 1e-3, 1e6);
        // The closed form is the un-limited exponential, so the solution
        // must sit below the limiter's critical voltage for it to apply.
        let vcrit = vt * (vt / (2.0_f64.sqrt() * model.saturation_current)).ln();
        assert!(vd < vcrit, "vd {vd} must be below vcrit {vcrit}");
        assert!(
            (vd - expected).abs() <= newton_band(expected),
            "vd {vd} vs closed form {expected} outside the Newton band"
        );
    }

    #[test]
    fn netlist_diode_transient_matches_the_direct_circuit() {
        // The same circuit built by hand with `Circuit::diode` must trace
        // the bound one sample for sample.
        let text = "diode tran\n.subckt top in out 0\n\
                    V1 in 0 PWL(0,0,1u,5,2u,5)\nR1 in out 1k\nD1 out 0 dmod\nC1 out 0 1p\n\
                    .ends top\n";
        let netlist = icstudio_netlist::SpiceParser::parse(text).unwrap();
        let bound = from_netlist(&netlist, &BTreeMap::new(), &diode_model_map()).unwrap();

        let mut reference = Circuit::new();
        let input = reference.node("in");
        let output = reference.node("out");
        let ground = reference.ground();
        reference.voltage_waveform(
            "V1",
            input,
            ground,
            Waveform::pwl(vec![(0.0, 0.0), (1e-6, 5.0), (2e-6, 5.0)]).unwrap(),
        );
        reference.resistor("R1", input, output, 1000.0);
        reference.diode("D1", output, ground, DiodeModel::default());
        reference.capacitor("C1", output, ground, 1e-12);

        let bound_solution = bound.transient(0.05e-6, 2e-6).unwrap();
        let reference_solution = reference.transient(0.05e-6, 2e-6).unwrap();
        assert_eq!(bound_solution.times, reference_solution.times);
        for node in ["in", "out"] {
            let bound_trace = &bound_solution.traces[node];
            let reference_trace = &reference_solution.traces[node];
            assert_eq!(bound_trace.len(), reference_trace.len(), "{node}");
            for (index, (&actual, &expected)) in bound_trace.iter().zip(reference_trace).enumerate()
            {
                assert!(
                    (actual - expected).abs() <= 1e-6 * expected.abs().max(1.0),
                    "{node} sample {index} (t={}): bound {actual} vs direct {expected}",
                    bound_solution.times[index]
                );
            }
        }
        // The trace is not a constant: the diode-clamped node rises toward
        // the clamped voltage over the ramp.
        let out = &bound_solution.traces["out"];
        assert!(out[out.len() - 1] > out[0], "diode node must rise: {out:?}");
    }

    #[test]
    fn netlist_diode_area_scales_the_saturation_current() {
        // area=2 doubles Is, so at the same forced current the diode
        // voltage drops by N*Vt*ln(2) (up to the parallel resistor's
        // ~1e-5 relative correction and the negligible `+1` in the
        // closed form at these currents; see `detector_voltage`).
        let plain = detector_voltage("D1 out 0 dmod");
        let doubled = detector_voltage("D1 out 0 dmod area=2");

        let model = DiodeModel::default();
        let vt = model.emission * model.thermal_voltage;
        let expected_plain = expected_diode_voltage(model.saturation_current, vt, 1e-3, 1e6);
        let expected_doubled =
            expected_diode_voltage(2.0 * model.saturation_current, vt, 1e-3, 1e6);
        assert!(
            (plain - expected_plain).abs() <= newton_band(expected_plain),
            "plain vd {plain} vs {expected_plain}"
        );
        assert!(
            (doubled - expected_doubled).abs() <= newton_band(expected_doubled),
            "area=2 vd {doubled} vs {expected_doubled}"
        );
        let shift = plain - doubled;
        let expected_shift = vt * 2.0_f64.ln();
        // The vt*ln2 figure neglects the parallel resistor: the exact
        // shift of the two closed-form roots differs from it by about
        // `Vt * Vt/(Rp*Id)` (the resistor takes a slightly larger share
        // at the lower doubled-area voltage). The band covers both
        // operating points' Newton bands plus that derived correction.
        let approx_correction = vt * (vt / (1e6 * 1e-3));
        let shift_band = 2.0 * newton_band(expected_plain) + approx_correction;
        assert!(
            (shift - expected_shift).abs() <= shift_band,
            "area shift {shift} vs N*Vt*ln2 {expected_shift} (band {shift_band})"
        );
    }

    #[test]
    fn netlist_diode_unknown_model_and_invalid_area_are_named() {
        let detector = |diode_line: &str| {
            let text = format!(
                "diode detector\n.subckt top out 0\nI1 out 0 1m\n{diode_line}\n.ends top\n"
            );
            let netlist = icstudio_netlist::SpiceParser::parse(&text).unwrap();
            from_netlist(&netlist, &BTreeMap::new(), &diode_model_map())
        };

        // Unknown model name: the MOSFET lookup's named-error wording.
        let error = detector("D1 out 0 nosuch").unwrap_err();
        assert!(
            error
                .0
                .contains("unknown diode model 'nosuch' for instance 'D1'"),
            "{error}"
        );

        // Invalid areas name the instance and the `area` parameter.
        for raw in ["0", "-1", "abc"] {
            let error = detector(&format!("D1 out 0 dmod area={raw}")).unwrap_err();
            assert!(
                error.0.contains("instance 'D1'") && error.0.contains("'area'"),
                "area={raw}: {error}"
            );
            assert!(error.0.contains(raw), "area={raw}: {error}");
        }
    }

    #[test]
    fn package_entry_points_name_an_unknown_diode_model() {
        // Slice B: the package entry points derive the diode map from
        // the package's `DeviceModel::Diode` cards, so a diode whose
        // model name has no diode card in the package (here the package
        // carries only an `nmos` MOSFET card) still fails at bind time
        // by name rather than defaulting. The known-package-diode half
        // is `package_entry_points_bind_a_package_diode` below.
        let text = "diode detector\n.subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n";
        let netlist = icstudio_netlist::SpiceParser::parse(text).unwrap();
        let models = icstudio_models::DeviceModelPackage::new(
            "pkg",
            false,
            vec![(
                "nmos".to_string(),
                icstudio_models::DeviceModel::Level1(MosfetModel::nmos(0.4, 1e-3)),
            )],
        )
        .unwrap();
        let error = from_netlist_with_model_package(&netlist, &models).unwrap_err();
        assert!(
            error
                .0
                .contains("unknown diode model 'dmod' for instance 'D1'"),
            "{error}"
        );
        let error = from_netlist_with_verilog_a(&netlist, &models, &BTreeMap::new()).unwrap_err();
        assert!(
            error
                .0
                .contains("unknown diode model 'dmod' for instance 'D1'"),
            "{error}"
        );
    }

    #[test]
    fn package_entry_points_bind_a_package_diode() {
        // A package carrying a `DeviceModel::Diode` card binds through
        // both package entry points. Bare topology (1 mA current source
        // straight into the diode, no parallel resistor), which the
        // pnjlim limiting now converges: the operating point must match
        // the Shockley closed form for the *package* card (emission
        // 1.5, so `vt` differs from the default card's) and sit below
        // `vcrit` plus one `vt` of margin.
        let card = DiodeModel {
            emission: 1.5,
            ..DiodeModel::default()
        };
        let models = icstudio_models::DeviceModelPackage::new(
            "pkg",
            false,
            vec![(
                "dmod".to_string(),
                icstudio_models::DeviceModel::Diode(card),
            )],
        )
        .unwrap();
        let text = "diode detector\n.subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n";
        let netlist = icstudio_netlist::SpiceParser::parse(text).unwrap();

        let vt = card.emission * card.thermal_voltage;
        let expected = vt * (1e-3 / card.saturation_current + 1.0).ln();
        let vcrit = vt * (vt / (2.0_f64.sqrt() * card.saturation_current)).ln();
        let check = |vd: f64, entry: &str| {
            assert!(
                vd.abs() < vcrit + vt,
                "{entry}: vd {vd} must be sane (< vcrit {vcrit} + vt {vt}); \
                 expected closed form {expected}"
            );
            assert!(
                (vd - expected).abs() <= newton_band(expected),
                "{entry}: vd {vd} vs closed form {expected} outside the Newton band"
            );
        };

        let circuit = from_netlist_with_model_package(&netlist, &models).unwrap();
        let vd_package = circuit.operating_point().unwrap().voltage("out").unwrap();
        check(vd_package, "from_netlist_with_model_package");

        // The Verilog-A entry derives the same diode map (empty
        // registry): the same closed form, reached identically.
        let circuit = from_netlist_with_verilog_a(&netlist, &models, &BTreeMap::new()).unwrap();
        let vd_verilog_a = circuit.operating_point().unwrap().voltage("out").unwrap();
        check(vd_verilog_a, "from_netlist_with_verilog_a");
        assert_eq!(vd_verilog_a, vd_package);
    }

    #[test]
    fn bsim4_version_4_0_to_4_8_parses_and_simulates_sky130_inverter() {
        for version in ["4.0", "4.5", "4.5.0", "4.8", "4.8.2"] {
            let deck = format!(
                "sky130 inv\n\
                 .model sky_n nmos (LEVEL=54 VERSION={version} VTH0=0.45 U0=400 TOXE=4.15n K1=0.5)\n\
                 .model sky_p pmos (LEVEL=54 VERSION={version} VTH0=-0.45 U0=200 TOXE=4.15n K1=0.5)\n\
                 .subckt inv out in 0\n\
                 VDD vdd 0 1.8\n\
                 VIN in 0 0\n\
                 MP out in vdd vdd sky_p w=2u l=0.15u\n\
                 MN out in 0 0 sky_n w=1u l=0.15u\n\
                 CL out 0 10f\n\
                 .ends inv\n"
            );
            let extracted = extract_deck_models(&deck).unwrap();
            assert_eq!(extracted.bsim4.len(), 2, "version {version}");
            let netlist = icstudio_netlist::SpiceParser::parse(&extracted.cleaned_text).unwrap();
            let pkg =
                merge_extracted_models(DeviceModelPackage::open_demo_level1(), &extracted).unwrap();
            let mut circuit = from_netlist_with_model_package(&netlist, &pkg).unwrap();
            let op_low_in = circuit.operating_point().unwrap();
            assert!(
                op_low_in.voltage("out").unwrap() > 1.6,
                "version {version} V(in)=0 => out={}",
                op_low_in.voltage("out").unwrap()
            );
            circuit.set_named_source_dc("VIN", 1.8).unwrap();
            let op_high_in = circuit.operating_point().unwrap();
            assert!(
                op_high_in.voltage("out").unwrap() < 0.2,
                "version {version} V(in)=1.8 => out={}",
                op_high_in.voltage("out").unwrap()
            );
        }

        for bad_version in ["3.1", "-4.5", "4.9", "5.0", "abc"] {
            let err = parse_bsim4_model_card(&format!(
                ".model bad nmos LEVEL=54 VERSION={bad_version} VTH0=0.45"
            ))
            .unwrap_err()
            .to_string();
            assert!(
                err.contains(&format!("VERSION={bad_version}")),
                "{bad_version}: {err}"
            );
        }
    }

    #[test]
    fn lib_directive_loads_process_corners_tt_ff_ss_fs_sf_and_rejects_bad_sections() {
        let dir = std::env::temp_dir().join(format!("icstudio-lib-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let lib_file = dir.join("corners.lib");
        std::fs::write(
            &lib_file,
            "* Corner library\n\
             .lib tt\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.45 U0=400)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.45 U0=200)\n\
             .endl tt\n\
             .lib ff\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.35 U0=480)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.35 U0=240)\n\
             .endl ff\n\
             .lib ss\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.55 U0=320)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.55 U0=160)\n\
             .endl ss\n\
             .lib fs\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.35 U0=480)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.55 U0=160)\n\
             .endl fs\n\
             .lib sf\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.55 U0=320)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.35 U0=240)\n\
             .endl sf\n",
        )
        .unwrap();

        let mut vouts = BTreeMap::new();
        for corner in ["tt", "ff", "ss", "fs", "sf"] {
            let deck = format!(
                "corner inv\n\
                 .lib \"corners.lib\" {corner}\n\
                 .subckt inv out in 0\n\
                 VDD vdd 0 1.8\n\
                 VIN in 0 0.9\n\
                 MP out in vdd vdd pcorner w=2u l=0.15u\n\
                 MN out in 0 0 ncorner w=1u l=0.15u\n\
                 .ends inv\n"
            );
            let expanded = expand_lib_directives(&deck, Some(&dir)).unwrap();
            let extracted = extract_deck_models(&expanded).unwrap();
            let netlist = icstudio_netlist::SpiceParser::parse(&extracted.cleaned_text).unwrap();
            let pkg =
                merge_extracted_models(DeviceModelPackage::open_demo_level1(), &extracted).unwrap();
            let circuit = from_netlist_with_model_package(&netlist, &pkg).unwrap();
            let vout = circuit.operating_point().unwrap().voltage("out").unwrap();
            vouts.insert(corner, vout);
        }
        // FS (fast NMOS / slow PMOS) pulls mid-input inverter output lowest;
        // SF (slow NMOS / fast PMOS) pulls it highest.
        assert!(
            vouts["fs"] < vouts["tt"] && vouts["tt"] < vouts["sf"],
            "{vouts:?}"
        );
        assert!(vouts["ff"] != vouts["ss"], "{vouts:?}");

        let missing_sec = expand_lib_directives(".lib corners.lib xx\n", Some(&dir))
            .unwrap_err()
            .to_string();
        assert!(
            missing_sec.contains("unknown .lib section 'xx'"),
            "{missing_sec}"
        );
        let missing_file = expand_lib_directives(".lib missing.lib tt\n", Some(&dir))
            .unwrap_err()
            .to_string();
        assert!(
            missing_file.contains("cannot read .lib file"),
            "{missing_file}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn misspelled_duplicate_and_unknown_instance_parameters_are_rejected() {
        let pkg = DeviceModelPackage::open_demo_level1();
        for (line, expected) in [
            ("M1 d g 0 0 nmos widht=2u l=1u", "unknown parameter 'widht'"),
            ("M1 d g 0 0 nmos w=2u len=1u", "unknown parameter 'len'"),
            (
                "M1 d g 0 0 nmos w=2u W=3u",
                "duplicate parameter 'w' (already set as 'W')",
            ),
            ("D1 d 0 diode mult=2", "unknown parameter 'mult'"),
            ("R1 d 0 1k val=2k", "unknown parameter 'val'"),
            ("C1 d 0 1p ic=0", "unknown parameter 'ic'"),
        ] {
            let text = format!("param check\n.subckt top d g 0\n{line}\n.ends top\n");
            let netlist = icstudio_netlist::SpiceParser::parse(&text).unwrap();
            let err = from_netlist_with_model_package(&netlist, &pkg)
                .unwrap_err()
                .to_string();
            assert!(err.contains(expected), "{line}: {err}");
        }
    }
}
