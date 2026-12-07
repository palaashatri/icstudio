//! Schematic intermediate representation: schematics, instances, and masters.
//!
//! Names follow the structural netlist contract used by `icstudio-netlist`:
//! 1..=128 UTF-8 bytes with no whitespace or control characters. Model/value
//! and parameter values are non-empty tokens without whitespace or control
//! characters, so they can be emitted as SPICE tokens unchanged.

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
        for terminal in &terminals {
            validate_name("net", terminal)?;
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
        for terminal in &self.terminals {
            validate_name("net", terminal)?;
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
    pub fn with_port(mut self, port: impl Into<String>) -> Result<Self, SchematicError> {
        let port = port.into();
        validate_name("port", &port)?;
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
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_name("schematic", &self.name)?;
        let mut ports = std::collections::BTreeSet::new();
        for port in &self.ports {
            validate_name("port", port)?;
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
