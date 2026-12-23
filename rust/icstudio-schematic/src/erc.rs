//! Electrical rule check of a stored schematic: builds the connectivity ERC
//! input from the schematic IR, shared by the workbench and the CLI.

use std::collections::BTreeMap;

use icstudio_connectivity::{
    DevicePin, ErcNetlist, ErcReport, ErcRules, Net, PinDirection as ErcDirection, PinMap, Port,
    Terminal, check as erc_check,
};

use crate::{DeviceKind, Master, PinDirection, Schematic};

/// Runs the default electrical rules over one schematic.
pub fn check(schematic: &Schematic) -> ErcReport {
    erc_check(&erc_netlist(schematic), &ErcRules::default())
}

/// Pin name of one terminal of an instance, by device convention.
pub fn terminal_pin_name(master: &Master, index: usize) -> String {
    let names: &[&str] = match master {
        Master::Primitive(DeviceKind::Mosfet) => &["d", "g", "s", "b"],
        Master::Primitive(DeviceKind::Diode) => &["a", "k"],
        Master::Primitive(DeviceKind::Resistor)
        | Master::Primitive(DeviceKind::Capacitor)
        | Master::Primitive(DeviceKind::VoltageSource)
        | Master::Primitive(DeviceKind::CurrentSource) => &["p", "n"],
        _ => &[],
    };
    names
        .get(index)
        .map(|name| name.to_string())
        .unwrap_or_else(|| format!("t{index}"))
}

/// Electrical direction ERC assumes for one terminal.
///
/// The schematic IR has no per-pin directions for primitives, so this is the
/// device-class convention: a voltage or current source drives, a MOSFET
/// gate receives, drain/source are bidirectional, and everything else is
/// passive. A current source's pin 0 (`p`) is `Output`, mirroring the
/// voltage source: ERC treats the source as driving its terminal net, and
/// (again mirroring the voltage source, whose every pin is `Output`) the
/// non-zero pin is `Output` too rather than inventing a per-pin split the
/// IR does not carry.
pub fn erc_pin_direction(master: &Master, index: usize) -> ErcDirection {
    match master {
        Master::Primitive(DeviceKind::VoltageSource)
        | Master::Primitive(DeviceKind::CurrentSource) => ErcDirection::Output,
        Master::Primitive(DeviceKind::Mosfet) => match index {
            1 => ErcDirection::Input,
            0 | 2 => ErcDirection::Bidirectional,
            _ => ErcDirection::Passive,
        },
        _ => ErcDirection::Passive,
    }
}

/// Maps a stored schematic port direction (the symbol
/// [`PinDirection`]) to the connectivity ERC direction: input,
/// output, bidirectional, passive, and power carry over one-to-one.
pub fn erc_port_direction(direction: PinDirection) -> ErcDirection {
    match direction {
        PinDirection::Input => ErcDirection::Input,
        PinDirection::Output => ErcDirection::Output,
        PinDirection::Bidirectional => ErcDirection::Bidirectional,
        PinDirection::Passive => ErcDirection::Passive,
        PinDirection::Power => ErcDirection::Power,
    }
}

/// ERC input built from a schematic: one net per terminal name, a pin
/// registry with device directions, and the schematic ports.
pub fn erc_netlist(schematic: &Schematic) -> ErcNetlist {
    let mut nets: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    let mut pins = PinMap::new();
    for instance in schematic.instances().values() {
        for (index, net) in instance.terminals().iter().enumerate() {
            let pin = terminal_pin_name(instance.master(), index);
            nets.entry(net.clone()).or_default().push(Terminal {
                instance: instance.name().to_string(),
                pin: pin.clone(),
            });
            if let Ok(device_pin) = DevicePin::new(
                instance.name(),
                pin,
                erc_pin_direction(instance.master(), index),
            ) {
                pins.insert(device_pin);
            }
        }
    }
    let nets = nets
        .into_iter()
        .filter_map(|(name, terminals)| Net::new(name, terminals).ok())
        .collect();
    let mut netlist = ErcNetlist::new(nets, pins);
    for port in schematic.ports() {
        if let Ok(port) = Port::new(
            port.clone(),
            port.clone(),
            erc_port_direction(schematic.port_direction(port)),
        ) {
            netlist = netlist.with_port(port);
        }
    }
    netlist
}
