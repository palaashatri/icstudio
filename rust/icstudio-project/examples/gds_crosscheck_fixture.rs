//! Deterministic GDSII/OASIS fixture for the external KLayout cross-check.
//!
//! Builds one fixed layout through the public `icstudio-project` layout API
//! and writes it with `write_gds` and `write_oasis`. The expected values are
//! hardcoded in `.project/validation/klayout-crosscheck/crosscheck.py` and
//! quoted in the harness README; change both together.
//!
//! Usage: `gds_crosscheck_fixture <out.gds> <out.oasis>`
//! (or `GDS_CROSSCHECK_GDS` / `GDS_CROSSCHECK_OASIS` environment variables).

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use icstudio_project::layout::{
    Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform,
};
use icstudio_project::{write_gds, write_oasis};

fn fixture_layout() -> Result<Layout, Box<dyn Error>> {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![
            LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Rectangle(Rect::new(0, 0, 100, 50)?),
            },
            LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Rectangle(Rect::new(200, 0, 300, 50)?),
            },
            LayoutShape {
                layer: 2,
                datatype: 7,
                geometry: Geometry::Path {
                    points: vec![(0, 0), (100, 50), (200, 0)],
                    width: 20,
                },
            },
            LayoutShape {
                layer: 3,
                datatype: 1,
                geometry: Geometry::Polygon(vec![(0, 0), (30, 0), (15, 40)]),
            },
        ],
        instances: Vec::new(),
    };

    let mid = LayoutCell {
        labels: Vec::new(),
        name: "MID".to_string(),
        shapes: vec![LayoutShape {
            layer: 10,
            datatype: 2,
            geometry: Geometry::Rectangle(Rect::new(-10, -10, 10, 10)?),
        }],
        instances: vec![Instance {
            name: "leaf_mid".to_string(),
            cell: "LEAF".to_string(),
            origin: (500, -250),
            transform: Transform::R90,
        }],
    };

    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![LayoutShape {
            layer: 20,
            datatype: 3,
            geometry: Geometry::Polygon(vec![(0, 0), (100, 0), (100, 100), (0, 100), (50, 50)]),
        }],
        instances: vec![
            Instance {
                name: "mid_inst".to_string(),
                cell: "MID".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
            Instance {
                name: "leaf_inst".to_string(),
                cell: "LEAF".to_string(),
                origin: (-500, 250),
                transform: Transform::MX,
            },
        ],
    };

    let mut cells = BTreeMap::new();
    cells.insert("LEAF".to_string(), leaf);
    cells.insert("MID".to_string(), mid);
    cells.insert("TOP".to_string(), top);

    Ok(Layout {
        name: "XCHECK".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    })
}

fn output_path(args: &[String], index: usize, env_name: &str) -> Result<PathBuf, Box<dyn Error>> {
    if let Some(value) = args.get(index) {
        return Ok(PathBuf::from(value));
    }
    if let Ok(value) = env::var(env_name)
        && !value.is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    Err(format!("missing output path argument {index} (or env var {env_name})").into())
}

fn ensure_parent(path: &Path) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let gds_path = output_path(&args, 0, "GDS_CROSSCHECK_GDS")?;
    let oasis_path = output_path(&args, 1, "GDS_CROSSCHECK_OASIS")?;

    let layout = fixture_layout()?;
    layout.validate()?;

    let gds = write_gds(&layout)?;
    let oasis = write_oasis(&layout)?;

    ensure_parent(&gds_path)?;
    ensure_parent(&oasis_path)?;
    fs::write(&gds_path, &gds)?;
    fs::write(&oasis_path, &oasis)?;

    println!(
        "library={} dbu_in_meters={}",
        layout.name, layout.dbu_in_meters
    );
    println!("top={} cells={}", layout.top, layout.cells.len());
    for (name, cell) in &layout.cells {
        println!(
            "cell {} shapes={} instances={}",
            name,
            cell.shapes.len(),
            cell.instances.len()
        );
        for shape in &cell.shapes {
            let kind = match &shape.geometry {
                Geometry::Rectangle(_) => "rectangle",
                Geometry::Path { .. } => "path",
                Geometry::Polygon(_) => "polygon",
            };
            println!(
                "  shape layer={} datatype={} kind={}",
                shape.layer, shape.datatype, kind
            );
        }
        for instance in &cell.instances {
            println!(
                "  instance {} cell={} origin=({},{}) transform={:?}",
                instance.name,
                instance.cell,
                instance.origin.0,
                instance.origin.1,
                instance.transform
            );
        }
    }
    println!("gds {} bytes={}", gds_path.display(), gds.len());
    println!("oasis {} bytes={}", oasis_path.display(), oasis.len());
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gds_crosscheck_fixture: {error}");
            ExitCode::FAILURE
        }
    }
}
