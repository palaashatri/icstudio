//! Connectivity contract types: a named electrical net and the terminals it
//! joins, plus PDK-free electrical rule checks (ERC) and antenna-ratio checks.
//!
//! Netlisting lives in `icstudio-schematic`; this crate holds and validates
//! the connectivity values and checks them against caller-supplied pin
//! directions. Rust port of `dev.icstudio.connectivity`.

mod erc;
mod pins;

pub use erc::{
    AntennaAreas, ErcNetlist, ErcReport, ErcRule, ErcRules, ErcSeverity, ErcViolation, Marker,
    Port, check,
};
pub use pins::{DevicePin, PinDirection, PinMap};

/// A device pin reference: an instance name and one of its terminal names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Terminal {
    pub instance: String,
    pub pin: String,
}

impl Terminal {
    pub fn new(instance: impl Into<String>, pin: impl Into<String>) -> Result<Self, String> {
        let terminal = Terminal {
            instance: instance.into(),
            pin: pin.into(),
        };
        if terminal.instance.is_empty() || terminal.pin.is_empty() {
            return Err("terminal instance and pin must not be empty".to_string());
        }
        Ok(terminal)
    }
}

/// A named electrical net and the terminals it joins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Net {
    pub name: String,
    pub terminals: Vec<Terminal>,
}

impl Net {
    pub fn new(name: impl Into<String>, terminals: Vec<Terminal>) -> Result<Self, String> {
        let name = name.into();
        if name.is_empty() {
            return Err("net name must not be empty".to_string());
        }
        Ok(Net { name, terminals })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_holds_its_terminals_immutably() {
        let mut terminals = vec![Terminal::new("M1", "d").unwrap()];
        let net = Net::new("out", terminals.clone()).unwrap();
        terminals.push(Terminal::new("M2", "d").unwrap());
        assert_eq!(1, net.terminals.len());
    }

    #[test]
    fn empty_terminals_are_rejected() {
        assert!(Terminal::new("", "d").is_err());
        assert!(Net::new("", Vec::new()).is_err());
    }
}
