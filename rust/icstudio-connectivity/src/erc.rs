//! Electrical rule checks (ERC) and antenna-ratio checks over a netlist-like
//! connectivity input.
//!
//! The checker is PDK-free: pin directions come from a caller-built
//! [`PinMap`], ports and antenna areas are optional caller data, and every
//! rule is switched in [`ErcRules`]. Violations are returned in a
//! deterministic order, so equal input always yields an equal report.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Net, PinDirection, PinMap, Terminal};

/// One electrical rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErcRule {
    /// A pin is alone on its net and the net has no port.
    FloatingPin,
    /// More than one output driver shares a net.
    MultipleDrivers,
    /// Port directions conflict with each other or with a net driver.
    PortMismatch,
    /// An input pin has nothing driving its net.
    UndrivenInput,
    /// A net ties power and ground pins together.
    ShortedPowerGround,
    /// A net's metal/gate area ratio exceeds the configured threshold.
    AntennaRatio,
}

impl ErcRule {
    /// Every rule, in report order.
    pub const ALL: [ErcRule; 6] = [
        ErcRule::FloatingPin,
        ErcRule::MultipleDrivers,
        ErcRule::PortMismatch,
        ErcRule::UndrivenInput,
        ErcRule::ShortedPowerGround,
        ErcRule::AntennaRatio,
    ];

    /// Short stable name, used in violation messages.
    pub fn as_str(self) -> &'static str {
        match self {
            ErcRule::FloatingPin => "floating_pin",
            ErcRule::MultipleDrivers => "multiple_drivers",
            ErcRule::PortMismatch => "port_mismatch",
            ErcRule::UndrivenInput => "undriven_input",
            ErcRule::ShortedPowerGround => "shorted_power_ground",
            ErcRule::AntennaRatio => "antenna_ratio",
        }
    }
}

impl std::fmt::Display for ErcRule {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Severity of one violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErcSeverity {
    Warning,
    Error,
}

impl ErcSeverity {
    /// Short stable name.
    pub fn as_str(self) -> &'static str {
        match self {
            ErcSeverity::Warning => "warning",
            ErcSeverity::Error => "error",
        }
    }
}

impl std::fmt::Display for ErcSeverity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Rectangular marker in caller database units (for example layout
/// coordinates), attached to a violation when the input supplies one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Marker {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl Marker {
    /// A non-inverted rectangle.
    pub fn new(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Result<Self, String> {
        if max_x < min_x || max_y < min_y {
            return Err(format!(
                "marker is inverted: ({min_x}, {min_y})..({max_x}, {max_y})"
            ));
        }
        Ok(Marker {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    pub fn width(&self) -> i64 {
        self.max_x - self.min_x
    }

    pub fn height(&self) -> i64 {
        self.max_y - self.min_y
    }
}

/// A schematic port: a named external connection bound to one net.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Port {
    pub name: String,
    pub net: String,
    pub direction: PinDirection,
}

impl Port {
    /// A port with a non-empty name and net.
    pub fn new(
        name: impl Into<String>,
        net: impl Into<String>,
        direction: PinDirection,
    ) -> Result<Self, String> {
        let port = Port {
            name: name.into(),
            net: net.into(),
            direction,
        };
        if port.name.is_empty() || port.net.is_empty() {
            return Err("port name and net must not be empty".to_string());
        }
        Ok(port)
    }
}

/// Metal and gate areas of one net for the antenna-ratio rule, in any
/// consistent square unit.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AntennaAreas {
    pub metal_area: f64,
    pub gate_area: f64,
}

impl AntennaAreas {
    pub fn new(metal_area: f64, gate_area: f64) -> Self {
        AntennaAreas {
            metal_area,
            gate_area,
        }
    }

    /// The metal/gate ratio, or `None` when the gate area is not positive
    /// (the ratio is then undefined rather than infinite).
    pub fn ratio(&self) -> Option<f64> {
        if self.gate_area > 0.0 {
            Some(self.metal_area / self.gate_area)
        } else {
            None
        }
    }
}

/// Which ERC rules run and how they are parameterized.
#[derive(Debug, Clone, PartialEq)]
pub struct ErcRules {
    pub floating_pin: bool,
    pub multiple_drivers: bool,
    pub port_mismatch: bool,
    pub undriven_input: bool,
    pub shorted_power_ground: bool,
    pub antenna_ratio: bool,
    /// Count bidirectional pins as output drivers.
    pub bidirectional_counts_as_driver: bool,
    /// Antenna ratio above which a net is flagged.
    pub antenna_ratio_threshold: f64,
}

impl ErcRules {
    /// Default antenna ratio threshold.
    pub const DEFAULT_ANTENNA_RATIO_THRESHOLD: f64 = 300.0;

    /// Rejects an antenna threshold that is not finite and non-negative.
    pub fn validate(&self) -> Result<(), String> {
        if !self.antenna_ratio_threshold.is_finite() || self.antenna_ratio_threshold < 0.0 {
            return Err(format!(
                "antenna ratio threshold must be finite and non-negative, got {}",
                self.antenna_ratio_threshold
            ));
        }
        Ok(())
    }

    /// Whether `rule` is enabled.
    pub fn enabled(&self, rule: ErcRule) -> bool {
        match rule {
            ErcRule::FloatingPin => self.floating_pin,
            ErcRule::MultipleDrivers => self.multiple_drivers,
            ErcRule::PortMismatch => self.port_mismatch,
            ErcRule::UndrivenInput => self.undriven_input,
            ErcRule::ShortedPowerGround => self.shorted_power_ground,
            ErcRule::AntennaRatio => self.antenna_ratio,
        }
    }
}

impl Default for ErcRules {
    fn default() -> Self {
        ErcRules {
            floating_pin: true,
            multiple_drivers: true,
            port_mismatch: true,
            undriven_input: true,
            shorted_power_ground: true,
            antenna_ratio: true,
            bidirectional_counts_as_driver: false,
            antenna_ratio_threshold: Self::DEFAULT_ANTENNA_RATIO_THRESHOLD,
        }
    }
}

/// Netlist-like ERC input: connectivity nets and the pin registry, plus
/// optional ports, per-net antenna areas, and pin markers.
///
/// Net names are expected to be unique, as produced by
/// `icstudio-schematic` connectivity. Antenna entries for nets that are not
/// in `nets` are ignored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ErcNetlist {
    pub nets: Vec<Net>,
    pub pins: PinMap,
    pub ports: Vec<Port>,
    pub antenna: BTreeMap<String, AntennaAreas>,
    pub markers: BTreeMap<Terminal, Marker>,
}

impl ErcNetlist {
    /// A netlist with no ports, antenna data, or markers.
    pub fn new(nets: Vec<Net>, pins: PinMap) -> Self {
        ErcNetlist {
            nets,
            pins,
            ..ErcNetlist::default()
        }
    }

    pub fn with_port(mut self, port: Port) -> Self {
        self.ports.push(port);
        self
    }

    pub fn with_antenna(mut self, net: impl Into<String>, areas: AntennaAreas) -> Self {
        self.antenna.insert(net.into(), areas);
        self
    }

    pub fn with_marker(mut self, terminal: Terminal, marker: Marker) -> Self {
        self.markers.insert(terminal, marker);
        self
    }

    /// Runs every enabled rule; see [`check`].
    pub fn check(&self, rules: &ErcRules) -> ErcReport {
        crate::erc::check(self, rules)
    }
}

/// One rule violation.
///
/// `instances` holds the involved instance or port names, sorted and
/// deduplicated. `marker` is the first available marker of the involved
/// terminals in terminal order, or `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErcViolation {
    pub rule: ErcRule,
    pub severity: ErcSeverity,
    pub instances: Vec<String>,
    pub net: String,
    pub message: String,
    pub marker: Option<Marker>,
}

/// Deterministic ERC result.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErcReport {
    /// Violations sorted by rule, net, instances, message, then marker.
    pub violations: Vec<ErcViolation>,
}

impl ErcReport {
    /// True when no violation was found.
    pub fn is_clean(&self) -> bool {
        self.violations.is_empty()
    }

    pub fn len(&self) -> usize {
        self.violations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.violations.is_empty()
    }

    /// Number of violations of one rule.
    pub fn count(&self, rule: ErcRule) -> usize {
        self.violations
            .iter()
            .filter(|violation| violation.rule == rule)
            .count()
    }
}

/// Runs every enabled rule over `netlist`.
///
/// The report order is independent of input order. `rules` is not validated;
/// call [`ErcRules::validate`] first when thresholds come from outside.
pub fn check(netlist: &ErcNetlist, rules: &ErcRules) -> ErcReport {
    let mut violations: Vec<ErcViolation> = Vec::new();

    let mut ports_by_net: BTreeMap<&str, Vec<&Port>> = BTreeMap::new();
    for port in &netlist.ports {
        ports_by_net
            .entry(port.net.as_str())
            .or_default()
            .push(port);
    }
    for ports in ports_by_net.values_mut() {
        ports.sort_by(|a, b| a.name.cmp(&b.name));
    }

    for net in &netlist.nets {
        let terminals: BTreeSet<&Terminal> = net.terminals.iter().collect();
        let ports = ports_by_net
            .get(net.name.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let pins: Vec<(&Terminal, PinDirection)> = terminals
            .iter()
            .filter_map(|terminal| {
                netlist
                    .pins
                    .direction(terminal)
                    .map(|direction| (*terminal, direction))
            })
            .collect();

        if rules.floating_pin && ports.is_empty() {
            let mut unique = terminals.iter().copied();
            if let (Some(terminal), None) = (unique.next(), unique.next()) {
                push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::FloatingPin,
                        ErcSeverity::Warning,
                        &net.name,
                        vec![terminal.instance.clone()],
                        format!(
                            "pin '{}/{}' is the only terminal on net '{}' with no port",
                            terminal.instance, terminal.pin, net.name
                        ),
                    ),
                    &[terminal],
                );
            }
        }

        if rules.multiple_drivers {
            let drivers: Vec<&Terminal> = pins
                .iter()
                .filter(|(_, direction)| {
                    direction.is_output_driver(rules.bidirectional_counts_as_driver)
                })
                .map(|(terminal, _)| *terminal)
                .collect();
            if drivers.len() > 1 {
                push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::MultipleDrivers,
                        ErcSeverity::Error,
                        &net.name,
                        instance_names(&drivers),
                        format!("{} output drivers share net '{}'", drivers.len(), net.name),
                    ),
                    &drivers,
                );
            }
        }

        if rules.port_mismatch {
            for (index, first) in ports.iter().enumerate() {
                for second in ports.iter().skip(index + 1) {
                    if port_pair_conflicts(first.direction, second.direction) {
                        push(
                            &mut violations,
                            netlist,
                            violation(
                                ErcRule::PortMismatch,
                                ErcSeverity::Error,
                                &net.name,
                                vec![first.name.clone(), second.name.clone()],
                                format!(
                                    "ports '{}' ({}) and '{}' ({}) conflict on net '{}'",
                                    first.name,
                                    first.direction,
                                    second.name,
                                    second.direction,
                                    net.name
                                ),
                            ),
                            &[],
                        );
                    }
                }
            }

            let internal_drivers: Vec<&Terminal> = pins
                .iter()
                .filter(|(_, direction)| direction.is_source(rules.bidirectional_counts_as_driver))
                .map(|(terminal, _)| *terminal)
                .collect();

            for port in ports {
                match port.direction {
                    PinDirection::Output if internal_drivers.is_empty() => {
                        push(
                            &mut violations,
                            netlist,
                            violation(
                                ErcRule::PortMismatch,
                                ErcSeverity::Error,
                                &net.name,
                                vec![port.name.clone()],
                                format!(
                                    "output port '{}' has no driver on net '{}'",
                                    port.name, net.name
                                ),
                            ),
                            &[],
                        );
                    }
                    PinDirection::Input | PinDirection::Bidirectional
                        if !internal_drivers.is_empty() =>
                    {
                        let mut instances = vec![port.name.clone()];
                        instances.extend(
                            internal_drivers
                                .iter()
                                .map(|terminal| terminal.instance.clone()),
                        );
                        push(
                            &mut violations,
                            netlist,
                            violation(
                                ErcRule::PortMismatch,
                                ErcSeverity::Error,
                                &net.name,
                                instances,
                                format!(
                                    "{} port '{}' contends with an internal driver on net '{}'",
                                    port.direction, port.name, net.name
                                ),
                            ),
                            &internal_drivers,
                        );
                    }
                    _ => {}
                }
            }
        }

        if rules.undriven_input {
            let inputs: Vec<&Terminal> = pins
                .iter()
                .filter(|(_, direction)| *direction == PinDirection::Input)
                .map(|(terminal, _)| *terminal)
                .collect();
            let has_internal_source = pins
                .iter()
                .any(|(_, direction)| direction.is_source(rules.bidirectional_counts_as_driver));
            let has_port_source = ports.iter().any(|port| {
                matches!(
                    port.direction,
                    PinDirection::Input
                        | PinDirection::Bidirectional
                        | PinDirection::Power
                        | PinDirection::Ground
                )
            });
            if !inputs.is_empty() && !has_internal_source && !has_port_source {
                push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::UndrivenInput,
                        ErcSeverity::Error,
                        &net.name,
                        instance_names(&inputs),
                        format!("input pin(s) on net '{}' have no driver", net.name),
                    ),
                    &inputs,
                );
            }
        }

        if rules.shorted_power_ground {
            let power: Vec<&Terminal> = pins
                .iter()
                .filter(|(_, direction)| *direction == PinDirection::Power)
                .map(|(terminal, _)| *terminal)
                .collect();
            let ground: Vec<&Terminal> = pins
                .iter()
                .filter(|(_, direction)| *direction == PinDirection::Ground)
                .map(|(terminal, _)| *terminal)
                .collect();
            if !power.is_empty() && !ground.is_empty() {
                let mut involved = power;
                involved.extend(ground.iter().copied());
                involved.sort();
                involved.dedup();
                push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::ShortedPowerGround,
                        ErcSeverity::Error,
                        &net.name,
                        instance_names(&involved),
                        format!("net '{}' shorts power and ground", net.name),
                    ),
                    &involved,
                );
            }
        }
    }

    if rules.antenna_ratio {
        for net in &netlist.nets {
            let Some(areas) = netlist.antenna.get(&net.name) else {
                continue;
            };
            match areas.ratio() {
                None => push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::AntennaRatio,
                        ErcSeverity::Warning,
                        &net.name,
                        Vec::new(),
                        format!(
                            "gate area {} is not positive; antenna ratio is undefined",
                            areas.gate_area
                        ),
                    ),
                    &[],
                ),
                Some(ratio) if ratio > rules.antenna_ratio_threshold => push(
                    &mut violations,
                    netlist,
                    violation(
                        ErcRule::AntennaRatio,
                        ErcSeverity::Warning,
                        &net.name,
                        Vec::new(),
                        format!(
                            "antenna ratio {ratio} exceeds threshold {} (metal area {}, gate area {})",
                            rules.antenna_ratio_threshold, areas.metal_area, areas.gate_area
                        ),
                    ),
                    &[],
                ),
                Some(_) => {}
            }
        }
    }

    violations.sort_by(|a, b| {
        a.rule
            .cmp(&b.rule)
            .then_with(|| a.net.cmp(&b.net))
            .then_with(|| a.instances.cmp(&b.instances))
            .then_with(|| a.message.cmp(&b.message))
            .then_with(|| a.marker.cmp(&b.marker))
    });
    ErcReport { violations }
}

/// Whether two ports on the same net have conflicting directions.
fn port_pair_conflicts(a: PinDirection, b: PinDirection) -> bool {
    let pair = |first, second| (a == first && b == second) || (a == second && b == first);
    pair(PinDirection::Input, PinDirection::Input)
        || pair(PinDirection::Input, PinDirection::Bidirectional)
        || pair(PinDirection::Bidirectional, PinDirection::Bidirectional)
        || pair(PinDirection::Power, PinDirection::Ground)
}

fn violation(
    rule: ErcRule,
    severity: ErcSeverity,
    net: &str,
    instances: Vec<String>,
    message: String,
) -> ErcViolation {
    let mut instances = instances;
    instances.sort();
    instances.dedup();
    ErcViolation {
        rule,
        severity,
        instances,
        net: net.to_string(),
        message,
        marker: None,
    }
}

fn push(
    violations: &mut Vec<ErcViolation>,
    netlist: &ErcNetlist,
    mut entry: ErcViolation,
    terminals: &[&Terminal],
) {
    entry.marker = terminals
        .iter()
        .find_map(|terminal| netlist.markers.get(*terminal).copied());
    violations.push(entry);
}

fn instance_names(terminals: &[&Terminal]) -> Vec<String> {
    let mut names: Vec<String> = terminals
        .iter()
        .map(|terminal| terminal.instance.clone())
        .collect();
    names.sort();
    names.dedup();
    names
}
