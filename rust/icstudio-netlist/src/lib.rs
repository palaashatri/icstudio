//! A simulator-neutral structural netlist: a title, a top circuit, and
//! subcircuit definitions, with a bounded SPICE parser and canonical writer.
//!
//! Values remain strings; there are no units, device equations, or model
//! semantics. Rust port of `dev.icstudio.netlist` per ADR-0002, conformance-first
//! against the recorded `oracle/netlist` corpus. No `unsafe`.
//!
//! Two further bounded interop subsets lower to the same IR: CDL
//! ([`cdl::CdlParser`] / [`cdl::CdlWriter`]) and Spectre
//! ([`spectre::SpectreParser`] / [`spectre::SpectreWriter`]). See those modules
//! for the exact grammar accepted and rejected.

use std::collections::{BTreeMap, BTreeSet};

pub mod cdl;
pub mod spectre;

pub use cdl::parse as parse_cdl;
pub use cdl::{CdlParser, CdlWriter};
pub use spectre::parse as parse_spectre;
pub use spectre::{SpectreParser, SpectreWriter};

/// Netlist error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlistError(pub String);

impl std::fmt::Display for NetlistError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NetlistError {}

fn invalid(message: impl Into<String>) -> NetlistError {
    NetlistError(message.into())
}

/// Structural device classes recognised by the M1 SPICE scaffold.
///
/// `CurrentSource` (`I`, canonical name `current_source`) is an extension
/// beyond the frozen `schemas/schematic-v1.txt` enumeration, which lists
/// only `resistor`, `capacitor`, `voltage_source`, and `mosfet`; the schema
/// is frozen, so the extension is documented here rather than in the schema.
/// The GUI device palette in `icstudio-ui` offers a current source
/// (`DevicePalette::CurrentSource`); instances can equally be created
/// through the structural/schematic IRs directly.
///
/// `Diode` (`D`, canonical name `diode`) is a further extension of exactly
/// the same kind, likewise documented here rather than in the frozen
/// schema: the SPICE parser accepts `D<name> anode cathode <model>` with
/// two terminals and an optional `area=<value>` instance parameter (a bare
/// positional area token is rejected by the shared `key=value` parameter
/// rule, a deliberate divergence from textbook SPICE). The CDL/Spectre
/// subsets deliberately do not gain a `D` designator -- Spectre spells the
/// diode differently -- so the shared CDL/Spectre helper rejects `D` as
/// before; the diode spelling is SPICE-only. The parser carries `area`
/// as a string parameter like every other parameter; scaling the model
/// is the spice binder's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Resistor,
    Capacitor,
    VoltageSource,
    CurrentSource,
    Diode,
    Mosfet,
    Subcircuit,
}

impl DeviceKind {
    pub fn canonical_name(self) -> &'static str {
        match self {
            DeviceKind::Resistor => "resistor",
            DeviceKind::Capacitor => "capacitor",
            DeviceKind::VoltageSource => "voltage_source",
            DeviceKind::CurrentSource => "current_source",
            DeviceKind::Diode => "diode",
            DeviceKind::Mosfet => "mosfet",
            DeviceKind::Subcircuit => "subcircuit",
        }
    }
}

/// One structural device or subcircuit instance; values are strings with no electrical semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub name: String,
    pub kind: DeviceKind,
    pub terminals: Vec<String>,
    pub model_or_value: String,
    pub parameters: BTreeMap<String, String>,
    pub source_line: usize,
}

/// A subcircuit definition with ports, nets, parameters, and instances in canonical order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Circuit {
    name: String,
    ports: Vec<String>,
    nets: BTreeSet<String>,
    parameters: BTreeMap<String, String>,
    instances: BTreeMap<String, Instance>,
}

impl Circuit {
    fn new(name: String, ports: Vec<String>) -> Self {
        let nets = ports.iter().cloned().collect();
        Circuit {
            name,
            ports,
            nets,
            parameters: BTreeMap::new(),
            instances: BTreeMap::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    pub fn nets(&self) -> &BTreeSet<String> {
        &self.nets
    }

    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    pub fn instances(&self) -> &BTreeMap<String, Instance> {
        &self.instances
    }

    fn put_parameter(&mut self, parameter: String, value: String) {
        self.parameters.insert(parameter, value);
    }

    /// Adds an instance, returning `false` when the name is already present.
    fn add_instance(&mut self, instance: Instance) -> bool {
        for net in &instance.terminals {
            self.nets.insert(net.clone());
        }
        match self.instances.get(&instance.name) {
            Some(_) => false,
            None => {
                self.instances.insert(instance.name.clone(), instance);
                true
            }
        }
    }

    fn validate(&self) -> Result<(), NetlistError> {
        validate_name("circuit", &self.name)?;
        for port in &self.ports {
            validate_name("port", port)?;
            if !self.nets.contains(port) {
                return Err(invalid(format!(
                    "port '{port}' is not present in circuit nets"
                )));
            }
        }
        for (key, instance) in &self.instances {
            if *key != instance.name {
                return Err(invalid(format!("instance map key '{key}' is inconsistent")));
            }
            validate_name("instance", &instance.name)?;
            if instance.terminals.is_empty() {
                return Err(invalid(format!(
                    "instance '{}' has no terminals",
                    instance.name
                )));
            }
            for net in &instance.terminals {
                if !self.nets.contains(net) {
                    return Err(invalid(format!(
                        "instance '{}' references missing net '{net}'",
                        instance.name
                    )));
                }
            }
        }
        Ok(())
    }
}

/// A simulator-neutral structural netlist: a title, a top circuit, and subcircuit definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Netlist {
    title: String,
    top: String,
    circuits: BTreeMap<String, Circuit>,
    /// Nets declared global (CDL `*.GLOBAL`, Spectre `global`). Empty for SPICE input.
    globals: BTreeSet<String>,
}

impl Netlist {
    fn new(title: String, top: String) -> Self {
        Netlist {
            title,
            top,
            circuits: BTreeMap::new(),
            globals: BTreeSet::new(),
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn top(&self) -> &str {
        &self.top
    }

    pub fn circuits(&self) -> &BTreeMap<String, Circuit> {
        &self.circuits
    }

    /// Global net names declared by the source format, in sorted order.
    pub fn globals(&self) -> &BTreeSet<String> {
        &self.globals
    }

    fn put_circuit(&mut self, circuit: Circuit) {
        self.circuits.insert(circuit.name.clone(), circuit);
    }

    /// The hierarchy under `top` as one circuit of primitive devices.
    ///
    /// Instance `M` and net `n` inside subcircuit instance `X1` become `X1.M`
    /// and `X1.n`; ground (`0`) and declared globals keep their names. A call
    /// to a name with no definition here stays as it is, for the caller to
    /// resolve or refuse. Fails on a port count that differs, recursion, or
    /// parameters on a subcircuit or its instance, which are not evaluated.
    pub fn flatten_from(&self, top: &str) -> Result<Netlist, NetlistError> {
        self.flatten_except(top, &BTreeSet::new())
    }

    /// [`Netlist::flatten_from`], leaving calls to `opaque` names as they are
    /// even when a subcircuit of that name is defined.
    pub fn flatten_except(
        &self,
        top: &str,
        opaque: &BTreeSet<&str>,
    ) -> Result<Netlist, NetlistError> {
        let root = self
            .circuits
            .get(top)
            .ok_or_else(|| invalid(format!("top circuit '{top}' does not exist")))?;
        let mut flat = Circuit::new(root.name.clone(), root.ports.clone());
        flat.parameters = root.parameters.clone();
        // Internal names must stay distinct from the top circuit's own nets
        // and from every declared global, wherever it is used.
        let mut walk = Walk {
            opaque,
            taken: root.nets.union(&self.globals).cloned().collect(),
            calls: 0,
        };
        self.flatten_into(&mut flat, root, "", &BTreeMap::new(), &mut walk, 0)?;
        let mut netlist = Netlist::new(self.title.clone(), top.to_string());
        netlist.globals = self.globals.clone();
        netlist.put_circuit(flat);
        netlist.validate()?;
        Ok(netlist)
    }

    /// [`Netlist::flatten_from`] the top circuit.
    pub fn flatten(&self) -> Result<Netlist, NetlistError> {
        self.flatten_from(&self.top)
    }

    fn flatten_into(
        &self,
        flat: &mut Circuit,
        circuit: &Circuit,
        path: &str,
        ports: &BTreeMap<&str, String>,
        walk: &mut Walk<'_>,
        depth: usize,
    ) -> Result<(), NetlistError> {
        let is_internal = |name: &str| {
            !(path.is_empty()
                || ports.contains_key(name)
                || name == "0"
                || self.globals.contains(name))
        };
        // Dots are legal in names, so two different nets can spell the same.
        for name in circuit.nets.iter().filter(|name| is_internal(name)) {
            let inner = format!("{path}{name}");
            if !walk.taken.insert(inner.clone()) {
                return Err(invalid(format!(
                    "two different nets would both be named '{inner}' when flattened"
                )));
            }
        }
        let net = |name: &str| -> String {
            match ports.get(name) {
                Some(outer) => outer.clone(),
                None if is_internal(name) => format!("{path}{name}"),
                None => name.to_string(),
            }
        };
        for instance in circuit.instances.values() {
            let name = format!("{path}{}", instance.name);
            let outer = instance
                .terminals
                .iter()
                .map(|terminal| net(terminal))
                .collect::<Vec<_>>();
            let child = (instance.kind == DeviceKind::Subcircuit
                && !walk.opaque.contains(instance.model_or_value.as_str()))
            .then(|| self.circuits.get(&instance.model_or_value))
            .flatten();
            let Some(child) = child else {
                if flat.instances.len() >= MAX_FLAT_INSTANCES {
                    return Err(invalid(format!(
                        "flattened netlist exceeds {MAX_FLAT_INSTANCES} devices"
                    )));
                }
                validate_name("instance", &name)?;
                let mut device = instance.clone();
                device.name = name.clone();
                device.terminals = outer;
                if !flat.add_instance(device) {
                    return Err(invalid(format!("duplicate instance '{name}'")));
                }
                continue;
            };
            walk.calls += 1;
            if walk.calls > MAX_FLAT_INSTANCES {
                return Err(invalid(format!(
                    "flattening expands more than {MAX_FLAT_INSTANCES} subcircuit calls"
                )));
            }
            if depth >= MAX_DEPTH {
                return Err(invalid(format!(
                    "subcircuits nest deeper than {MAX_DEPTH} at '{name}' (recursion?)"
                )));
            }
            if !instance.parameters.is_empty() || !child.parameters.is_empty() {
                return Err(invalid(format!(
                    "instance '{name}': subcircuit parameters are not evaluated in netlist files"
                )));
            }
            if outer.len() != child.ports.len() {
                return Err(invalid(format!(
                    "instance '{name}' connects {} nets to '{}', which has {} ports",
                    outer.len(),
                    child.name,
                    child.ports.len()
                )));
            }
            let inner: BTreeMap<&str, String> =
                child.ports.iter().map(String::as_str).zip(outer).collect();
            self.flatten_into(flat, child, &format!("{name}."), &inner, walk, depth + 1)?;
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), NetlistError> {
        if self.title.chars().any(char::is_control) {
            return Err(invalid("netlist title contains control characters"));
        }
        if !self.circuits.contains_key(&self.top) {
            return Err(invalid(format!(
                "top circuit '{}' does not exist",
                self.top
            )));
        }
        for global in &self.globals {
            validate_name("global net", global)?;
        }
        for (key, circuit) in &self.circuits {
            if *key != circuit.name {
                return Err(invalid(format!("circuit map key '{key}' is inconsistent")));
            }
            circuit.validate()?;
        }
        Ok(())
    }
}

/// State shared by every level of one flattening.
struct Walk<'a> {
    opaque: &'a BTreeSet<&'a str>,
    /// Net names already in use in the flat circuit.
    taken: BTreeSet<String>,
    /// Subcircuit calls expanded so far.
    calls: usize,
}

/// Deepest subcircuit nesting [`Netlist::flatten`] follows.
const MAX_DEPTH: usize = 32;
/// Most devices [`Netlist::flatten`] produces.
const MAX_FLAT_INSTANCES: usize = 100_000;

fn validate_name(kind: &str, value: &str) -> Result<(), NetlistError> {
    if value.is_empty()
        || value.len() > 128
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid(format!("{kind} name '{value}' is invalid")));
    }
    Ok(())
}

/// Bounded structural SPICE parser for the M1 scaffold.
///
/// Supports one level of `.subckt`/`.ends`, `.param`, and the R, C, V, I, D,
/// M, and X device designators. Values remain strings; no units, device
/// equations, or model semantics. `I<name> n+ n- <value>` mirrors `V`: two
/// terminals plus a value token (a single-token `PWL(...)` literal, with no
/// spaces, also survives as the value token, exactly as for `V`).
/// `D<name> anode cathode <model>` likewise takes two terminals plus a
/// model token; an instance area is accepted only as `area=<value>` (see
/// [`DeviceKind`]).
pub struct SpiceParser;

impl SpiceParser {
    pub fn parse(input: &str) -> Result<Netlist, NetlistError> {
        let mut title = String::new();
        let mut pending = PendingNetlist::default();
        for (index, raw) in input.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('*') {
                continue;
            }
            if title.is_empty() && !line.starts_with('.') {
                title.push_str(line);
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let Some(head) = tokens.first().copied() else {
                continue;
            };
            if head.eq_ignore_ascii_case(".subckt") {
                pending.open_circuit(&tokens, line_number)?;
            } else if head.eq_ignore_ascii_case(".ends") {
                pending.close_circuit(line_number)?;
            } else if head.eq_ignore_ascii_case(".param") {
                pending.add_parameters(&tokens, line_number)?;
            } else if line.starts_with('.') {
                return Err(invalid(format!(
                    "unsupported SPICE directive '{head}' at line {line_number}"
                )));
            } else {
                let instance = parse_instance(&tokens, line_number)?;
                pending.add_instance(instance, line_number)?;
            }
        }
        pending.finish()?;
        let mut netlist = Netlist::new(title, pending.top.expect("finish checked top"));
        for circuit in pending.circuits {
            netlist.put_circuit(circuit);
        }
        netlist.validate()?;
        Ok(netlist)
    }
}

fn parse_instance(tokens: &[&str], line_number: usize) -> Result<Instance, NetlistError> {
    let name = tokens[0];
    validate_name("instance", name)?;
    let first = name.chars().next().expect("non-empty name") as u32;
    let designator = if (b'a' as u32..=b'z' as u32).contains(&first) {
        char::from_u32(first - 32).expect("ASCII uppercase")
    } else {
        char::from_u32(first).expect("valid char")
    };
    let (kind, terminal_count, model_index) = match designator {
        'R' => (DeviceKind::Resistor, 2, 3),
        'C' => (DeviceKind::Capacitor, 2, 3),
        'V' => (DeviceKind::VoltageSource, 2, 3),
        'I' => (DeviceKind::CurrentSource, 2, 3),
        'D' => (DeviceKind::Diode, 2, 3),
        'M' => (DeviceKind::Mosfet, 4, 5),
        'X' => {
            if tokens.len() < 4 {
                return Err(invalid(format!(
                    "subcircuit instance is incomplete at line {line_number}"
                )));
            }
            (DeviceKind::Subcircuit, tokens.len() - 2, tokens.len() - 1)
        }
        other => {
            return Err(invalid(format!(
                "unsupported SPICE device designator '{other}' at line {line_number}"
            )));
        }
    };
    if tokens.len() <= model_index || tokens.len() < terminal_count + 2 {
        return Err(invalid(format!(
            "instance '{name}' is incomplete at line {line_number}"
        )));
    }
    let terminals: Vec<String> = tokens[1..terminal_count + 1]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut parameters = BTreeMap::new();
    for token in &tokens[model_index + 1..] {
        let Some(equals) = token.find('=') else {
            return Err(invalid(format!(
                "invalid instance parameter '{token}' at line {line_number}"
            )));
        };
        let parameter = &token[..equals];
        validate_name("parameter", parameter)?;
        parameters.insert(parameter.to_string(), token[equals + 1..].to_string());
    }
    Ok(Instance {
        name: name.to_string(),
        kind,
        terminals,
        model_or_value: tokens[model_index].to_string(),
        parameters,
        source_line: line_number,
    })
}

/// Mutable parse state that enforces the single-level subcircuit structure.
#[derive(Default)]
struct PendingNetlist {
    circuits: Vec<Circuit>,
    names: BTreeSet<String>,
    active: Option<Circuit>,
    top: Option<String>,
}

impl PendingNetlist {
    fn open_circuit(&mut self, tokens: &[&str], line_number: usize) -> Result<(), NetlistError> {
        if self.active.is_some() {
            return Err(invalid(format!("nested .subckt at line {line_number}")));
        }
        if tokens.len() < 2 {
            return Err(invalid(format!(
                ".subckt requires a name at line {line_number}"
            )));
        }
        let name = tokens[1];
        validate_name("circuit", name)?;
        if self.top.is_none() {
            self.top = Some(name.to_string());
        }
        let ports = tokens[2..].iter().map(|s| s.to_string()).collect();
        self.active = Some(Circuit::new(name.to_string(), ports));
        Ok(())
    }

    fn close_circuit(&mut self, line_number: usize) -> Result<(), NetlistError> {
        let Some(active) = self.active.take() else {
            return Err(invalid(format!(
                ".ends without .subckt at line {line_number}"
            )));
        };
        if !self.names.insert(active.name.clone()) {
            return Err(invalid(format!("duplicate circuit '{}'", active.name)));
        }
        self.circuits.push(active);
        Ok(())
    }

    fn add_parameters(&mut self, tokens: &[&str], line_number: usize) -> Result<(), NetlistError> {
        let Some(active) = self.active.as_mut() else {
            return Err(invalid(format!(
                ".param outside .subckt at line {line_number}"
            )));
        };
        for assignment in &tokens[1..] {
            let Some(equals) = assignment.find('=') else {
                return Err(invalid(format!(
                    "invalid .param assignment '{assignment}' at line {line_number}"
                )));
            };
            let name = &assignment[..equals];
            validate_name("parameter", name)?;
            active.put_parameter(name.to_string(), assignment[equals + 1..].to_string());
        }
        Ok(())
    }

    fn add_instance(&mut self, instance: Instance, line_number: usize) -> Result<(), NetlistError> {
        let Some(active) = self.active.as_mut() else {
            return Err(invalid(format!(
                "instance outside .subckt at line {line_number}"
            )));
        };
        if !active.add_instance(instance) {
            return Err(invalid(format!("duplicate instance at line {line_number}")));
        }
        Ok(())
    }

    fn finish(&self) -> Result<(), NetlistError> {
        if let Some(active) = &self.active {
            return Err(invalid(format!(
                "unterminated .subckt '{}': missing .ends",
                active.name
            )));
        }
        if self.top.is_none() {
            return Err(invalid("SPICE input contains no .subckt"));
        }
        Ok(())
    }
}

fn at_line(error: NetlistError, line_number: usize) -> NetlistError {
    invalid(format!("{} at line {line_number}", error.0))
}

/// Structural device kind for the CDL/Spectre subsets, from the instance-name
/// designator. `None` terminal count marks a subcircuit (`X`) instance, whose
/// terminal count is taken from the source line. This helper is deliberately
/// SPICE-subset-only in reverse: there is no `D` arm, because the diode
/// spelling is SPICE-only (Spectre spells it differently, and CDL has no
/// diode primitive here), so a `D` instance in CDL/Spectre input is rejected
/// as an unsupported designator exactly as before.
pub(crate) fn device_kind(
    name: &str,
    format: &str,
    line_number: usize,
) -> Result<(DeviceKind, Option<usize>), NetlistError> {
    let designator = name.chars().next().map_or('?', |c| c.to_ascii_uppercase());
    Ok(match designator {
        'R' => (DeviceKind::Resistor, Some(2)),
        'C' => (DeviceKind::Capacitor, Some(2)),
        'V' => (DeviceKind::VoltageSource, Some(2)),
        'I' => (DeviceKind::CurrentSource, Some(2)),
        'M' => (DeviceKind::Mosfet, Some(4)),
        'X' => (DeviceKind::Subcircuit, None),
        other => {
            return Err(invalid(format!(
                "unsupported {format} device designator '{other}' at line {line_number}"
            )));
        }
    })
}

/// Strict `key=value` assignment for the CDL/Spectre subsets: the name and the
/// value must both be non-empty and the value must not contain a second `=`.
pub(crate) fn parse_assignment(
    token: &str,
    format: &str,
    line_number: usize,
) -> Result<(String, String), NetlistError> {
    let Some(equals) = token.find('=') else {
        return Err(invalid(format!(
            "invalid {format} parameter '{token}' at line {line_number}"
        )));
    };
    let (key, value) = (&token[..equals], &token[equals + 1..]);
    if key.is_empty() || value.is_empty() || value.contains('=') {
        let reason = if key.is_empty() {
            "empty name"
        } else if value.is_empty() {
            "empty value"
        } else {
            "value contains '='"
        };
        return Err(invalid(format!(
            "bad {format} literal in parameter '{token}' at line {line_number}: {reason}"
        )));
    }
    validate_name("parameter", key).map_err(|e| at_line(e, line_number))?;
    Ok((key.to_string(), value.to_string()))
}

/// Parse state shared by the CDL and Spectre subsets. SPICE keeps its own
/// [`PendingNetlist`] so the recorded oracle diagnostics stay byte-identical;
/// this builder reports the same constructs with format-specific labels.
pub(crate) struct NetlistBuilder {
    title: String,
    format: &'static str,
    subckt_label: &'static str,
    ends_label: &'static str,
    circuits: Vec<Circuit>,
    names: BTreeSet<String>,
    active: Option<Circuit>,
    active_start_line: usize,
    top: Option<String>,
    globals: BTreeSet<String>,
}

impl NetlistBuilder {
    pub(crate) fn new(
        title: String,
        format: &'static str,
        subckt_label: &'static str,
        ends_label: &'static str,
    ) -> Self {
        NetlistBuilder {
            title,
            format,
            subckt_label,
            ends_label,
            circuits: Vec::new(),
            names: BTreeSet::new(),
            active: None,
            active_start_line: 0,
            top: None,
            globals: BTreeSet::new(),
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn open_circuit(
        &mut self,
        name: &str,
        ports: Vec<String>,
        line_number: usize,
    ) -> Result<(), NetlistError> {
        if self.active.is_some() {
            return Err(invalid(format!(
                "nested {} subckt at line {line_number}",
                self.format
            )));
        }
        validate_name("circuit", name).map_err(|e| at_line(e, line_number))?;
        for port in &ports {
            validate_name("port", port).map_err(|e| at_line(e, line_number))?;
        }
        if self.top.is_none() {
            self.top = Some(name.to_string());
        }
        self.active_start_line = line_number;
        self.active = Some(Circuit::new(name.to_string(), ports));
        Ok(())
    }

    pub(crate) fn close_circuit(
        &mut self,
        ends_name: Option<&str>,
        line_number: usize,
    ) -> Result<(), NetlistError> {
        let Some(active) = self.active.as_ref() else {
            return Err(invalid(format!(
                "{} {} without subckt at line {line_number}",
                self.format, self.ends_label
            )));
        };
        if let Some(given) = ends_name
            && given != active.name
        {
            return Err(invalid(format!(
                "{} {} '{given}' does not match {} '{}' at line {line_number}",
                self.format, self.ends_label, self.subckt_label, active.name
            )));
        }
        let active = self.active.take().expect("checked active above");
        if !self.names.insert(active.name.clone()) {
            return Err(invalid(format!(
                "duplicate {} circuit '{}' at line {line_number}",
                self.format, active.name
            )));
        }
        self.circuits.push(active);
        Ok(())
    }

    pub(crate) fn add_instance(
        &mut self,
        instance: Instance,
        line_number: usize,
    ) -> Result<(), NetlistError> {
        let Some(active) = self.active.as_mut() else {
            return Err(invalid(format!(
                "instance outside {} subckt at line {line_number}",
                self.format
            )));
        };
        if !active.add_instance(instance) {
            return Err(invalid(format!("duplicate instance at line {line_number}")));
        }
        Ok(())
    }

    pub(crate) fn add_parameter(
        &mut self,
        key: &str,
        value: &str,
        line_number: usize,
    ) -> Result<(), NetlistError> {
        let Some(active) = self.active.as_mut() else {
            return Err(invalid(format!(
                "{} parameter outside subckt at line {line_number}",
                self.format
            )));
        };
        validate_name("parameter", key).map_err(|e| at_line(e, line_number))?;
        active.put_parameter(key.to_string(), value.to_string());
        Ok(())
    }

    pub(crate) fn add_global(&mut self, net: &str, line_number: usize) -> Result<(), NetlistError> {
        validate_name("global net", net).map_err(|e| at_line(e, line_number))?;
        self.globals.insert(net.to_string());
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Netlist, NetlistError> {
        let NetlistBuilder {
            title,
            format,
            ends_label,
            circuits,
            active,
            active_start_line,
            top,
            globals,
            ..
        } = self;
        if let Some(active) = &active {
            return Err(invalid(format!(
                "unterminated {format} subckt '{}' (started at line {active_start_line}): missing {ends_label}",
                active.name
            )));
        }
        let Some(top) = top else {
            return Err(invalid(format!("{format} input contains no subckt")));
        };
        let mut netlist = Netlist::new(title, top);
        for circuit in circuits {
            netlist.put_circuit(circuit);
        }
        netlist.globals = globals;
        netlist.validate()?;
        Ok(netlist)
    }
}

/// Canonical, deterministic SPICE text for a validated netlist.
pub struct SpiceWriter;

impl SpiceWriter {
    pub fn canonical_text(netlist: &Netlist) -> Result<String, NetlistError> {
        netlist.validate()?;
        let mut output = format!("* {}\n", netlist.title());
        for circuit in netlist.circuits().values() {
            output.push_str(&format!(".subckt {}", circuit.name()));
            for port in circuit.ports() {
                output.push(' ');
                output.push_str(port);
            }
            output.push('\n');
            if !circuit.parameters().is_empty() {
                output.push_str(".param");
                for (parameter, value) in circuit.parameters() {
                    output.push_str(&format!(" {parameter}={value}"));
                }
                output.push('\n');
            }
            for instance in circuit.instances().values() {
                output.push_str(&instance.name);
                for terminal in &instance.terminals {
                    output.push(' ');
                    output.push_str(terminal);
                }
                output.push(' ');
                output.push_str(&instance.model_or_value);
                for (parameter, value) in &instance.parameters {
                    output.push_str(&format!(" {parameter}={value}"));
                }
                output.push_str(&format!(" ; kind={}\n", instance.kind.canonical_name()));
            }
            output.push_str(&format!(".ends {}\n", circuit.name()));
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVERTER: &str = "CMOS inverter\n.subckt inv in out vdd vss\n.param w=1u l=0.15u\n\
M1 out in vdd vdd pmos w=2u l=0.15u\nM2 out in vss vss nmos w=1u l=0.15u\n.ends inv\n";

    #[test]
    fn parses_structural_cmos_inverter() {
        let netlist = SpiceParser::parse(INVERTER).unwrap();
        let circuit = netlist.circuits().get("inv").unwrap();
        assert_eq!(netlist.top(), "inv");
        assert_eq!(circuit.instances().len(), 2);
        assert_eq!(circuit.ports(), ["in", "out", "vdd", "vss"]);
        assert_eq!(circuit.parameters().get("w").unwrap(), "1u");
    }

    #[test]
    fn canonicalization_is_stable() {
        let first = SpiceWriter::canonical_text(&SpiceParser::parse(INVERTER).unwrap()).unwrap();
        assert_eq!(
            first,
            SpiceWriter::canonical_text(&SpiceParser::parse(INVERTER).unwrap()).unwrap()
        );
        assert!(first.contains("M1 out in vdd vdd pmos"));
    }

    #[test]
    fn parses_and_emits_a_current_source() {
        let text = "current source\n.subckt top out 0\nI1 out 0 1m\nR1 out 0 1k\n.ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let circuit = netlist.circuits().get("top").unwrap();
        let source = circuit.instances().get("I1").unwrap();
        assert_eq!(source.kind, DeviceKind::CurrentSource);
        assert_eq!(source.kind.canonical_name(), "current_source");
        assert_eq!(source.terminals, ["out", "0"]);
        assert_eq!(source.model_or_value, "1m");
        let emitted = SpiceWriter::canonical_text(&netlist).unwrap();
        assert!(
            emitted.contains("I1 out 0 1m ; kind=current_source\n"),
            "{emitted}"
        );
        // Note: the `; kind=` annotation the writer appends to every
        // instance line is not accepted back by `SpiceParser` (a
        // pre-existing limitation for all kinds, not current-source
        // specific), so round-trip stability is asserted as parse -> emit
        // producing the canonical line above, not emit -> re-parse.
    }

    #[test]
    fn parses_a_current_source_with_a_pwl_value_token() {
        // Single-token (no-space) PWL literal, exactly as for `V`.
        let text = "pwl current\n.subckt top out 0\nI1 out 0 PWL(0,0,1u,1m)\n.ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let source = netlist
            .circuits()
            .get("top")
            .unwrap()
            .instances()
            .get("I1")
            .unwrap();
        assert_eq!(source.kind, DeviceKind::CurrentSource);
        assert_eq!(source.model_or_value, "PWL(0,0,1u,1m)");
        let emitted = SpiceWriter::canonical_text(&netlist).unwrap();
        assert!(
            emitted.contains("I1 out 0 PWL(0,0,1u,1m) ; kind=current_source"),
            "{emitted}"
        );
    }

    #[test]
    fn parses_and_emits_a_diode() {
        let text = "diode\n.subckt top out 0\nD1 out 0 dmod area=2\n.ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let circuit = netlist.circuits().get("top").unwrap();
        let diode = circuit.instances().get("D1").unwrap();
        assert_eq!(diode.kind, DeviceKind::Diode);
        assert_eq!(diode.kind.canonical_name(), "diode");
        assert_eq!(diode.terminals, ["out", "0"]);
        assert_eq!(diode.model_or_value, "dmod");
        assert_eq!(diode.parameters.get("area").unwrap(), "2");
        let emitted = SpiceWriter::canonical_text(&netlist).unwrap();
        assert!(
            emitted.contains("D1 out 0 dmod area=2 ; kind=diode\n"),
            "{emitted}"
        );
        // Same writer caveat as every other kind: the `; kind=` annotation
        // is not accepted back by `SpiceParser`, so the round-trip
        // asserted here is parse -> emit producing the canonical line.
    }

    #[test]
    fn parses_a_diode_case_insensitively_and_rejects_a_bare_positional_area() {
        // Lower-case designator folds to `D`, exactly like its neighbours.
        let text = "diode\n.subckt top out 0\nd1 out 0 dmod\n.ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let diode = netlist
            .circuits()
            .get("top")
            .unwrap()
            .instances()
            .get("d1")
            .unwrap();
        assert_eq!(diode.kind, DeviceKind::Diode);
        assert!(diode.parameters.is_empty());

        // A bare positional area token is not a `key=value` parameter and
        // stays rejected (the documented divergence from textbook SPICE).
        let bare = SpiceParser::parse("diode\n.subckt top out 0\nD1 out 0 dmod 2\n.ends top\n")
            .unwrap_err();
        assert!(
            bare.0.contains("invalid instance parameter '2'") && bare.0.ends_with("at line 3"),
            "{bare}"
        );
    }

    #[test]
    fn incomplete_diode_instances_report_the_source_line() {
        for line in ["D1 out\n", "D1 out 0\n"] {
            let text = format!("diode\n.subckt top out 0\n{line}.ends top\n");
            let error = SpiceParser::parse(&text).unwrap_err();
            assert!(
                error.0.contains("is incomplete") && error.0.ends_with("at line 3"),
                "{line:?}: {error}"
            );
        }
    }

    #[test]
    fn cdl_and_spectre_subsets_reject_the_spice_only_diode_designator() {
        // The diode spelling is SPICE-only: the shared CDL/Spectre helper
        // has no `D` arm, so both subsets reject it by name and line.
        let cdl = parse_cdl("* t\n*.SUBCKT top out 0\nD1 out 0 dmod\n*.ENDS top\n").unwrap_err();
        assert!(
            cdl.0.contains("unsupported CDL device designator 'D'") && cdl.0.ends_with("at line 3"),
            "{cdl}"
        );
        let spectre =
            parse_spectre("subckt top ( out 0 )\nD1 ( out 0 ) dmod\nends top\n").unwrap_err();
        assert!(
            spectre
                .0
                .contains("unsupported Spectre device designator 'D'")
                && spectre.0.ends_with("at line 2"),
            "{spectre}"
        );
    }

    #[test]
    fn a_global_used_only_below_the_top_cannot_be_captured() {
        let netlist = SpiceParser::parse(
            "t\n.subckt leaf a b\nR1 a n 1k\nR2 n X1.n 1k\nR3 X1.n b 1k\n.ends\n\
             .subckt top a b\nX1 a b leaf\n.ends\n",
        )
        .unwrap();
        let mut netlist = netlist;
        netlist.globals.insert("X1.n".to_string());
        let error = netlist.flatten_from("top").unwrap_err();
        assert!(error.to_string().contains("X1.n"), "{error}");
    }

    #[test]
    fn malformed_input_reports_the_source_line() {
        let unsupported =
            SpiceParser::parse("title\n.subckt bad a b\nQ1 a b c model\n.ends bad\n").unwrap_err();
        assert!(unsupported.0.ends_with("at line 3"));
        let incomplete =
            SpiceParser::parse("title\n.subckt bad a b\nR1 a\n.ends bad\n").unwrap_err();
        assert!(incomplete.0.ends_with("at line 3"));
    }
}
