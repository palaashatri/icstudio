//! Open-PDK qualification corpus.
//!
//! The corpus is a small, deterministic set of structural inverter layouts that
//! exercises the three native verification engines (DRC, LVS, and PEX) against
//! one shared expectation record per case:
//!
//! - [`CorpusCase::expected_drc_violations`] has one entry per rule declared by
//!   `drc_deck` (zero counts included);
//! - [`CorpusCase::expected_lvs_matched`] is the match flag for an inverter
//!   netlist (`in`, `out`, `vdd`, `vss`; one NMOS and one PMOS with
//!   `w=100n l=10n`);
//! - [`CorpusCase::expected_pex_nets`] is the number of extracted PEX nets.
//!
//! # Clean-room layers
//!
//! Every layer in the corpus comes from the built-in structural
//! [`DevicePackage::sky130_style`] scaffold: `metal1` drawing and pin, `diff`
//! drawing, and `poly` drawing. Those are placeholder mappings, not the real
//! Sky130 PDK, and no foundry data or proprietary rule deck is used. The decks
//! are generic ICStudio tab-separated decks: minimum width/spacing/enclosure
//! style geometric checks and simple conductor/gate/diff/label extraction.
//!
//! # Cases
//!
//! - `inverter_clean`: DRC clean, LVS matched;
//! - `inverter_drc_seeded`: one seeded minimum-width and one seeded
//!   minimum-spacing violation, LVS still matched (the seeded shapes are on a
//!   layer the LVS deck does not bind);
//! - `inverter_lvs_mismatch`: the PMOS diffusion is shortened, so the extracted
//!   channel width is 90 DBU instead of the 100 DBU the netlist declares.

use std::collections::BTreeMap;

use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

use crate::DevicePackage;

/// Name of the single top cell in every corpus layout.
pub const TOP_CELL: &str = "INV";

/// One qualification case: a layout, the three deck texts, and the expected
/// outcome of each engine.
#[derive(Debug, Clone, PartialEq)]
pub struct CorpusCase {
    /// Unique case name.
    pub name: String,
    pub layout: Layout,
    /// `ICSTUDIO_DRC` deck text.
    pub drc_deck: String,
    /// `ICSTUDIO_LVS` deck text.
    pub lvs_deck: String,
    /// `ICSTUDIO_PEX` deck text.
    pub pex_deck: String,
    /// Expected violations per rule; one entry per rule in `drc_deck`.
    pub expected_drc_violations: BTreeMap<String, usize>,
    /// Expected LVS match flag for the corpus inverter netlist.
    pub expected_lvs_matched: bool,
    /// Expected number of extracted PEX nets.
    pub expected_pex_nets: usize,
}

/// The deterministic qualification corpus, rebuilt from the built-in
/// structural package on every call.
pub fn qualification_corpus() -> Vec<CorpusCase> {
    let layers = Layers::builtin();
    let drc_deck = drc_deck(&layers);
    let lvs_deck = lvs_deck(&layers);
    let pex_deck = pex_deck(&layers);

    let clean = inverter_layout("inverter_clean", &layers);

    let mut seeded = clean.clone();
    seeded.name = "inverter_drc_seeded".to_string();
    seeded
        .cells
        .get_mut(TOP_CELL)
        .expect("corpus layout has its top cell")
        .shapes
        .extend([
            // Minimum-width seed: 5 DBU wide.
            rectangle(&layers.metal1, (500, 0, 505, 100)),
            // Minimum-spacing seed: a 5 DBU gap between two shapes.
            rectangle(&layers.metal1, (600, 0, 650, 50)),
            rectangle(&layers.metal1, (655, 0, 705, 50)),
        ]);

    let mut mismatch = clean.clone();
    mismatch.name = "inverter_lvs_mismatch".to_string();
    let pmos = mismatch
        .cells
        .get_mut(TOP_CELL)
        .expect("corpus layout has its top cell")
        .shapes
        .iter_mut()
        .find(|shape| {
            shape.layer == layers.diff.0
                && shape.datatype == layers.diff.1
                && shape.geometry == rectangle_geometry((0, 200, 120, 300))
        })
        .expect("the PMOS diffusion is part of the base inverter");
    // Channel width 90 DBU instead of the declared 100 DBU (10% off, well
    // outside the 5% LVS tolerance).
    pmos.geometry = rectangle_geometry((0, 200, 120, 290));

    vec![
        CorpusCase {
            name: "inverter_clean".to_string(),
            layout: clean,
            drc_deck: drc_deck.clone(),
            lvs_deck: lvs_deck.clone(),
            pex_deck: pex_deck.clone(),
            expected_drc_violations: expected_drc(&[]),
            expected_lvs_matched: true,
            expected_pex_nets: 3,
        },
        CorpusCase {
            name: "inverter_drc_seeded".to_string(),
            layout: seeded,
            drc_deck: drc_deck.clone(),
            lvs_deck: lvs_deck.clone(),
            pex_deck: pex_deck.clone(),
            expected_drc_violations: expected_drc(&[("M1.WIDTH", 1), ("M1.SPACE", 1)]),
            expected_lvs_matched: true,
            // Three base metal nets plus the thin shape and the two shapes of
            // the spacing pair.
            expected_pex_nets: 6,
        },
        CorpusCase {
            name: "inverter_lvs_mismatch".to_string(),
            layout: mismatch,
            drc_deck,
            lvs_deck,
            pex_deck,
            expected_drc_violations: expected_drc(&[]),
            expected_lvs_matched: false,
            expected_pex_nets: 3,
        },
    ]
}

/// Names of every DRC rule declared by the corpus deck.
const DRC_RULE_NAMES: [&str; 5] = [
    "M1.WIDTH",
    "M1.SPACE",
    "PIN.WIDTH",
    "DIFF.WIDTH",
    "POLY.WIDTH",
];

/// One expected record per rule, zero by default.
fn expected_drc(overrides: &[(&str, usize)]) -> BTreeMap<String, usize> {
    let mut counts: BTreeMap<String, usize> = DRC_RULE_NAMES
        .iter()
        .map(|name| (name.to_string(), 0))
        .collect();
    for (name, count) in overrides {
        *counts
            .get_mut(*name)
            .unwrap_or_else(|| panic!("override names an undeclared rule '{name}'")) = *count;
    }
    counts
}

/// Layer/datatype pairs of the built-in structural package.
struct Layers {
    metal1: (u16, u16),
    pin: (u16, u16),
    diff: (u16, u16),
    poly: (u16, u16),
}

impl Layers {
    fn builtin() -> Self {
        let package = DevicePackage::sky130_style();
        let technology = package.technology();
        let lookup = |name: &str, purpose: &str| {
            let layer = technology
                .layer(name, purpose)
                .unwrap_or_else(|| panic!("built-in package is missing layer {name}/{purpose}"));
            (layer.gds_layer, layer.gds_datatype)
        };
        Layers {
            metal1: lookup("metal1", "drawing"),
            pin: lookup("metal1", "pin"),
            diff: lookup("diff", "drawing"),
            poly: lookup("poly", "drawing"),
        }
    }
}

fn rectangle_geometry(rect: (i64, i64, i64, i64)) -> Geometry {
    Geometry::Rectangle(
        Rect::new(rect.0, rect.1, rect.2, rect.3).expect("corpus rectangles are valid"),
    )
}

fn rectangle(layer: &(u16, u16), rect: (i64, i64, i64, i64)) -> LayoutShape {
    LayoutShape {
        layer: layer.0,
        datatype: layer.1,
        geometry: rectangle_geometry(rect),
    }
}

fn layout_with(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: TOP_CELL.to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert(TOP_CELL.to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: TOP_CELL.to_string(),
        cells,
    }
}

/// A two-device inverter: one shared poly gate crossing an NMOS and a PMOS
/// diffusion, a diffusion bridge joining the two drains, and metal shapes on
/// the drain net carrying the single `out` label.
fn inverter_layout(name: &str, layers: &Layers) -> Layout {
    layout_with(
        name,
        vec![
            // Shared gate stripe.
            rectangle(&layers.poly, (50, -20, 60, 330)),
            // NMOS and PMOS diffusion.
            rectangle(&layers.diff, (0, 0, 120, 100)),
            rectangle(&layers.diff, (0, 200, 120, 300)),
            // Bridge that merges the two drain sides into one net.
            rectangle(&layers.diff, (0, 0, 20, 300)),
            // Metal on the drain net (also the PEX conductor set).
            rectangle(&layers.metal1, (0, 140, 30, 170)),
            rectangle(&layers.metal1, (200, 0, 260, 50)),
            rectangle(&layers.metal1, (300, 0, 360, 50)),
            // The `out` label touches only the drain metal.
            rectangle(&layers.pin, (5, 150, 15, 160)),
        ],
    )
}

fn drc_deck(layers: &Layers) -> String {
    format!(
        "ICSTUDIO_DRC\t1\n\
layer\tM1\t{}\t{}\n\
layer\tPIN\t{}\t{}\n\
layer\tDIFF\t{}\t{}\n\
layer\tPOLY\t{}\t{}\n\
rule\tM1.WIDTH\tmin_width\tM1\t10\n\
rule\tM1.SPACE\tmin_spacing\tM1\tM1\t10\n\
rule\tPIN.WIDTH\tmin_width\tPIN\t5\n\
rule\tDIFF.WIDTH\tmin_width\tDIFF\t10\n\
rule\tPOLY.WIDTH\tmin_width\tPOLY\t10\n",
        layers.metal1.0,
        layers.metal1.1,
        layers.pin.0,
        layers.pin.1,
        layers.diff.0,
        layers.diff.1,
        layers.poly.0,
        layers.poly.1
    )
}

fn lvs_deck(layers: &Layers) -> String {
    format!(
        "ICSTUDIO_LVS\t1\n\
gate\tPOLY\t{}\t{}\n\
diff\tDIFF\t{}\t{}\n\
label\tout\t{}\t{}\n",
        layers.poly.0, layers.poly.1, layers.diff.0, layers.diff.1, layers.pin.0, layers.pin.1
    )
}

fn pex_deck(layers: &Layers) -> String {
    format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{}\t{}\t0.1\t1.0\n\
label\tout\t{}\t{}\n",
        layers.metal1.0, layers.metal1.1, layers.pin.0, layers.pin.1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corpus_names_are_unique_and_expectations_complete() {
        let corpus = qualification_corpus();
        assert!(corpus.len() >= 3);
        let mut names = std::collections::BTreeSet::new();
        for case in &corpus {
            assert!(names.insert(case.name.clone()), "duplicate {}", case.name);
            case.layout.validate().unwrap();
            assert_eq!(case.expected_drc_violations.len(), DRC_RULE_NAMES.len());
        }
    }

    #[test]
    fn corpus_is_deterministic() {
        assert_eq!(qualification_corpus(), qualification_corpus());
    }

    #[test]
    fn corpus_covers_clean_and_dirty_outcomes() {
        let corpus = qualification_corpus();
        assert!(corpus.iter().any(|case| {
            case.expected_drc_violations
                .values()
                .any(|count| *count > 0)
        }));
        assert!(corpus.iter().any(|case| case.expected_lvs_matched));
        assert!(corpus.iter().any(|case| !case.expected_lvs_matched));
        assert!(corpus.iter().all(|case| case.expected_pex_nets > 0));
    }
}
