//! Pin direction model and the caller-built pin registry ERC consumes.
//!
//! There is no PDK dependency here: a caller (schematic binding, netlist
//! import, or a PDK adapter in another crate) decides each device pin's
//! electrical direction and registers it in a [`PinMap`].

use std::collections::BTreeMap;

use crate::Terminal;

/// Electrical direction of a device pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PinDirection {
    /// The pin receives a signal.
    Input,
    /// The pin drives a signal.
    Output,
    /// The pin may drive or receive.
    Bidirectional,
    /// The pin has no electrical direction (two-terminal passives).
    Passive,
    /// The pin carries a power supply.
    Power,
    /// The pin carries the ground return.
    Ground,
}

impl PinDirection {
    /// Short stable name, used in violation messages.
    pub fn as_str(self) -> &'static str {
        match self {
            PinDirection::Input => "input",
            PinDirection::Output => "output",
            PinDirection::Bidirectional => "bidirectional",
            PinDirection::Passive => "passive",
            PinDirection::Power => "power",
            PinDirection::Ground => "ground",
        }
    }

    /// Whether the pin is an output driver.
    ///
    /// Bidirectional pins count as drivers only when the caller enables it.
    pub fn is_output_driver(self, bidirectional_counts_as_driver: bool) -> bool {
        match self {
            PinDirection::Output => true,
            PinDirection::Bidirectional => bidirectional_counts_as_driver,
            _ => false,
        }
    }

    /// Whether the pin can supply a level to its net.
    pub fn is_source(self, bidirectional_counts_as_driver: bool) -> bool {
        matches!(self, PinDirection::Power | PinDirection::Ground)
            || self.is_output_driver(bidirectional_counts_as_driver)
    }
}

impl std::fmt::Display for PinDirection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A device pin and its electrical direction.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DevicePin {
    pub instance: String,
    pub pin: String,
    pub direction: PinDirection,
}

impl DevicePin {
    /// A pin with a non-empty instance and pin name.
    pub fn new(
        instance: impl Into<String>,
        pin: impl Into<String>,
        direction: PinDirection,
    ) -> Result<Self, String> {
        let device_pin = DevicePin {
            instance: instance.into(),
            pin: pin.into(),
            direction,
        };
        if device_pin.instance.is_empty() || device_pin.pin.is_empty() {
            return Err("device pin instance and pin must not be empty".to_string());
        }
        Ok(device_pin)
    }

    /// The terminal reference of this pin.
    pub fn terminal(&self) -> Terminal {
        Terminal {
            instance: self.instance.clone(),
            pin: self.pin.clone(),
        }
    }
}

/// Direction registry keyed by [`Terminal`].
///
/// Callers build it from their own device knowledge; registering a terminal
/// again replaces its previous direction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PinMap {
    directions: BTreeMap<Terminal, PinDirection>,
}

impl PinMap {
    pub fn new() -> Self {
        PinMap::default()
    }

    /// Builds a registry from device pins; later duplicates win.
    pub fn from_pins(pins: impl IntoIterator<Item = DevicePin>) -> Self {
        let mut map = PinMap::new();
        for pin in pins {
            map.insert(pin);
        }
        map
    }

    /// Registers a pin, returning the direction it replaced.
    pub fn insert(&mut self, pin: DevicePin) -> Option<PinDirection> {
        self.directions.insert(pin.terminal(), pin.direction)
    }

    /// Registers a pin and returns the map (builder style).
    pub fn with_pin(mut self, pin: DevicePin) -> Self {
        self.insert(pin);
        self
    }

    /// The registered direction of `terminal`, if any.
    pub fn direction(&self, terminal: &Terminal) -> Option<PinDirection> {
        self.directions.get(terminal).copied()
    }

    pub fn len(&self) -> usize {
        self.directions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.directions.is_empty()
    }

    /// Registered pins in terminal order.
    pub fn iter(&self) -> impl Iterator<Item = (&Terminal, PinDirection)> {
        self.directions
            .iter()
            .map(|(terminal, direction)| (terminal, *direction))
    }
}

impl FromIterator<DevicePin> for PinMap {
    fn from_iter<T: IntoIterator<Item = DevicePin>>(iter: T) -> Self {
        PinMap::from_pins(iter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_keeps_the_latest_direction() {
        let terminal = Terminal::new("M1", "g").unwrap();
        let mut map = PinMap::new();
        assert_eq!(
            None,
            map.insert(DevicePin::new("M1", "g", PinDirection::Input).unwrap())
        );
        assert_eq!(
            Some(PinDirection::Input),
            map.insert(DevicePin::new("M1", "g", PinDirection::Output).unwrap())
        );
        assert_eq!(Some(PinDirection::Output), map.direction(&terminal));
        assert_eq!(1, map.len());
        assert!(!map.is_empty());
    }

    #[test]
    fn empty_device_pins_are_rejected() {
        assert!(DevicePin::new("", "g", PinDirection::Input).is_err());
        assert!(DevicePin::new("M1", "", PinDirection::Input).is_err());
    }
}
