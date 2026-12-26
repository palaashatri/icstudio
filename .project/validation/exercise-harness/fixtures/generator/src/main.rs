//! Provenance generator for the committed inverter layout fixtures.
//!
//! This standalone crate is NOT part of the ICStudio workspace and is NOT
//! used by `run.sh`. `run.sh` uses the committed GDSII files in
//! `fixtures/layouts/`. This generator exists only so those binary fixtures
//! can be reproduced and audited: it builds the same hand-drawn inverter
//! geometry that the workspace tests use (`inverter_shapes` in
//! `rust/icstudio-lvs/tests/engine.rs` and `rust/icstudio-cli/tests/tapeout.rs`)
//! through the shipped `icstudio_project::write_gds` writer, which is
//! deterministic (zeroed timestamps).
//!
//! Layers (database units, 1 dbu = 1 nm):
//!   10 metal, 11 contact/via, 12 poly/gate, 13 diffusion,
//!   14 label `in`, 15 label `out`, 16 label `vdd`, 17 label `vss`.
//! The shared poly stripe is 10 dbu wide (L = 10 nm) crossing diffusion
//! rectangles 100 dbu tall (W = 100 nm), matching the
//! `fixtures/inverter_layout.icsch` cell (w=100n, l=10n).
//! `inv_bad` adds one 5-dbu-wide metal rectangle at (5000,5000), which must
//! trip the `W1 min_width M1 10` rule in `fixtures/decks/inverter.drc`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect, write_gds};

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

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

fn layout(name: &str, bad: bool) -> Layout {
    let mut shapes = inverter_shapes();
    if bad {
        // 5 dbu wide, far from every other shape: exactly one W1 violation.
        shapes.push(shape(METAL, 5000, 5000, 5005, 6000));
    }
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("layouts"));
    std::fs::create_dir_all(&out_dir)?;
    for (name, bad) in [("inv", false), ("inv_bad", true)] {
        let bytes = write_gds(&layout(name, bad))?;
        let path = out_dir.join(format!("{name}.gds"));
        std::fs::write(&path, &bytes)?;
        println!("wrote {} ({} bytes)", path.display(), bytes.len());
    }
    Ok(())
}
