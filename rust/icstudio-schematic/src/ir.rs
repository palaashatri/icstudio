//! Schematic intermediate representation: schematics, instances, and masters.
//!
//! Names follow the structural netlist contract used by `icstudio-netlist`:
//! 1..=128 UTF-8 bytes with no whitespace or control characters. Model/value
//! and parameter values are non-empty tokens without whitespace or control
//! characters, so they can be emitted as SPICE tokens unchanged.
//!
//! Ports and instance terminals are stored as plain strings, but they are
//! recognised as net references ([`NetRef`]): a scalar `name`, a bit-select
//! `name[i]`, or a bus range `name[msb:lsb]`. The stored string is never
//! rewritten; the parsed, normalized view is used for validation and
//! netlisting.

use std::collections::BTreeMap;

use icstudio_netlist::DeviceKind;
use icstudio_pdk::DevicePackage;

use crate::SchematicError;

/// Longest accepted name, in UTF-8 bytes (mirrors `icstudio-netlist`).
pub const MAX_NAME_BYTES: usize = 128;

/// What an instance is an instance of: a primitive device or a subcircuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Master {
    /// A primitive structural device (resistor, capacitor, source, MOSFET).
    Primitive(DeviceKind),
    /// A schematic referenced by name from the netlister library.
    Subcircuit(String),
}

impl Master {
    /// Human-readable master name: the subcircuit name or device canonical name.
    pub fn name(&self) -> &str {
        match self {
            Master::Primitive(kind) => kind.canonical_name(),
            Master::Subcircuit(name) => name,
        }
    }

    /// Durable text form: `primitive:<device>` or `subckt:<name>`.
    pub fn text(&self) -> String {
        match self {
            Master::Primitive(kind) => format!("primitive:{}", kind.canonical_name()),
            Master::Subcircuit(name) => format!("subckt:{name}"),
        }
    }

    /// Parses the durable text form produced by [`Master::text`].
    pub fn parse(text: &str) -> Result<Self, SchematicError> {
        if let Some(device) = text.strip_prefix("primitive:") {
            let kind = match device {
                "resistor" => DeviceKind::Resistor,
                "capacitor" => DeviceKind::Capacitor,
                "voltage_source" => DeviceKind::VoltageSource,
                "mosfet" => DeviceKind::Mosfet,
                other => {
                    return Err(SchematicError(format!(
                        "unknown primitive master '{other}'"
                    )));
                }
            };
            return Ok(Master::Primitive(kind));
        }
        if let Some(name) = text.strip_prefix("subckt:") {
            validate_name("subcircuit", name)?;
            return Ok(Master::Subcircuit(name.to_string()));
        }
        Err(SchematicError(format!(
            "master '{text}' is not 'primitive:<device>' or 'subckt:<name>'"
        )))
    }
}

/// Validates a name: non-empty, at most [`MAX_NAME_BYTES`] bytes, no whitespace
/// or control characters.
pub(crate) fn validate_name(kind: &str, value: &str) -> Result<(), SchematicError> {
    if value.is_empty()
        || value.len() > MAX_NAME_BYTES
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(SchematicError(format!("{kind} name '{value}' is invalid")));
    }
    Ok(())
}

/// Validates a value token: non-empty, no whitespace or control characters.
pub(crate) fn validate_value(kind: &str, value: &str) -> Result<(), SchematicError> {
    if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(SchematicError(format!("{kind} value '{value}' is invalid")));
    }
    Ok(())
}

/// Largest bus or bit index accepted in a net reference (`0..=255`).
pub const MAX_BUS_INDEX: u16 = 255;

/// A parsed port or terminal net reference.
///
/// The stored schematic strings stay exactly as written; this is the parsed
/// view used by validation and netlisting. Two spellings are recognised:
///
/// * a bit-select `name[i]`, and
/// * a bus range `name[first:second]`.
///
/// A trailing bracket group is reserved for this syntax when the whole string
/// is `base[inner]`, the brackets are the only brackets present, and `inner`
/// consists only of digits, `:` and `-` with at least one digit. Reserved
/// spellings must be well-formed (a non-empty valid base name, indices in
/// `0..=255`); any other bracket-containing name, such as `foo[bar]`, remains
/// an ordinary scalar net and is percent-encoded by the netlister so it
/// cannot collide with an expanded bus bit.
///
/// # Bit order (normalization)
///
/// Ranges are normalized to `high >= low`, regardless of the written
/// direction, and [`NetRef::bits`] expands a bus from the high index down to
/// the low index. Both `data[3:0]` and `data[0:3]` therefore expand to
/// `data[3], data[2], data[1], data[0]`, and connecting two buses pairs bits
/// by position in this normalized (descending-index) order, so a bit keeps
/// its index when both sides are written in opposite directions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetRef {
    /// A single scalar net, stored verbatim.
    Scalar(String),
    /// One bit of a bus: `base[index]`.
    Bit {
        /// The bus base name.
        base: String,
        /// The selected bit index (`0..=255`).
        index: u16,
    },
    /// A whole bus range, normalized so `high >= low`: `base[high:low]`.
    Bus {
        /// The bus base name.
        base: String,
        /// The highest bit index.
        high: u16,
        /// The lowest bit index.
        low: u16,
    },
}

impl NetRef {
    /// Parses a net reference, applying the reserved-syntax rules above.
    pub fn parse(value: &str) -> Result<Self, SchematicError> {
        parse_net_ref("net", value)
    }

    /// The base name: the scalar name itself, or the bus name.
    pub fn base(&self) -> &str {
        match self {
            NetRef::Scalar(name) => name,
            NetRef::Bit { base, .. } | NetRef::Bus { base, .. } => base,
        }
    }

    /// How many scalar nets this reference expands to.
    pub fn width(&self) -> usize {
        match self {
            NetRef::Scalar(_) | NetRef::Bit { .. } => 1,
            NetRef::Bus { high, low, .. } => usize::from(high - low) + 1,
        }
    }

    /// The canonical expanded scalar net names, in normalized bit order:
    /// descending index for a bus, the single name for a scalar or bit.
    pub fn bits(&self) -> Vec<String> {
        match self {
            NetRef::Scalar(name) => vec![name.clone()],
            NetRef::Bit { base, index } => vec![format!("{base}[{index}]")],
            NetRef::Bus { base, high, low } => (*low..=*high)
                .rev()
                .map(|index| format!("{base}[{index}]"))
                .collect(),
        }
    }

    pub(crate) fn is_bus_like(&self) -> bool {
        !matches!(self, NetRef::Scalar(_))
    }
}

impl std::fmt::Display for NetRef {
    /// The canonical (normalized) spelling: a bus always reads `base[high:low]`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetRef::Scalar(name) => f.write_str(name),
            NetRef::Bit { base, index } => write!(f, "{base}[{index}]"),
            NetRef::Bus { base, high, low } => write!(f, "{base}[{high}:{low}]"),
        }
    }
}

/// Parses and validates a port/terminal net reference.
pub(crate) fn validate_net_ref(kind: &str, value: &str) -> Result<NetRef, SchematicError> {
    parse_net_ref(kind, value)
}

fn parse_net_ref(kind: &str, value: &str) -> Result<NetRef, SchematicError> {
    validate_name(kind, value)?;
    if !is_reserved_bus_syntax(value) {
        return Ok(NetRef::Scalar(value.to_string()));
    }
    let open = value.find('[').expect("reserved syntax has one '['");
    let base = &value[..open];
    let inner = &value[open + 1..value.len() - 1];
    if base.is_empty() {
        return Err(SchematicError(format!(
            "{kind} net reference '{value}' has an empty bus base name"
        )));
    }
    validate_name("net", base).map_err(|_| {
        SchematicError(format!(
            "{kind} net reference '{value}' has invalid bus base name '{base}'"
        ))
    })?;
    let parse_index = |part: &str| -> Result<u16, SchematicError> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(SchematicError(format!(
                "{kind} net reference '{value}' is malformed: indices must be decimal integers in 0..={MAX_BUS_INDEX}"
            )));
        }
        match part.parse::<u32>() {
            Ok(index) if index <= u32::from(MAX_BUS_INDEX) => Ok(index as u16),
            _ => Err(SchematicError(format!(
                "{kind} net reference '{value}' is out of range: indices must be in 0..={MAX_BUS_INDEX}"
            ))),
        }
    };
    match inner.split_once(':') {
        Some((first, second)) => {
            if second.contains(':') {
                return Err(SchematicError(format!(
                    "{kind} net reference '{value}' is malformed: a bus range has exactly one ':'"
                )));
            }
            let first = parse_index(first)?;
            let second = parse_index(second)?;
            Ok(NetRef::Bus {
                base: base.to_string(),
                high: first.max(second),
                low: first.min(second),
            })
        }
        None => Ok(NetRef::Bit {
            base: base.to_string(),
            index: parse_index(inner)?,
        }),
    }
}

/// Whether `value` uses the reserved trailing bracket syntax of a bus or bit
/// reference (see [`NetRef`]); other bracket-containing names stay scalar.
fn is_reserved_bus_syntax(value: &str) -> bool {
    let Some(open) = value.find('[') else {
        return false;
    };
    if !value.ends_with(']') || value.matches('[').count() != 1 || value.matches(']').count() != 1 {
        return false;
    }
    let inner = &value[open + 1..value.len() - 1];
    !inner.is_empty()
        && inner.bytes().any(|byte| byte.is_ascii_digit())
        && inner
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b':' || byte == b'-')
}

/// The SPICE terminal count of a primitive device kind.
///
/// `DeviceKind::Subcircuit` returns `None`: it is not a primitive.
fn primitive_terminal_count(kind: DeviceKind) -> Option<usize> {
    match kind {
        DeviceKind::Resistor | DeviceKind::Capacitor | DeviceKind::VoltageSource => Some(2),
        DeviceKind::Mosfet => Some(4),
        DeviceKind::Subcircuit => None,
    }
}

/// One instance of a primitive device or of a subcircuit.
///
/// Terminals are positional net names: for a subcircuit, terminal `i` binds to
/// port `i` of the master. For primitives the count must match the SPICE
/// device (two for R/C/V, four for M).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    name: String,
    master: Master,
    terminals: Vec<String>,
    model_or_value: String,
    parameters: BTreeMap<String, String>,
}

impl Instance {
    fn new(
        name: impl Into<String>,
        master: Master,
        terminals: Vec<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("instance", &name)?;
        if terminals.is_empty() {
            return Err(SchematicError(format!(
                "instance '{name}' has no terminals"
            )));
        }
        let mut references = Vec::with_capacity(terminals.len());
        for terminal in &terminals {
            references.push(parse_net_ref("net", terminal)?);
        }
        match &master {
            Master::Primitive(kind) => {
                let Some(expected) = primitive_terminal_count(*kind) else {
                    return Err(SchematicError(format!(
                        "instance '{name}' uses the subcircuit device kind as a primitive master"
                    )));
                };
                if terminals.len() != expected {
                    return Err(SchematicError(format!(
                        "instance '{name}' of kind '{}' requires {expected} terminals, found {}",
                        kind.canonical_name(),
                        terminals.len()
                    )));
                }
                // A primitive SPICE line has one net per terminal, so a bus
                // reference (which expands to many nets) cannot bind here;
                // a bit-select binds that one bit only.
                for (terminal, reference) in terminals.iter().zip(&references) {
                    if matches!(reference, NetRef::Bus { .. }) {
                        return Err(SchematicError(format!(
                            "instance '{name}' terminal '{terminal}' is a bus reference but primitive '{}' takes one scalar or bit net per terminal",
                            kind.canonical_name()
                        )));
                    }
                }
            }
            Master::Subcircuit(master_name) => validate_name("subcircuit", master_name)?,
        }
        Ok(Instance {
            name,
            master,
            terminals,
            model_or_value: String::new(),
            parameters: BTreeMap::new(),
        })
    }

    /// A primitive device instance with its model or value.
    pub fn primitive(
        name: impl Into<String>,
        kind: DeviceKind,
        terminals: Vec<String>,
        model_or_value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        Self::new(name, Master::Primitive(kind), terminals)?.with_model_or_value(model_or_value)
    }

    /// A subcircuit instance whose terminals bind positionally to the master's ports.
    pub fn subcircuit(
        name: impl Into<String>,
        master: impl Into<String>,
        terminals: Vec<String>,
    ) -> Result<Self, SchematicError> {
        Self::new(name, Master::Subcircuit(master.into()), terminals)
    }

    /// Builds an instance from decoded parts, enforcing the same invariants.
    ///
    /// Primitive masters require a non-empty model or value; subcircuits
    /// require it to be empty.
    pub fn from_parts(
        name: impl Into<String>,
        master: Master,
        terminals: Vec<String>,
        model_or_value: impl Into<String>,
        parameters: BTreeMap<String, String>,
    ) -> Result<Self, SchematicError> {
        let mut instance = Self::new(name, master, terminals)?;
        let model_or_value = model_or_value.into();
        if matches!(instance.master, Master::Primitive(_)) {
            validate_value("model or value", &model_or_value)?;
            instance.model_or_value = model_or_value;
        } else if !model_or_value.is_empty() {
            return Err(SchematicError(format!(
                "subcircuit instance '{}' does not take a model or value",
                instance.name
            )));
        }
        for (key, value) in parameters {
            instance = instance.with_parameter(key, value)?;
        }
        Ok(instance)
    }

    /// Sets the model or value of a primitive instance.
    pub fn with_model_or_value(mut self, value: impl Into<String>) -> Result<Self, SchematicError> {
        if matches!(self.master, Master::Subcircuit(_)) {
            return Err(SchematicError(format!(
                "subcircuit instance '{}' does not take a model or value",
                self.name
            )));
        }
        let value = value.into();
        validate_value("model or value", &value)?;
        self.model_or_value = value;
        Ok(self)
    }

    /// Adds a parameter; duplicate names are rejected.
    pub fn with_parameter(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        let value = value.into();
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        if self.parameters.contains_key(&name) {
            return Err(SchematicError(format!(
                "parameter '{name}' already exists on instance '{}'",
                self.name
            )));
        }
        self.parameters.insert(name, value);
        Ok(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn master(&self) -> &Master {
        &self.master
    }

    pub fn terminals(&self) -> &[String] {
        &self.terminals
    }

    pub fn model_or_value(&self) -> &str {
        &self.model_or_value
    }

    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    /// Inserts or replaces a parameter (patch semantics).
    pub(crate) fn set_parameter(&mut self, name: &str, value: &str) -> Result<(), SchematicError> {
        validate_name("parameter", name)?;
        validate_value("parameter", value)?;
        self.parameters.insert(name.to_string(), value.to_string());
        Ok(())
    }

    /// Re-checks the instance invariants (constructors already enforce them).
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_name("instance", &self.name)?;
        if self.terminals.is_empty() {
            return Err(SchematicError(format!(
                "instance '{}' has no terminals",
                self.name
            )));
        }
        let mut references = Vec::with_capacity(self.terminals.len());
        for terminal in &self.terminals {
            references.push(parse_net_ref("net", terminal)?);
        }
        match &self.master {
            Master::Primitive(kind) => {
                let Some(expected) = primitive_terminal_count(*kind) else {
                    return Err(SchematicError(format!(
                        "instance '{}' uses the subcircuit device kind as a primitive master",
                        self.name
                    )));
                };
                if self.terminals.len() != expected {
                    return Err(SchematicError(format!(
                        "instance '{}' of kind '{}' requires {expected} terminals, found {}",
                        self.name,
                        kind.canonical_name(),
                        self.terminals.len()
                    )));
                }
                for (terminal, reference) in self.terminals.iter().zip(&references) {
                    if matches!(reference, NetRef::Bus { .. }) {
                        return Err(SchematicError(format!(
                            "instance '{}' terminal '{terminal}' is a bus reference but primitive '{}' takes one scalar or bit net per terminal",
                            self.name,
                            kind.canonical_name()
                        )));
                    }
                }
                validate_value("model or value", &self.model_or_value)?;
            }
            Master::Subcircuit(master_name) => {
                validate_name("subcircuit", master_name)?;
                if !self.model_or_value.is_empty() {
                    return Err(SchematicError(format!(
                        "subcircuit instance '{}' does not take a model or value",
                        self.name
                    )));
                }
            }
        }
        for (name, value) in &self.parameters {
            validate_name("parameter", name)?;
            validate_value("parameter", value)?;
        }
        Ok(())
    }
}

/// An ordered-port schematic cell with parameters and named instances.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schematic {
    name: String,
    revision: u64,
    ports: Vec<String>,
    parameters: BTreeMap<String, String>,
    instances: BTreeMap<String, Instance>,
}

impl Schematic {
    /// An empty schematic with a validated name and revision zero.
    pub fn new(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("schematic", &name)?;
        Ok(Schematic {
            name,
            revision: 0,
            ports: Vec::new(),
            parameters: BTreeMap::new(),
            instances: BTreeMap::new(),
        })
    }

    /// Sets the durable revision; only the store assigns revisions.
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Appends a port; duplicates are rejected.
    ///
    /// The port string is stored verbatim: a bus port `data[3:0]` or a bit
    /// port `data[2]` keeps its spelling and is expanded only when
    /// netlisting. Only the reference syntax is checked here; schematic-wide
    /// bus rules (scalar/bus collisions, bit ranges) are checked by
    /// [`validate`](Schematic::validate).
    pub fn with_port(mut self, port: impl Into<String>) -> Result<Self, SchematicError> {
        let port = port.into();
        parse_net_ref("port", &port)?;
        if self.ports.contains(&port) {
            return Err(SchematicError(format!(
                "port '{port}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.ports.push(port);
        Ok(self)
    }

    /// Adds a parameter; duplicate names are rejected.
    pub fn with_parameter(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        let value = value.into();
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        if self.parameters.contains_key(&name) {
            return Err(SchematicError(format!(
                "parameter '{name}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.parameters.insert(name, value);
        Ok(self)
    }

    /// Adds a validated instance; duplicate instance names are rejected.
    pub fn with_instance(mut self, instance: Instance) -> Result<Self, SchematicError> {
        instance.validate()?;
        let name = instance.name().to_string();
        if self.instances.contains_key(&name) {
            return Err(SchematicError(format!(
                "instance '{name}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.instances.insert(name, instance);
        Ok(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    pub fn instances(&self) -> &BTreeMap<String, Instance> {
        &self.instances
    }

    /// Removes a port, erroring when it does not exist.
    pub(crate) fn remove_port(&mut self, port: &str) -> Result<(), SchematicError> {
        match self.ports.iter().position(|candidate| candidate == port) {
            Some(index) => {
                self.ports.remove(index);
                Ok(())
            }
            None => Err(SchematicError(format!(
                "port '{port}' does not exist in schematic '{}'",
                self.name
            ))),
        }
    }

    /// Inserts or replaces a schematic parameter (patch semantics).
    pub(crate) fn set_parameter(&mut self, name: &str, value: &str) -> Result<(), SchematicError> {
        validate_name("parameter", name)?;
        validate_value("parameter", value)?;
        self.parameters.insert(name.to_string(), value.to_string());
        Ok(())
    }

    /// Removes a schematic parameter, erroring when it does not exist.
    pub(crate) fn remove_parameter(&mut self, name: &str) -> Result<(), SchematicError> {
        if self.parameters.remove(name).is_none() {
            return Err(SchematicError(format!(
                "parameter '{name}' does not exist in schematic '{}'",
                self.name
            )));
        }
        Ok(())
    }

    /// Removes an instance, erroring when it does not exist.
    pub(crate) fn remove_instance(&mut self, name: &str) -> Result<(), SchematicError> {
        if self.instances.remove(name).is_none() {
            return Err(SchematicError(format!(
                "instance '{name}' does not exist in schematic '{}'",
                self.name
            )));
        }
        Ok(())
    }

    /// Inserts or replaces one parameter of an existing instance.
    pub(crate) fn set_instance_parameter(
        &mut self,
        instance: &str,
        name: &str,
        value: &str,
    ) -> Result<(), SchematicError> {
        let target = self.instances.get_mut(instance).ok_or_else(|| {
            SchematicError(format!(
                "instance '{instance}' does not exist in schematic '{}'",
                self.name
            ))
        })?;
        target.set_parameter(name, value)
    }

    /// Re-checks the schematic invariants (constructors already enforce them).
    ///
    /// Beyond the per-name and per-instance checks enforced by the
    /// constructors, this checks the schematic-wide bus rules over every
    /// port and instance terminal: a base name cannot be both a scalar net
    /// and a bus (bit-selects count as bus uses); a bit-select must lie
    /// inside a declared bus range for its base when one is declared; and
    /// ports must not expand to the same scalar net twice.
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_name("schematic", &self.name)?;
        let mut ports = std::collections::BTreeSet::new();
        for port in &self.ports {
            parse_net_ref("port", port)?;
            if !ports.insert(port) {
                return Err(SchematicError(format!("duplicate port '{port}'")));
            }
        }
        for (name, value) in &self.parameters {
            validate_name("parameter", name)?;
            validate_value("parameter", value)?;
        }
        for (key, instance) in &self.instances {
            if key != instance.name() {
                return Err(SchematicError(format!(
                    "instance map key '{key}' is inconsistent"
                )));
            }
            instance.validate()?;
        }
        self.validate_bus_references()
    }

    /// The schematic-wide bus rules, over ports then instances in name order.
    fn validate_bus_references(&self) -> Result<(), SchematicError> {
        use std::collections::{BTreeMap, BTreeSet};

        // (reference, stored text, human-readable context) in deterministic order.
        let mut references: Vec<(NetRef, String, String)> = Vec::new();
        for port in &self.ports {
            references.push((
                parse_net_ref("port", port)?,
                port.clone(),
                format!("port '{port}'"),
            ));
        }
        for instance in self.instances.values() {
            for terminal in instance.terminals() {
                references.push((
                    parse_net_ref("net", terminal)?,
                    terminal.clone(),
                    format!("instance '{}' terminal '{terminal}'", instance.name()),
                ));
            }
        }

        // A base name is either scalar or bus-like, never both.
        let mut scalar_by_base: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut bus_by_base: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (reference, text, context) in &references {
            let base = reference.base().to_string();
            if reference.is_bus_like() {
                if let Some((scalar_text, scalar_context)) = scalar_by_base.get(&base) {
                    return Err(SchematicError(format!(
                        "schematic '{}' mixes scalar net '{scalar_text}' at {scalar_context} with bus net '{text}' at {context}: base name '{base}' cannot be both a scalar net and a bus",
                        self.name
                    )));
                }
                bus_by_base
                    .entry(base)
                    .or_insert_with(|| (text.clone(), context.clone()));
            } else if let Some((bus_text, bus_context)) = bus_by_base.get(&base) {
                return Err(SchematicError(format!(
                    "schematic '{}' mixes scalar net '{text}' at {context} with bus net '{bus_text}' at {bus_context}: base name '{base}' cannot be both a scalar net and a bus",
                    self.name
                )));
            } else {
                scalar_by_base
                    .entry(base)
                    .or_insert_with(|| (text.clone(), context.clone()));
            }
        }

        // Declared bus ranges per base, from whole-bus references. A
        // bit-select must be covered by at least one declared range for its
        // base; with no declaration the bit stands on its own.
        let mut declared: BTreeMap<String, Vec<(u16, u16, String)>> = BTreeMap::new();
        for (reference, text, _) in &references {
            if let NetRef::Bus { base, high, low } = reference {
                declared
                    .entry(base.clone())
                    .or_default()
                    .push((*low, *high, text.clone()));
            }
        }
        for (reference, _, context) in &references {
            if let NetRef::Bit { base, index } = reference {
                let Some(ranges) = declared.get(base) else {
                    continue;
                };
                if !ranges
                    .iter()
                    .any(|(low, high, _)| (*low..=*high).contains(index))
                {
                    let list = ranges
                        .iter()
                        .map(|(_, _, text)| text.as_str())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(SchematicError(format!(
                        "{context} selects bit {index} which is outside the declared bus range(s) {list} for base '{base}' in schematic '{}'",
                        self.name
                    )));
                }
            }
        }

        // Ports expand to scalar nets; two ports must not claim the same bit.
        let mut expanded_ports = BTreeSet::new();
        for port in &self.ports {
            for bit in parse_net_ref("port", port)?.bits() {
                if !expanded_ports.insert(bit.clone()) {
                    return Err(SchematicError(format!(
                        "duplicate port '{port}' in schematic '{}': ports expand to the same scalar net '{bit}'",
                        self.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// Binds every primitive instance to a device in `package`.
    ///
    /// A primitive instance's model or value must name a package device; its
    /// terminal count must match the device pin count; and the device's
    /// default parameters are merged under the instance's parameters (instance
    /// values win). Subcircuit instances are skipped. The receiver is not
    /// mutated: the bound schematic is returned.
    pub fn bind_package(&self, package: &DevicePackage) -> Result<Schematic, SchematicError> {
        package
            .validate()
            .map_err(|error| SchematicError(error.0))?;
        let mut bound = self.clone();
        for (name, instance) in &self.instances {
            if !matches!(instance.master(), Master::Primitive(_)) {
                continue;
            }
            let model = instance.model_or_value();
            let Some(device) = package.device(model) else {
                return Err(SchematicError(format!(
                    "instance '{name}' references unknown device model '{model}' in package '{}'",
                    package.name()
                )));
            };
            if instance.terminals().len() != device.terminals.len() {
                return Err(SchematicError(format!(
                    "instance '{name}' has {} terminals but device '{model}' has {} pins",
                    instance.terminals().len(),
                    device.terminals.len()
                )));
            }
            let mut parameters = device.parameters.clone();
            for (key, value) in instance.parameters() {
                parameters.insert(key.clone(), value.clone());
            }
            bound
                .instances
                .get_mut(name)
                .expect("instance exists in the cloned schematic")
                .parameters = parameters;
        }
        Ok(bound)
    }
}
