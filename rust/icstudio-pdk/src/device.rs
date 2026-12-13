//! Primitive-device packages: named structural devices over a [`Technology`].
//!
//! A [`DevicePackage`] groups [`PrimitiveDevice`]s (MOSFETs, resistors,
//! capacitors, diodes) with a technology and a qualification flag. It carries
//! only structural metadata: structured terminals (name plus
//! [`TerminalDirection`]), a model name, default parameters, and typed
//! parameter definitions ([`ParameterDef`]). It never contains foundry data,
//! rule decks, or executable models.
//!
//! # Terminals and parameter definitions
//!
//! Every terminal carries a direction using the same text tokens as the
//! schematic pin direction (`input`, `output`, `bidirectional`, `passive`,
//! `power`). Built-in scaffolds use `d`/`s` bidirectional, `g` input, and
//! `b` passive for MOSFETs, and passive for both resistor/capacitor
//! terminals (see [`default_direction`] for the v1 backfill convention).
//!
//! A device's `parameter_defs` constrain its default parameters: definition
//! names are unique, each definition is intrinsically valid
//! ([`ParameterDef::validate`]; its `min`/`max` bounds are persisted as
//! exact strings and parsed only at validation time -- see
//! [`ParameterDef::check_value`] for the minima/maxima semantics), and every
//! definition names a key present in the device's default `parameters`.
//! Defaults without a definition are allowed and pass through unconstrained.
//! Scaffold MOSFETs define unbounded `w`/`l` number parameters. Resistor
//! and capacitor scaffolds deliberately declare no definitions yet: the
//! value semantics of their shared `value` default (resistance/capacitance
//! scaling and whether it is a plain number or a token) are pending a
//! decision, so inventing a definition now could constrain values wrongly.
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

use crate::{
    Layer, ParameterDef, ParameterType, PdkError, Technology, invalid, validate_identifier,
};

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

/// The electrical direction of a primitive-device terminal.
///
/// Text tokens are identical to the schematic pin-direction tokens
/// (`input`, `output`, `bidirectional`, `passive`, `power`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TerminalDirection {
    Input,
    Output,
    Bidirectional,
    Passive,
    Power,
}

impl TerminalDirection {
    /// Every direction, in durable text order.
    pub const ALL: [TerminalDirection; 5] = [
        TerminalDirection::Input,
        TerminalDirection::Output,
        TerminalDirection::Bidirectional,
        TerminalDirection::Passive,
        TerminalDirection::Power,
    ];

    /// Stable lowercase text form.
    pub fn text(self) -> &'static str {
        match self {
            TerminalDirection::Input => "input",
            TerminalDirection::Output => "output",
            TerminalDirection::Bidirectional => "bidirectional",
            TerminalDirection::Passive => "passive",
            TerminalDirection::Power => "power",
        }
    }

    /// Parses the text form produced by [`Self::text`]; unknown tokens are
    /// rejected with a named error.
    pub fn parse(text: &str) -> Result<Self, PdkError> {
        match text {
            "input" => Ok(TerminalDirection::Input),
            "output" => Ok(TerminalDirection::Output),
            "bidirectional" => Ok(TerminalDirection::Bidirectional),
            "passive" => Ok(TerminalDirection::Passive),
            "power" => Ok(TerminalDirection::Power),
            other => Err(invalid(format!("unknown terminal direction '{other}'"))),
        }
    }
}

impl std::fmt::Display for TerminalDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// One structured terminal of a primitive device: a pin name plus its
/// electrical direction. Ordered as the SPICE terminals are.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrimitiveTerminal {
    /// Terminal (pin) name.
    pub name: String,
    /// Electrical direction of the terminal.
    pub direction: TerminalDirection,
}

impl PrimitiveTerminal {
    /// A validated terminal.
    pub fn new(name: impl Into<String>, direction: TerminalDirection) -> Result<Self, PdkError> {
        let terminal = PrimitiveTerminal {
            name: name.into(),
            direction,
        };
        terminal.validate()?;
        Ok(terminal)
    }

    /// Re-checks the terminal name identifier.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_identifier("terminal", &self.name)
    }
}

/// The direction backfilled for a version-1 pack terminal (which stored
/// names only), by device kind and terminal name: MOSFET `d`/`s` are
/// bidirectional, `g` is input, and every other MOSFET terminal (including
/// bulk `b`) is passive; two-terminal devices are passive. `index` is part
/// of the kind convention signature but the current rules are name-based
/// for MOSFETs and uniform for two-terminal devices.
pub fn default_direction(
    kind: PrimitiveDeviceKind,
    _index: usize,
    terminal_name: &str,
) -> TerminalDirection {
    if kind.is_mosfet() {
        match terminal_name {
            "d" | "s" => TerminalDirection::Bidirectional,
            "g" => TerminalDirection::Input,
            _ => TerminalDirection::Passive,
        }
    } else {
        TerminalDirection::Passive
    }
}

/// One primitive device descriptor: structured terminals, model name,
/// default parameters, and typed parameter definitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimitiveDevice {
    /// Unique device name inside its package; also the schematic model name.
    pub name: String,
    pub kind: PrimitiveDeviceKind,
    /// Structured terminals, ordered as the SPICE terminals are.
    pub terminals: Vec<PrimitiveTerminal>,
    /// Model card name referenced by instances of this device.
    pub model: String,
    /// Default parameters, overridden by instance parameters when bound.
    pub parameters: BTreeMap<String, String>,
    /// Typed definitions constraining named default parameters. A default
    /// without a definition passes through unconstrained.
    pub parameter_defs: Vec<ParameterDef>,
}

impl PrimitiveDevice {
    pub fn new(
        name: impl Into<String>,
        kind: PrimitiveDeviceKind,
        terminals: Vec<PrimitiveTerminal>,
        model: impl Into<String>,
        parameters: BTreeMap<String, String>,
        parameter_defs: Vec<ParameterDef>,
    ) -> Result<Self, PdkError> {
        let device = PrimitiveDevice {
            name: name.into(),
            kind,
            terminals,
            model: model.into(),
            parameters,
            parameter_defs,
        };
        device.validate()?;
        Ok(device)
    }

    /// Re-checks name/model identifiers, terminal arity and uniqueness,
    /// parameter identifiers, and the parameter definitions: names unique,
    /// each intrinsically valid, and every definition naming a default
    /// parameter (defaults without definitions pass through).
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
            terminal.validate()?;
            if !seen.insert(terminal.name.as_str()) {
                return Err(invalid(format!(
                    "device '{}' has duplicate terminal '{}'",
                    self.name, terminal.name
                )));
            }
        }
        for (name, value) in &self.parameters {
            validate_identifier("parameter", name)?;
            validate_identifier("parameter value", value)?;
        }
        let mut def_names = BTreeSet::new();
        for def in &self.parameter_defs {
            def.validate()?;
            if !def_names.insert(def.name.as_str()) {
                return Err(invalid(format!(
                    "device '{}' has duplicate parameter definition '{}'",
                    self.name, def.name
                )));
            }
            if !self.parameters.contains_key(&def.name) {
                return Err(invalid(format!(
                    "device '{}' parameter definition '{}' does not name a declared parameter",
                    self.name, def.name
                )));
            }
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
    package.add_device(diode_device())?;
    Ok(package)
}

fn mosfet_device(name: &str, kind: PrimitiveDeviceKind) -> PrimitiveDevice {
    let mut parameters = BTreeMap::new();
    parameters.insert("w".to_string(), "1u".to_string());
    parameters.insert("l".to_string(), "0.15u".to_string());
    // ERC-convention directions: drain/source bidirectional, gate input,
    // bulk passive (not power, for ERC continuity).
    let terminals = vec![
        PrimitiveTerminal {
            name: "d".to_string(),
            direction: TerminalDirection::Bidirectional,
        },
        PrimitiveTerminal {
            name: "g".to_string(),
            direction: TerminalDirection::Input,
        },
        PrimitiveTerminal {
            name: "s".to_string(),
            direction: TerminalDirection::Bidirectional,
        },
        PrimitiveTerminal {
            name: "b".to_string(),
            direction: TerminalDirection::Passive,
        },
    ];
    // Unbounded number definitions: no invented w/l bounds.
    let parameter_defs = vec![
        ParameterDef::new("w", ParameterType::Number).expect("w definition is valid"),
        ParameterDef::new("l", ParameterType::Number).expect("l definition is valid"),
    ];
    PrimitiveDevice::new(name, kind, terminals, name, parameters, parameter_defs)
        .expect("built-in MOSFET descriptor is valid")
}

fn two_terminal_device(name: &str, kind: PrimitiveDeviceKind, value: &str) -> PrimitiveDevice {
    let mut parameters = BTreeMap::new();
    parameters.insert("value".to_string(), value.to_string());
    let terminals = vec![
        PrimitiveTerminal {
            name: "p".to_string(),
            direction: TerminalDirection::Passive,
        },
        PrimitiveTerminal {
            name: "n".to_string(),
            direction: TerminalDirection::Passive,
        },
    ];
    // Resistor/capacitor parameter definitions are deferred (none here):
    // the `value` default's value semantics -- resistance/capacitance
    // scaling and number-versus-token typing -- are pending a decision, so
    // the default passes through unconstrained for now. See module docs.
    PrimitiveDevice::new(name, kind, terminals, name, parameters, Vec::new())
        .expect("built-in two-terminal descriptor is valid")
}

fn diode_device() -> PrimitiveDevice {
    // Unlike res/cap, the diode carries no `value` default: its model
    // slot carries the model name ("diode"), matching the palette.
    let terminals = vec![
        PrimitiveTerminal {
            name: "a".to_string(),
            direction: TerminalDirection::Passive,
        },
        PrimitiveTerminal {
            name: "k".to_string(),
            direction: TerminalDirection::Passive,
        },
    ];
    PrimitiveDevice::new(
        "diode",
        PrimitiveDeviceKind::Diode,
        terminals,
        "diode",
        BTreeMap::new(),
        Vec::new(),
    )
    .expect("built-in diode descriptor is valid")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PdkCodec;

    fn term(name: &str, direction: TerminalDirection) -> PrimitiveTerminal {
        PrimitiveTerminal {
            name: name.to_string(),
            direction,
        }
    }

    fn mosfet(name: &str, terminals: &[&str]) -> Result<PrimitiveDevice, PdkError> {
        PrimitiveDevice::new(
            name,
            PrimitiveDeviceKind::Nmos,
            terminals
                .iter()
                .enumerate()
                .map(|(index, pin)| {
                    term(
                        pin,
                        default_direction(PrimitiveDeviceKind::Nmos, index, pin),
                    )
                })
                .collect(),
            "nmos",
            BTreeMap::new(),
            Vec::new(),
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
        let passive = TerminalDirection::Passive;
        let error = PrimitiveDevice::new(
            "r",
            PrimitiveDeviceKind::Resistor,
            vec![term("a", passive), term("b", passive), term("c", passive)],
            "res",
            BTreeMap::new(),
            Vec::new(),
        )
        .unwrap_err();
        assert!(error.0.contains("2 terminals"), "{}", error.0);
        assert!(
            PrimitiveDevice::new(
                "d",
                PrimitiveDeviceKind::Diode,
                vec![term("a", passive), term("b", passive)],
                "diode",
                BTreeMap::new(),
                Vec::new(),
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
                    .enumerate()
                    .map(|(index, pin)| {
                        term(
                            pin,
                            default_direction(PrimitiveDeviceKind::Nmos, index, pin),
                        )
                    })
                    .collect(),
                "",
                BTreeMap::new(),
                Vec::new(),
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
            for name in ["nmos", "pmos", "res", "cap", "diode"] {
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

    #[test]
    fn terminal_direction_text_round_trips_and_rejects_unknown() {
        for (direction, text) in [
            (TerminalDirection::Input, "input"),
            (TerminalDirection::Output, "output"),
            (TerminalDirection::Bidirectional, "bidirectional"),
            (TerminalDirection::Passive, "passive"),
            (TerminalDirection::Power, "power"),
        ] {
            assert_eq!(direction.text(), text);
            assert_eq!(direction.to_string(), text);
            assert_eq!(TerminalDirection::parse(text).unwrap(), direction);
        }
        let error = TerminalDirection::parse("sideways").unwrap_err();
        assert_eq!(error.0, "unknown terminal direction 'sideways'");
    }

    #[test]
    fn default_direction_follows_kind_conventions() {
        for kind in [PrimitiveDeviceKind::Nmos, PrimitiveDeviceKind::Pmos] {
            assert_eq!(
                default_direction(kind, 0, "d"),
                TerminalDirection::Bidirectional
            );
            assert_eq!(default_direction(kind, 1, "g"), TerminalDirection::Input);
            assert_eq!(
                default_direction(kind, 2, "s"),
                TerminalDirection::Bidirectional
            );
            assert_eq!(default_direction(kind, 3, "b"), TerminalDirection::Passive);
            assert_eq!(default_direction(kind, 3, "x"), TerminalDirection::Passive);
        }
        for kind in [
            PrimitiveDeviceKind::Resistor,
            PrimitiveDeviceKind::Capacitor,
            PrimitiveDeviceKind::Diode,
        ] {
            assert_eq!(default_direction(kind, 0, "p"), TerminalDirection::Passive);
            assert_eq!(default_direction(kind, 1, "n"), TerminalDirection::Passive);
            assert_eq!(default_direction(kind, 0, "d"), TerminalDirection::Passive);
        }
    }

    #[test]
    fn scaffold_directions_and_parameter_defs() {
        for package in [DevicePackage::sky130_style(), DevicePackage::gf180_style()] {
            for name in ["nmos", "pmos"] {
                let device = package.device(name).unwrap();
                let directions: Vec<(&str, TerminalDirection)> = device
                    .terminals
                    .iter()
                    .map(|terminal| (terminal.name.as_str(), terminal.direction))
                    .collect();
                assert_eq!(
                    directions,
                    [
                        ("d", TerminalDirection::Bidirectional),
                        ("g", TerminalDirection::Input),
                        ("s", TerminalDirection::Bidirectional),
                        ("b", TerminalDirection::Passive),
                    ],
                    "{name}"
                );
                let def_names: Vec<&str> = device
                    .parameter_defs
                    .iter()
                    .map(|def| def.name.as_str())
                    .collect();
                assert_eq!(def_names, ["w", "l"], "{name}");
                for def in &device.parameter_defs {
                    assert_eq!(def.param_type, ParameterType::Number);
                    assert_eq!(def.min, None);
                    assert_eq!(def.max, None);
                    assert!(def.values.is_empty());
                    assert!(def.visible);
                }
            }
            for name in ["res", "cap"] {
                let device = package.device(name).unwrap();
                let directions: Vec<(&str, TerminalDirection)> = device
                    .terminals
                    .iter()
                    .map(|terminal| (terminal.name.as_str(), terminal.direction))
                    .collect();
                assert_eq!(
                    directions,
                    [
                        ("p", TerminalDirection::Passive),
                        ("n", TerminalDirection::Passive),
                    ],
                    "{name}"
                );
                assert!(device.parameter_defs.is_empty(), "{name} defs deferred");
                assert!(device.parameters.contains_key("value"), "{name}");
            }
            let diode = package.device("diode").unwrap();
            assert_eq!(diode.kind, PrimitiveDeviceKind::Diode);
            assert_eq!(diode.model, "diode");
            let directions: Vec<(&str, TerminalDirection)> = diode
                .terminals
                .iter()
                .map(|terminal| (terminal.name.as_str(), terminal.direction))
                .collect();
            assert_eq!(
                directions,
                [
                    ("a", TerminalDirection::Passive),
                    ("k", TerminalDirection::Passive),
                ],
                "diode"
            );
            assert!(diode.parameters.is_empty(), "diode parameters");
            assert!(diode.parameter_defs.is_empty(), "diode defs");
        }
    }

    #[test]
    fn parameter_def_validation_rules() {
        let mut parameters = BTreeMap::new();
        parameters.insert("w".to_string(), "1u".to_string());
        parameters.insert("mode".to_string(), "fast".to_string());
        let terminals = || {
            ["d", "g", "s", "b"]
                .iter()
                .enumerate()
                .map(|(index, pin)| {
                    term(
                        pin,
                        default_direction(PrimitiveDeviceKind::Nmos, index, pin),
                    )
                })
                .collect::<Vec<_>>()
        };
        let w_def = || ParameterDef::new("w", ParameterType::Number).unwrap();

        // A valid def naming a default passes; a default without a def
        // (mode, here) passes through unconstrained.
        assert!(
            PrimitiveDevice::new(
                "m",
                PrimitiveDeviceKind::Nmos,
                terminals(),
                "nmos",
                parameters.clone(),
                vec![w_def()],
            )
            .is_ok()
        );

        // Duplicate def names are rejected.
        let error = PrimitiveDevice::new(
            "m",
            PrimitiveDeviceKind::Nmos,
            terminals(),
            "nmos",
            parameters.clone(),
            vec![w_def(), w_def()],
        )
        .unwrap_err();
        assert!(
            error.0.contains("duplicate parameter definition 'w'"),
            "{}",
            error.0
        );

        // A def naming no default parameter is rejected.
        let ghost = ParameterDef::new("ghost", ParameterType::Number).unwrap();
        let error = PrimitiveDevice::new(
            "m",
            PrimitiveDeviceKind::Nmos,
            terminals(),
            "nmos",
            parameters.clone(),
            vec![ghost],
        )
        .unwrap_err();
        assert!(
            error
                .0
                .contains("parameter definition 'ghost' does not name a declared parameter"),
            "{}",
            error.0
        );

        // Intrinsically invalid defs are rejected via ParameterDef::validate
        // (enum without values).
        let bad = ParameterDef::new("mode", ParameterType::Enum).unwrap();
        let error = PrimitiveDevice::new(
            "m",
            PrimitiveDeviceKind::Nmos,
            terminals(),
            "nmos",
            parameters,
            vec![bad],
        )
        .unwrap_err();
        assert!(
            error.0.contains(
                "parameter definition 'mode' of type enum must declare at least one value"
            ),
            "{}",
            error.0
        );
    }
}
