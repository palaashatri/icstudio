//! PEX parity checks: an analytic wire resistance and capacitance, a
//! coupling capacitor, and a back-annotated netlist net.

use crate::Check;
use crate::checks::guard;
use crate::fixtures::{rectangle, single_cell_layout};
use icstudio_netlist::SpiceParser;
use icstudio_pex::{NetParasitic, PexResult, PexRuleDeck, back_annotate, extract};

const METAL1: u16 = 1;
const METAL2: u16 = 2;
const VIA: u16 = 3;
const LABEL: u16 = 10;

const INVERTER: &str = "CMOS inverter\n.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=2u l=0.15u\nM2 out in vss vss nmos w=1u l=0.15u\n.ends inv\n";

fn deck(extra: &str) -> PexRuleDeck {
    PexRuleDeck::compile(&format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{METAL1}\t0\t0.1\t1.0\n\
conductor\tM2\t{METAL2}\t0\t0.1\t1.0\n\
contact\tVIA\t{VIA}\t0\n\
label\tA\t{LABEL}\t0\n{extra}"
    ))
    .unwrap()
}

/// A 10 x 1 micrometre wire: R = sheet * L / W = 1 ohm, C = 1 fF/um^2 * 10 um^2.
fn wire() -> Result<PexResult, String> {
    let layout = single_cell_layout(
        "WIRE",
        1e-6,
        vec![rectangle(METAL1, 0, 0, 10, 1), rectangle(LABEL, 0, 0, 1, 1)],
    );
    extract(&layout, &deck("")).map_err(|error| error.to_string())
}

pub fn wire_resistance() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "wire_resistance";
    guard(ENGINE, NAME, || {
        let result = wire()?;
        let net = result.nets.first().ok_or("extraction produced no nets")?;
        Ok(Check::relative(
            ENGINE,
            NAME,
            1.0,
            net.resistance,
            1e-12,
            "10 x 1 um wire at 0.1 ohm/square: R = sheet * L / W",
        ))
    })
}

pub fn wire_capacitance() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "wire_capacitance";
    guard(ENGINE, NAME, || {
        let result = wire()?;
        let net = result.nets.first().ok_or("extraction produced no nets")?;
        Ok(Check::relative(
            ENGINE,
            NAME,
            10.0,
            net.ground_capacitance,
            1e-12,
            "10 x 1 um wire at 1 fF/um^2: C = area_cap * area",
        ))
    })
}

/// A 2 x 3 um overlap at 0.5 fF/um^2 is 3 fF, listed symmetrically under both
/// nets.
pub fn coupling() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "coupling";
    guard(ENGINE, NAME, || {
        let layout = single_cell_layout(
            "COUPLED",
            1e-6,
            vec![
                rectangle(METAL1, 0, 0, 10, 10),
                rectangle(METAL2, 2, 3, 4, 6),
            ],
        );
        let result = extract(&layout, &deck("coupling\tM1\tM2\t0.5\n"))
            .map_err(|error| error.to_string())?;
        let first = result
            .nets
            .iter()
            .find(|net| net.net == "N$0")
            .ok_or("net N$0 is missing")?;
        let second = result
            .nets
            .iter()
            .find(|net| net.net == "N$1")
            .ok_or("net N$1 is missing")?;
        let forward = first.coupling.get("N$1").copied().unwrap_or(0.0);
        let reverse = second.coupling.get("N$0").copied().unwrap_or(0.0);
        Ok(Check::custom(
            ENGINE,
            NAME,
            3.0,
            forward,
            1e-12,
            (forward - 3.0).abs() < 1e-12 && reverse == forward,
            "2 x 3 um overlap at 0.5 fF/um^2: 3 fF listed under both nets",
        ))
    })
}

fn net(name: &str, resistance: f64, ground: f64, coupling: &[(&str, f64)]) -> NetParasitic {
    NetParasitic {
        net: name.to_string(),
        resistance,
        ground_capacitance: ground,
        coupling: coupling
            .iter()
            .map(|(other, value)| (other.to_string(), *value))
            .collect(),
        shapes: 1,
    }
}

/// Back-annotation inserts the series resistor, the ground capacitor, and the
/// mutual capacitor of a net into the parsed netlist.
pub fn back_annotated_net() -> Check {
    const ENGINE: &str = "pex";
    const NAME: &str = "back_annotated_net";
    guard(ENGINE, NAME, || {
        let netlist = SpiceParser::parse(INVERTER).map_err(|error| error.0)?;
        let parasitics = PexResult {
            layout: "inv_layout".to_string(),
            nets: vec![
                net("in", 1.0, 3.0, &[("out", 1.5)]),
                net("out", 2.0, 5.0, &[("in", 1.5)]),
            ],
            conflicts: Vec::new(),
        };
        let annotated = back_annotate(&netlist, &parasitics).map_err(|error| error.0)?;
        let circuit = annotated
            .circuits()
            .get(annotated.top())
            .ok_or("back-annotated top circuit is missing")?;
        let wanted = ["Rpar_in", "Cgnd_in", "Ccc_in_out"];
        let found = wanted
            .iter()
            .filter(|name| circuit.instances().contains_key(**name))
            .count();
        Ok(Check::custom(
            ENGINE,
            NAME,
            3.0,
            found as f64,
            0.0,
            found == wanted.len(),
            "parasitic devices Rpar_in, Cgnd_in and Ccc_in_out in the re-parsed inverter",
        ))
    })
}
