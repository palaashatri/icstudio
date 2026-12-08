//! Binding a symbol's ordered pins to a schematic instance's terminals.
//!
//! An instance's terminals are positional: terminal `i` connects to pin `i`
//! of its master. Binding verifies that the instance names the symbol as its
//! master and has exactly one terminal per pin, then returns the ordered
//! pin-to-terminal mapping.

use super::ir::{Symbol, SymbolError};
use crate::ir::{Instance, Schematic};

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
    /// with terminal `i`.
    pub fn bind_instance(&self, instance: &Instance) -> Result<PinBinding, SymbolError> {
        self.validate()?;
        instance.validate().map_err(|error| SymbolError(error.0))?;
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
}
