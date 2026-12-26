//! LVS parity checks: a hand-built inverter layout matching its inverter
//! netlist, and one seeded mutation (a removed contact) that must be
//! diagnosed as a net mismatch.

use std::collections::BTreeMap;

use crate::Check;
use crate::checks::guard;
use icstudio_lvs::{MismatchKind, RuleDeck, run};
use icstudio_netlist::{Netlist, SpiceParser};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;

const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;

const INVERTER_SPICE: &str = "ICStudio inverter\n.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=100n l=10n\nM2 out in vss vss nmos w=100n l=10n\n.ends inv\n";

fn inverter_deck() -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_LVS\t1\n\
conductor\tMETAL\t{METAL}\t0\n\
contact\tVIA\t{VIA}\t0\n\
gate\tPOLY\t{POLY}\t0\n\
diff\tDIFF\t{DIFF}\t0\n\
label\tin\t{LABEL_IN}\t0\n\
label\tout\t{LABEL_OUT}\t0\n\
label\tvdd\t{LABEL_VDD}\t0\n\
label\tvss\t{LABEL_VSS}\t0\n"
    ))
    .unwrap()
}

fn inverter_netlist() -> Netlist {
    SpiceParser::parse(INVERTER_SPICE).unwrap()
}

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

/// Shared poly gate crossing an NMOS and a PMOS diffusion, contacted to metal
/// `in`, `out`, `vdd`, and `vss`, with a label on every metal net.
fn inverter_shapes() -> Vec<LayoutShape> {
    vec![
        shape(POLY, 50, -20, 60, 330),
        shape(DIFF, 0, 0, 120, 100),
        shape(DIFF, 0, 200, 120, 300),
        shape(VIA, 10, 10, 20, 20),
        shape(VIA, 100, 10, 110, 20),
        shape(VIA, 10, 210, 20, 220),
        shape(VIA, 100, 210, 110, 220),
        shape(VIA, 50, 310, 60, 320),
        shape(METAL, 0, 0, 20, 220),
        shape(METAL, 95, 0, 115, 30),
        shape(METAL, 95, 200, 115, 230),
        shape(METAL, 45, 305, 65, 330),
        shape(LABEL_OUT, 5, 150, 15, 160),
        shape(LABEL_VSS, 100, 5, 110, 15),
        shape(LABEL_VDD, 100, 205, 110, 215),
        shape(LABEL_IN, 50, 310, 60, 320),
    ]
}

fn inverter_layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    }
}

/// The inverter layout matches the inverter netlist: two devices, four nets.
pub fn inverter_matched() -> Check {
    const ENGINE: &str = "lvs";
    const NAME: &str = "inverter_matched";
    guard(ENGINE, NAME, || {
        let layout = inverter_layout("inv_layout", inverter_shapes());
        let report = run(&layout, &inverter_netlist(), &inverter_deck())
            .map_err(|error| error.to_string())?;
        Ok(Check::custom(
            ENGINE,
            NAME,
            1.0,
            f64::from(report.matched),
            0.0,
            report.matched && report.mismatches.is_empty(),
            &format!(
                "matched={} extracted={} expected={} mismatches={:?}",
                report.matched,
                report.extracted_devices,
                report.expected_devices,
                report.mismatches
            ),
        ))
    })
}

/// Removing one contact splits a net: the report must not match and must
/// carry at least one net mismatch.
pub fn seeded_mutation_detected() -> Check {
    const ENGINE: &str = "lvs";
    const NAME: &str = "seeded_mutation_detected";
    guard(ENGINE, NAME, || {
        let mut shapes = inverter_shapes();
        let index = shapes
            .iter()
            .position(|shape| {
                shape.layer == VIA
                    && shape.geometry == Geometry::Rectangle(Rect::new(10, 10, 20, 20).unwrap())
            })
            .expect("seeded contact is present");
        shapes.remove(index);
        let layout = inverter_layout("split", shapes);
        let report = run(&layout, &inverter_netlist(), &inverter_deck())
            .map_err(|error| error.to_string())?;
        let net_mismatches = report
            .mismatches
            .iter()
            .filter(|mismatch| mismatch.kind == MismatchKind::NetMismatch)
            .count();
        Ok(Check::custom(
            ENGINE,
            NAME,
            1.0,
            net_mismatches as f64,
            0.0,
            !report.matched && net_mismatches >= 1,
            &format!(
                "removed the NMOS drain contact: matched={} net mismatches={}",
                report.matched, net_mismatches
            ),
        ))
    })
}
