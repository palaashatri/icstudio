//! Primitive-device packages: named structural devices over a [`Technology`].
//!
//! A [`DevicePackage`] groups [`PrimitiveDevice`]s (MOSFETs, resistors,
//! capacitors, diodes) with a technology and a qualification flag. It carries
//! only structural metadata: terminal (pin) names, a model name, and default
//! parameters. It never contains foundry data, rule decks, or executable
//! models.
//!
//! # Built-in packages
//!
//! [`DevicePackage::sky130_style`] and [`DevicePackage::gf180_style`] are
//! clean-room structural scaffolds. They contain no foundry data and no
//! proprietary PDK content, and they are **not** qualified against the real
//! Sky130 or GF180 open PDKs. The only layer mapping taken from recorded
//! ICStudio demo data is `metal1` drawing/pin (68/20 and 68/16); the `diff` and
//! `poly` layers use synthetic placeholder GDS numbers.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Layer, PdkError, Technology, invalid, validate_identifier};

/// The primitive device classes a package can declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrimitiveDeviceKind {
    Nmos,
    Pmos,
    Resistor,
    Capacitor,
    Diode,
}

impl PrimitiveDeviceKind {
    /// Number of terminals the SPICE device requires: four for MOSFETs
    /// (`d g s b`), two for resistors, capacitors, and diodes.
    pub fn terminal_count(self) -> usize {
        match self {
            PrimitiveDeviceKind::Nmos | PrimitiveDeviceKind::Pmos => 4,
            PrimitiveDeviceKind::Resistor
            | PrimitiveDeviceKind::Capacitor
            | PrimitiveDeviceKind::Diode => 2,
        }
    }

    /// True for the two MOSFET polarities.
    pub fn is_mosfet(self) -> bool {
        matches!(self, PrimitiveDeviceKind::Nmos | PrimitiveDeviceKind::Pmos)
    }

    /// Stable lower-case name used in messages.
    pub fn canonical_name(self) -> &'static str {
        match self {
            PrimitiveDeviceKind::Nmos => "nmos",
            PrimitiveDeviceKind::Pmos => "pmos",
            PrimitiveDeviceKind::Resistor => "resistor",
            PrimitiveDeviceKind::Capacitor => "capacitor",
            PrimitiveDeviceKind::Diode => "diode",
        }
    }

    /// Parses the stable lower-case name produced by [`Self::canonical_name`].
    pub fn from_canonical_name(name: &str) -> Option<Self> {
        match name {
            "nmos" => Some(PrimitiveDeviceKind::Nmos),
            "pmos" => Some(PrimitiveDeviceKind::Pmos),
            "resistor" => Some(PrimitiveDeviceKind::Resistor),
            "capacitor" => Some(PrimitiveDeviceKind::Capacitor),
            "diode" => Some(PrimitiveDeviceKind::Diode),
            _ => None,
        }
    }
}

/// One primitive device descriptor: pins, model name, and default parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimitiveDevice {
    /// Unique device name inside its package; also the schematic model name.
    pub name: String,
    pub kind: PrimitiveDeviceKind,
    /// Pin names, ordered as the SPICE terminals are.
    pub terminals: Vec<String>,
    /// Model card name referenced by instances of this device.
    pub model: String,
    /// Default parameters, overridden by instance parameters when bound.
    pub parameters: BTreeMap<String, String>,
}

impl PrimitiveDevice {
    pub fn new(
        name: impl Into<String>,
        kind: PrimitiveDeviceKind,
        terminals: Vec<String>,
        model: impl Into<String>,
        parameters: BTreeMap<String, String>,
    ) -> Result<Self, PdkError> {
        let device = PrimitiveDevice {
            name: name.into(),
            kind,
            terminals,
            model: model.into(),
            parameters,
        };
        device.validate()?;
        Ok(device)
    }

    /// Re-checks name/model identifiers, terminal arity and uniqueness, and
    /// parameter identifiers.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_identifier("device", &self.name)?;
        validate_identifier("model", &self.model)?;
        let expected = self.kind.terminal_count();
        if self.terminals.len() != expected {
            return Err(invalid(format!(
                "device '{}' of kind '{}' requires {expected} terminals, found {}",
                self.name,
                self.kind.canonical_name(),
                self.terminals.len()
            )));
        }
        let mut seen = BTreeSet::new();
        for terminal in &self.terminals {
            validate_identifier("terminal", terminal)?;
            if !seen.insert(terminal) {
                return Err(invalid(format!(
                    "device '{}' has duplicate terminal '{terminal}'",
                    self.name
                )));
            }
        }
        for (name, value) in &self.parameters {
            validate_identifier("parameter", name)?;
            validate_identifier("parameter value", value)?;
        }
        Ok(())
    }
}

/// A named set of primitive devices over one technology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePackage {
    name: String,
    technology: Technology,
    qualified: bool,
    devices: BTreeMap<String, PrimitiveDevice>,
}

impl DevicePackage {
    pub fn create(
        name: impl Into<String>,
        technology: Technology,
        qualified: bool,
    ) -> Result<Self, PdkError> {
        let name = name.into();
        validate_identifier("device package", &name)?;
        technology.validate()?;
        Ok(DevicePackage {
            name,
            technology,
            qualified,
            devices: BTreeMap::new(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn technology(&self) -> &Technology {
        &self.technology
    }

    /// Whether the package has been qualified against a real PDK. Both
    /// built-in scaffolds are unqualified.
    pub fn qualified(&self) -> bool {
        self.qualified
    }

    pub fn devices(&self) -> &BTreeMap<String, PrimitiveDevice> {
        &self.devices
    }

    /// Adds a validated device; duplicate names are rejected.
    pub fn add_device(&mut self, device: PrimitiveDevice) -> Result<(), PdkError> {
        device.validate()?;
        if self.devices.contains_key(&device.name) {
            return Err(invalid(format!("device '{}' already exists", device.name)));
        }
        self.devices.insert(device.name.clone(), device);
        Ok(())
    }

    pub fn device(&self, name: &str) -> Option<&PrimitiveDevice> {
        self.devices.get(name)
    }

    /// Re-validates every invariant, including map-key consistency.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_identifier("device package", &self.name)?;
        self.technology.validate()?;
        for (key, device) in &self.devices {
            if *key != device.name {
                return Err(invalid(format!("device map key '{key}' is inconsistent")));
            }
            device.validate()?;
        }
        Ok(())
    }

    /// Clean-room structural scaffold inspired by the Sky130 device set.
    ///
    /// It is not the Sky130 PDK, contains no foundry data, and is not
    /// qualified. See the module documentation.
    pub fn sky130_style() -> Self {
        structural_scaffold("sky130_style").expect("built-in structural scaffold is valid")
    }

    /// Clean-room structural scaffold inspired by the GF180 device set.
    ///
    /// It is not the GF180 PDK, contains no foundry data, and is not
    /// qualified. See the module documentation.
    pub fn gf180_style() -> Self {
        structural_scaffold("gf180_style").expect("built-in structural scaffold is valid")
    }
}

fn structural_scaffold(name: &str) -> Result<DevicePackage, PdkError> {
    let mut technology = Technology::create(name, 1000)?;
    // Recorded ICStudio demo mapping (open-demo.pdk).
    technology.add_layer(Layer::new("metal1", "drawing", 68, 20))?;
    technology.add_layer(Layer::new("metal1", "pin", 68, 16))?;
    // Synthetic placeholders: deliberately not real open-PDK layer numbers.
    technology.add_layer(Layer::new("diff", "drawing", 900, 0))?;
    technology.add_layer(Layer::new("poly", "drawing", 901, 0))?;
    let mut package = DevicePackage::create(name, technology, false)?;
    package.add_device(mosfet_device("nmos", PrimitiveDeviceKind::Nmos))?;
    package.add_device(mosfet_device("pmos", PrimitiveDeviceKind::Pmos))?;
    package.add_device(two_terminal_device(
        "res",
        PrimitiveDeviceKind::Resistor,
        "1k",
    ))?;
    package.add_device(two_terminal_device(
        "cap",
        PrimitiveDeviceKind::Capacitor,
        "1p",
    ))?;
    Ok(package)
}

fn mosfet_device(name: &str, kind: PrimitiveDeviceKind) -> PrimitiveDevice {
    let mut parameters = BTreeMap::new();
    parameters.insert("w".to_string(), "1u".to_string());
    parameters.insert("l".to_string(), "0.15u".to_string());
    let terminals = ["d", "g", "s", "b"]
        .iter()
        .map(|pin| pin.to_string())
        .collect();
    PrimitiveDevice::new(name, kind, terminals, name, parameters)
        .expect("built-in MOSFET descriptor is valid")
}

fn two_terminal_device(name: &str, kind: PrimitiveDeviceKind, value: &str) -> PrimitiveDevice {
    let mut parameters = BTreeMap::new();
    parameters.insert("value".to_string(), value.to_string());
    let terminals = ["p", "n"].iter().map(|pin| pin.to_string()).collect();
    PrimitiveDevice::new(name, kind, terminals, name, parameters)
        .expect("built-in two-terminal descriptor is valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PdkCodec;

    fn mosfet(name: &str, terminals: &[&str]) -> Result<PrimitiveDevice, PdkError> {
        PrimitiveDevice::new(
            name,
            PrimitiveDeviceKind::Nmos,
            terminals.iter().map(|pin| pin.to_string()).collect(),
            "nmos",
            BTreeMap::new(),
        )
    }

    #[test]
    fn mosfets_require_four_terminals() {
        assert!(mosfet("m", &["d", "g", "s", "b"]).is_ok());
        let error = mosfet("m", &["d", "g", "s"]).unwrap_err();
        assert!(error.0.contains("4 terminals"), "{}", error.0);
    }

    #[test]
    fn two_terminal_devices_require_two_terminals() {
        let error = PrimitiveDevice::new(
            "r",
            PrimitiveDeviceKind::Resistor,
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            "res",
            BTreeMap::new(),
        )
        .unwrap_err();
        assert!(error.0.contains("2 terminals"), "{}", error.0);
        assert!(
            PrimitiveDevice::new(
                "d",
                PrimitiveDeviceKind::Diode,
                vec!["a".to_string(), "b".to_string()],
                "diode",
                BTreeMap::new(),
            )
            .is_ok()
        );
    }

    #[test]
    fn duplicate_terminal_names_are_rejected() {
        let error = mosfet("m", &["d", "g", "s", "s"]).unwrap_err();
        assert!(error.0.contains("duplicate terminal 's'"), "{}", error.0);
    }

    #[test]
    fn empty_names_are_rejected() {
        assert!(mosfet("", &["d", "g", "s", "b"]).is_err());
        assert!(
            PrimitiveDevice::new(
                "m",
                PrimitiveDeviceKind::Nmos,
                ["d", "g", "s", "b"]
                    .iter()
                    .map(|pin| pin.to_string())
                    .collect(),
                "",
                BTreeMap::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn device_names_are_unique_in_a_package() {
        let mut package = DevicePackage::sky130_style();
        let device = package.device("nmos").unwrap().clone();
        let error = package.add_device(device).unwrap_err();
        assert!(error.0.contains("already exists"), "{}", error.0);
    }

    #[test]
    fn both_builtins_validate() {
        for package in [DevicePackage::sky130_style(), DevicePackage::gf180_style()] {
            package.validate().unwrap();
            assert!(!package.qualified());
            assert_eq!(package.technology().dbu_per_micron(), 1000);
            let metal1 = package.technology().layer("metal1", "drawing").unwrap();
            assert_eq!((metal1.gds_layer, metal1.gds_datatype), (68, 20));
            assert_eq!(
                package
                    .technology()
                    .layer("metal1", "pin")
                    .unwrap()
                    .gds_datatype,
                16
            );
            for name in ["nmos", "pmos", "res", "cap"] {
                assert!(package.device(name).is_some(), "{name} missing");
            }
        }
    }

    #[test]
    fn builtin_technology_round_trips_through_pdk_codec() {
        for package in [DevicePackage::sky130_style(), DevicePackage::gf180_style()] {
            let text = PdkCodec::serialize(package.technology()).unwrap();
            let decoded = PdkCodec::deserialize(&text).unwrap();
            assert_eq!(&decoded, package.technology());
        }
    }

    #[test]
    fn unknown_device_lookup_is_none() {
        let package = DevicePackage::sky130_style();
        assert!(package.device("nope").is_none());
        assert_eq!(
            package.device("nmos").unwrap().kind,
            PrimitiveDeviceKind::Nmos
        );
    }
}
