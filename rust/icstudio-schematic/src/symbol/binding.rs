//! Binding a symbol's ordered pins to a schematic instance's terminals.
//!
//! An instance's terminals are positional: terminal `i` connects to pin `i`
//! of its master. Binding verifies that the instance names the symbol as its
//! master and has exactly one terminal per pin, then returns the ordered
//! pin-to-terminal mapping. Primitive instances bind through
//! [`Symbol::bind_primitive`], which additionally checks the instance
//! against a PDK [`PrimitiveDevice`] (kind, name, model, and pin names).

use icstudio_pdk::PrimitiveDevice;

use super::ir::{Symbol, SymbolError};
use crate::ir::{Instance, Master, Schematic, schematic_kind_for_primitive_device};

/// One pin paired with the instance terminal it binds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinAssignment {
    pin: String,
    terminal: String,
}

impl PinAssignment {
    /// The symbol pin name.
    pub fn pin(&self) -> &str {
        &self.pin
    }

    /// The instance terminal (net) name.
    pub fn terminal(&self) -> &str {
        &self.terminal
    }
}

/// The ordered pin-to-terminal mapping produced by a successful bind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinBinding {
    assignments: Vec<PinAssignment>,
}

impl PinBinding {
    /// Assignments in symbol pin order.
    pub fn assignments(&self) -> &[PinAssignment] {
        &self.assignments
    }

    /// Number of bound pins.
    pub fn len(&self) -> usize {
        self.assignments.len()
    }

    /// Whether the binding is empty (a symbol with no pins).
    pub fn is_empty(&self) -> bool {
        self.assignments.is_empty()
    }

    /// The terminal bound to `pin`, if any.
    pub fn terminal_for_pin(&self, pin: &str) -> Option<&str> {
        self.assignments
            .iter()
            .find(|assignment| assignment.pin == pin)
            .map(|assignment| assignment.terminal.as_str())
    }

    /// The pin bound to `terminal`, if any (nets may repeat, so the first wins).
    pub fn pin_for_terminal(&self, terminal: &str) -> Option<&str> {
        self.assignments
            .iter()
            .find(|assignment| assignment.terminal == terminal)
            .map(|assignment| assignment.pin.as_str())
    }
}

impl Symbol {
    /// Binds this symbol's pins positionally to `instance`'s terminals.
    ///
    /// The instance's master name must equal the symbol name, and the
    /// terminal count must equal the pin count. `assignments[i]` pairs pin `i`
    /// with terminal `i`. A primitive instance is rejected with a direction
    /// to [`bind_primitive`](Symbol::bind_primitive) instead: primitive
    /// instances carry a device kind, not a subcircuit master name, so a
    /// name comparison would be misleading.
    pub fn bind_instance(&self, instance: &Instance) -> Result<PinBinding, SymbolError> {
        self.validate()?;
        instance.validate().map_err(|error| SymbolError(error.0))?;
        if matches!(instance.master(), Master::Primitive(_)) {
            return Err(SymbolError(format!(
                "instance '{}' is a primitive '{}' instance; use bind_primitive with a \
                 PrimitiveDevice instead of bind_instance for symbol '{}'",
                instance.name(),
                instance.master().name(),
                self.name()
            )));
        }
        if instance.master().name() != self.name() {
            return Err(SymbolError(format!(
                "instance '{}' master '{}' does not match symbol '{}'",
                instance.name(),
                instance.master().name(),
                self.name()
            )));
        }
        if instance.terminals().len() != self.pins().len() {
            return Err(SymbolError(format!(
                "instance '{}' has {} terminals but symbol '{}' has {} pins",
                instance.name(),
                instance.terminals().len(),
                self.name(),
                self.pins().len()
            )));
        }
        let assignments = self
            .pins()
            .iter()
            .zip(instance.terminals())
            .map(|(pin, terminal)| PinAssignment {
                pin: pin.name().to_string(),
                terminal: terminal.clone(),
            })
            .collect();
        Ok(PinBinding { assignments })
    }

    /// Binds this symbol's pins positionally to a primitive `instance`
    /// described by `device`.
    ///
    /// Checks, in order: the instance must be a primitive instance (a
    /// subcircuit instance is directed to [`bind_instance`](Symbol::bind_instance));
    /// the device kind must be compatible with the instance's primitive
    /// kind (`Nmos`/`Pmos` to `Mosfet`, `Resistor` to `Resistor`,
    /// `Capacitor` to `Capacitor`; a diode device has no schematic
    /// primitive kind and is always an error); the symbol name must equal
    /// the device name; for MOSFET devices the instance's model or value
    /// must equal the device name; the symbol pin count, device terminal
    /// count, and instance terminal count must all agree; and the pin
    /// names must match the device terminal names in order. On success
    /// `assignments[i]` pairs pin `i` with terminal `i`, exactly as in
    /// [`bind_instance`](Symbol::bind_instance).
    ///
    /// The model check applies only to MOSFET devices. For resistor and
    /// capacitor devices the instance's model or value is a value token
    /// (such as `1k`), not a device name, so it is deliberately not
    /// compared with the device name; this asymmetry is intentional.
    pub fn bind_primitive(
        &self,
        instance: &Instance,
        device: &PrimitiveDevice,
    ) -> Result<PinBinding, SymbolError> {
        self.validate()?;
        instance.validate().map_err(|error| SymbolError(error.0))?;
        device.validate().map_err(|error| SymbolError(error.0))?;
        let Master::Primitive(instance_kind) = instance.master() else {
            return Err(SymbolError(format!(
                "instance '{}' master '{}' is a subcircuit, not a primitive; use \
                 bind_instance instead of bind_primitive for symbol '{}'",
                instance.name(),
                instance.master().name(),
                self.name()
            )));
        };
        let instance_kind = *instance_kind;
        match schematic_kind_for_primitive_device(device.kind) {
            None => {
                return Err(SymbolError(format!(
                    "device '{}' of kind 'diode' has no schematic primitive kind for \
                     instance '{}' of symbol '{}'",
                    device.name,
                    instance.name(),
                    self.name()
                )));
            }
            Some(expected) if expected != instance_kind => {
                return Err(SymbolError(format!(
                    "instance '{}' of kind '{}' does not match device '{}' of kind '{}' \
                     for symbol '{}'",
                    instance.name(),
                    instance_kind.canonical_name(),
                    device.name,
                    device.kind.canonical_name(),
                    self.name()
                )));
            }
            _ => {}
        }
        if self.name() != device.name {
            return Err(SymbolError(format!(
                "symbol '{}' does not match device '{}' for instance '{}'",
                self.name(),
                device.name,
                instance.name()
            )));
        }
        if device.kind.is_mosfet() && instance.model_or_value() != device.name {
            return Err(SymbolError(format!(
                "instance '{}' model or value '{}' does not match device '{}' for symbol '{}'",
                instance.name(),
                instance.model_or_value(),
                device.name,
                self.name()
            )));
        }
        if self.pins().len() != device.terminals.len()
            || device.terminals.len() != instance.terminals().len()
        {
            return Err(SymbolError(format!(
                "instance '{}' has {} terminals but symbol '{}' has {} pins and device '{}' \
                 has {} terminals",
                instance.name(),
                instance.terminals().len(),
                self.name(),
                self.pins().len(),
                device.name,
                device.terminals.len()
            )));
        }
        for (index, (pin, terminal)) in self.pins().iter().zip(&device.terminals).enumerate() {
            if pin.name() != terminal.name {
                return Err(SymbolError(format!(
                    "instance '{}' symbol '{}' pin '{}' at index {index} does not match \
                     device '{}' terminal '{}' at index {index}",
                    instance.name(),
                    self.name(),
                    pin.name(),
                    device.name,
                    terminal.name
                )));
            }
        }
        let assignments = self
            .pins()
            .iter()
            .zip(instance.terminals())
            .map(|(pin, terminal)| PinAssignment {
                pin: pin.name().to_string(),
                terminal: terminal.clone(),
            })
            .collect();
        Ok(PinBinding { assignments })
    }
}

impl Schematic {
    /// Binds `symbol` to the instance named `instance` in this schematic.
    ///
    /// See [`Symbol::bind_instance`]; a missing instance is an error.
    pub fn bind_symbol(&self, symbol: &Symbol, instance: &str) -> Result<PinBinding, SymbolError> {
        let target = self.instances().get(instance).ok_or_else(|| {
            SymbolError(format!(
                "instance '{instance}' does not exist in schematic '{}'",
                self.name()
            ))
        })?;
        symbol.bind_instance(target)
    }

    /// Binds `symbol` to the primitive instance named `instance_name` in
    /// this schematic, checked against `device`.
    ///
    /// See [`Symbol::bind_primitive`]; a missing instance is an error.
    pub fn bind_primitive_symbol(
        &self,
        symbol: &Symbol,
        instance_name: &str,
        device: &PrimitiveDevice,
    ) -> Result<PinBinding, SymbolError> {
        let target = self.instances().get(instance_name).ok_or_else(|| {
            SymbolError(format!(
                "instance '{instance_name}' does not exist in schematic '{}'",
                self.name()
            ))
        })?;
        symbol.bind_primitive(target, device)
    }
}
