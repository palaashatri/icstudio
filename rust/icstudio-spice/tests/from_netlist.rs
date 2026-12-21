//! End-to-end M2 slice: structural SPICE netlist -> bound devices -> simulation.
//!
//! The inverter netlist is parsed by the structural parser (the same IR the
//! schematic netlister produces), bound to Level-1 MOSFET models, biased with
//! real sources, and swept. The output must follow the expected transfer curve.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{MosfetModel, from_netlist};

const INVERTER: &str = "CMOS inverter\n\
.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=4u l=0.15u\n\
M2 out in vss vss nmos w=2u l=0.15u\n\
.ends inv\n";

#[test]
fn inverter_netlist_simulates_and_switches() {
    let netlist = SpiceParser::parse(INVERTER).unwrap();
    let mut models = BTreeMap::new();
    let mut nmos = MosfetModel::nmos(0.4, 1e-3);
    nmos.lambda = 0.05;
    let mut pmos = MosfetModel::pmos(0.4, 2e-3);
    pmos.lambda = 0.05;
    models.insert("nmos".to_string(), nmos);
    models.insert("pmos".to_string(), pmos);
    let mut circuit = from_netlist(&netlist, &models, &BTreeMap::new()).unwrap();

    let vdd = circuit.node("vdd");
    let vss = circuit.node("vss");
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VSS", vss, ground, 0.0);
    circuit.voltage_source("VIN", input, ground, 0.0);

    let low = circuit.operating_point().unwrap();
    assert!(
        low.voltage("out").unwrap() > 1.7,
        "input low must pull the output high: {}",
        low.voltage("out").unwrap()
    );

    let sweep = circuit.dc_sweep("VIN", 0.0, 1.8, 0.1).unwrap();
    let output = |vin: f64| {
        sweep
            .iter()
            .find(|(value, _)| (*value - vin).abs() < 1e-9)
            .map(|(_, solution)| solution.voltage("out").unwrap())
            .unwrap()
    };
    let high = output(1.8);
    assert!(high < 0.2, "input high must pull the output low: {high}");
    let middle = output(1.0);
    assert!(
        middle > 0.1 && middle < 1.7,
        "the transfer curve must have a transition region: {middle}"
    );
    assert!(output(0.0) > middle && middle > high);
}
