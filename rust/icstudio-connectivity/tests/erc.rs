//! Electrical rule checks over netlist-like connectivity input.

use icstudio_connectivity::{
    AntennaAreas, DevicePin, ErcNetlist, ErcRule, ErcRules, Marker, Net, PinDirection, PinMap,
    Port, Terminal, check,
};

fn terminal(instance: &str, pin: &str) -> Terminal {
    Terminal::new(instance, pin).unwrap()
}

fn net(name: &str, terminals: &[(&str, &str)]) -> Net {
    Net::new(
        name,
        terminals
            .iter()
            .map(|(instance, pin)| terminal(instance, pin))
            .collect(),
    )
    .unwrap()
}

fn pin(instance: &str, pin: &str, direction: PinDirection) -> DevicePin {
    DevicePin::new(instance, pin, direction).unwrap()
}

fn pin_map(pins: Vec<DevicePin>) -> PinMap {
    PinMap::from_pins(pins)
}

fn port(name: &str, net: &str, direction: PinDirection) -> Port {
    Port::new(name, net, direction).unwrap()
}

#[test]
fn floating_pin_fires_on_a_lone_pin_without_a_port() {
    let netlist = ErcNetlist::new(
        vec![net("n1", &[("M1", "1")])],
        pin_map(vec![pin("M1", "1", PinDirection::Passive)]),
    )
    .with_marker(terminal("M1", "1"), Marker::new(0, 0, 10, 10).unwrap());
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    let violation = &report.violations[0];
    assert_eq!(ErcRule::FloatingPin, violation.rule);
    assert_eq!("n1", violation.net);
    assert_eq!(vec!["M1"], violation.instances);
    assert_eq!(Some(Marker::new(0, 0, 10, 10).unwrap()), violation.marker);
}

#[test]
fn a_pin_on_a_net_with_a_port_is_not_floating() {
    let netlist = ErcNetlist::new(
        vec![net("n1", &[("M1", "1")])],
        pin_map(vec![pin("M1", "1", PinDirection::Passive)]),
    )
    .with_port(port("n1", "n1", PinDirection::Input));
    let report = check(&netlist, &ErcRules::default());
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn multiple_drivers_fire_on_two_outputs() {
    let netlist = ErcNetlist::new(
        vec![net("out", &[("M1", "d"), ("M2", "d")])],
        pin_map(vec![
            pin("M1", "d", PinDirection::Output),
            pin("M2", "d", PinDirection::Output),
        ]),
    );
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::MultipleDrivers, report.violations[0].rule);
    assert_eq!(vec!["M1", "M2"], report.violations[0].instances);
}

#[test]
fn bidirectional_counts_as_a_driver_only_when_configured() {
    let netlist = ErcNetlist::new(
        vec![net("out", &[("M1", "d"), ("M2", "d")])],
        pin_map(vec![
            pin("M1", "d", PinDirection::Output),
            pin("M2", "d", PinDirection::Bidirectional),
        ]),
    );
    assert!(check(&netlist, &ErcRules::default()).is_clean());
    let rules = ErcRules {
        bidirectional_counts_as_driver: true,
        ..ErcRules::default()
    };
    let report = check(&netlist, &rules);
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::MultipleDrivers, report.violations[0].rule);
}

#[test]
fn port_mismatch_fires_between_conflicting_ports() {
    let netlist = ErcNetlist::new(vec![net("n1", &[])], PinMap::new())
        .with_port(port("p_bidir", "n1", PinDirection::Bidirectional))
        .with_port(port("p_in", "n1", PinDirection::Input));
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::PortMismatch, report.violations[0].rule);
    assert_eq!(vec!["p_bidir", "p_in"], report.violations[0].instances);
}

#[test]
fn output_port_without_a_driver_is_a_port_mismatch() {
    let netlist = ErcNetlist::new(vec![net("out", &[])], PinMap::new()).with_port(port(
        "out",
        "out",
        PinDirection::Output,
    ));
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::PortMismatch, report.violations[0].rule);
}

#[test]
fn input_port_contends_with_an_internal_driver() {
    let netlist = ErcNetlist::new(
        vec![net("in", &[("M1", "d")])],
        pin_map(vec![pin("M1", "d", PinDirection::Output)]),
    )
    .with_port(port("in", "in", PinDirection::Input));
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::PortMismatch, report.violations[0].rule);
    assert_eq!(vec!["M1", "in"], report.violations[0].instances);
}

#[test]
fn undriven_input_fires_without_a_source() {
    let netlist = ErcNetlist::new(
        vec![net("n1", &[("M1", "g"), ("R1", "1")])],
        pin_map(vec![
            pin("M1", "g", PinDirection::Input),
            pin("R1", "1", PinDirection::Passive),
        ]),
    );
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::UndrivenInput, report.violations[0].rule);
    assert_eq!(vec!["M1"], report.violations[0].instances);
}

#[test]
fn input_pin_with_a_driver_is_not_undriven() {
    let netlist = ErcNetlist::new(
        vec![net("n1", &[("M1", "g"), ("M2", "d")])],
        pin_map(vec![
            pin("M1", "g", PinDirection::Input),
            pin("M2", "d", PinDirection::Output),
        ]),
    );
    assert!(check(&netlist, &ErcRules::default()).is_clean());
}

#[test]
fn shorted_power_and_ground_fire() {
    let netlist = ErcNetlist::new(
        vec![net("vdd", &[("M1", "s"), ("M2", "b")])],
        pin_map(vec![
            pin("M1", "s", PinDirection::Power),
            pin("M2", "b", PinDirection::Ground),
        ]),
    );
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::ShortedPowerGround, report.violations[0].rule);
    assert_eq!(vec!["M1", "M2"], report.violations[0].instances);
}

#[test]
fn antenna_ratio_fires_above_the_default_threshold() {
    let netlist = ErcNetlist::new(vec![net("gate", &[])], PinMap::new())
        .with_antenna("gate", AntennaAreas::new(1000.0, 1.0));
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    assert_eq!(ErcRule::AntennaRatio, report.violations[0].rule);
    assert_eq!("gate", report.violations[0].net);
}

#[test]
fn antenna_threshold_is_configurable() {
    let netlist = ErcNetlist::new(vec![net("gate", &[])], PinMap::new())
        .with_antenna("gate", AntennaAreas::new(100.0, 1.0));
    assert!(check(&netlist, &ErcRules::default()).is_clean());
    let strict = ErcRules {
        antenna_ratio_threshold: 50.0,
        ..ErcRules::default()
    };
    assert_eq!(1, check(&netlist, &strict).len());
    let disabled = ErcRules {
        antenna_ratio: false,
        ..ErcRules::default()
    };
    assert!(check(&netlist, &disabled).is_clean());
}

#[test]
fn zero_gate_area_is_reported_not_divided_by_zero() {
    let areas = AntennaAreas::new(1.0e9, 0.0);
    assert_eq!(None, areas.ratio());
    let netlist =
        ErcNetlist::new(vec![net("gate", &[])], PinMap::new()).with_antenna("gate", areas);
    let report = check(&netlist, &ErcRules::default());
    assert_eq!(1, report.len());
    let violation = &report.violations[0];
    assert_eq!(ErcRule::AntennaRatio, violation.rule);
    assert!(
        violation.message.contains("undefined"),
        "{}",
        violation.message
    );
    assert!(!violation.message.contains("inf"), "{}", violation.message);
    assert!(!violation.message.contains("NaN"), "{}", violation.message);
}

#[test]
fn rules_validate_the_antenna_threshold() {
    assert!(ErcRules::default().validate().is_ok());
    let not_a_number = ErcRules {
        antenna_ratio_threshold: f64::NAN,
        ..ErcRules::default()
    };
    assert!(not_a_number.validate().is_err());
    let negative = ErcRules {
        antenna_ratio_threshold: -1.0,
        ..ErcRules::default()
    };
    assert!(negative.validate().is_err());
}

#[test]
fn a_clean_inverter_netlist_reports_nothing() {
    let netlist = ErcNetlist::new(
        vec![
            net("in", &[("M1", "g")]),
            net("out", &[("M1", "d")]),
            net("vdd", &[("M1", "s")]),
            net("vss", &[("M1", "b")]),
        ],
        pin_map(vec![
            pin("M1", "d", PinDirection::Output),
            pin("M1", "g", PinDirection::Input),
            pin("M1", "s", PinDirection::Power),
            pin("M1", "b", PinDirection::Ground),
        ]),
    )
    .with_port(port("in", "in", PinDirection::Input))
    .with_port(port("out", "out", PinDirection::Output))
    .with_port(port("vdd", "vdd", PinDirection::Power))
    .with_port(port("vss", "vss", PinDirection::Ground));
    let report = check(&netlist, &ErcRules::default());
    assert!(report.is_clean(), "{report:?}");
}

#[test]
fn violations_are_ordered_deterministically() {
    let build = |nets: Vec<Net>, pins: Vec<DevicePin>| {
        ErcNetlist::new(nets, pin_map(pins)).with_antenna("b_ant", AntennaAreas::new(1000.0, 1.0))
    };
    let forward = build(
        vec![
            net("z_float", &[("M9", "1")]),
            net("a_drivers", &[("M1", "d"), ("M2", "d")]),
            net("m_short", &[("M3", "s"), ("M4", "b")]),
            net("b_ant", &[]),
        ],
        vec![
            pin("M9", "1", PinDirection::Passive),
            pin("M1", "d", PinDirection::Output),
            pin("M2", "d", PinDirection::Output),
            pin("M3", "s", PinDirection::Power),
            pin("M4", "b", PinDirection::Ground),
        ],
    );
    let reversed = build(
        vec![
            net("b_ant", &[]),
            net("m_short", &[("M4", "b"), ("M3", "s")]),
            net("a_drivers", &[("M2", "d"), ("M1", "d")]),
            net("z_float", &[("M9", "1")]),
        ],
        vec![
            pin("M4", "b", PinDirection::Ground),
            pin("M3", "s", PinDirection::Power),
            pin("M2", "d", PinDirection::Output),
            pin("M1", "d", PinDirection::Output),
            pin("M9", "1", PinDirection::Passive),
        ],
    );

    let first = check(&forward, &ErcRules::default());
    let second = check(&forward, &ErcRules::default());
    let reversed_report = check(&reversed, &ErcRules::default());
    assert_eq!(first, second);
    assert_eq!(first, reversed_report);
    assert_eq!(
        vec![
            ErcRule::FloatingPin,
            ErcRule::MultipleDrivers,
            ErcRule::ShortedPowerGround,
            ErcRule::AntennaRatio,
        ],
        first
            .violations
            .iter()
            .map(|violation| violation.rule)
            .collect::<Vec<_>>()
    );
    assert_eq!(1, first.count(ErcRule::FloatingPin));
}
