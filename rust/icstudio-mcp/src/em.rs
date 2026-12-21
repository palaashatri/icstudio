//! `em.extract`: bounded capacitance extraction over a stored layout.
//!
//! The stored layout is flattened to its bounding rectangles; each rectangle
//! becomes one conductor named `L<layer>D<datatype>#<index>` at a height
//! derived from its layer number (layer `l` sits at `(l + 1) * LAYER_PITCH`
//! mesh units above the grounded substrate). At most [`MAX_EM_CONDUCTORS`]
//! rectangles are used; the rest are reported as truncated.
//!
//! - `electrostatic` runs the 2.5D finite-difference solver in a grounded box
//!   with a uniform vacuum dielectric. `refinement` (1 to 8) sets the mesh
//!   density: spacing is `max(1, 8 / refinement)` database units.
//! - `mom` runs the planar method of moments. `refinement` (1 to 4) tiles each
//!   rectangle into `refinement x refinement` panels.
//!
//! The summary is bounded like every other MCP response: at most 16
//! conductors, a 16x16 matrix with six significant digits, and the smallest
//! eigenvalue and passivity flag from the modal reduction.

use icstudio_pex::{
    CapacitanceMatrix, Conductor, DielectricLayer, ElectrostaticOptions, MomProblem, Panel,
    extract_electrostatic, flatten_rectangles, reduce, solve_mom,
};
use icstudio_platform::json::JsonValue;
use icstudio_project::{LayoutStore, Rect};
use icstudio_spice::significant;

use crate::tools::{json_string, optional_usize, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum conductors (and matrix rows) in one EM summary.
pub(crate) const MAX_EM_CONDUCTORS: usize = 16;
/// Vertical pitch between GDSII layers, in mesh units.
const LAYER_PITCH: i64 = 10;
/// Maximum `refinement` of the electrostatic mode.
const MAX_ELECTROSTATIC_REFINEMENT: usize = 8;
/// Maximum `refinement` of the method-of-moments mode.
const MAX_MOM_REFINEMENT: usize = 4;
/// Base mesh spacing (database units) before refinement divides it.
const BASE_SPACING: i64 = 8;

impl McpServer {
    /// `em.extract`: bounded capacitance matrix of a stored layout.
    pub(crate) fn em_extract_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let mode = match required_string(arguments, "mode") {
            Ok(mode) => mode,
            Err(message) => return error_response(id, -32602, &message),
        };
        let electrostatic = match mode.as_str() {
            "electrostatic" => true,
            "mom" => false,
            other => {
                return error_response(
                    id,
                    -32602,
                    &format!("unsupported mode '{other}'; expected 'electrostatic' or 'mom'"),
                );
            }
        };
        let refinement = match optional_usize(arguments, "refinement", 1) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let limit = if electrostatic {
            MAX_ELECTROSTATIC_REFINEMENT
        } else {
            MAX_MOM_REFINEMENT
        };
        if refinement == 0 || refinement > limit {
            return error_response(
                id,
                -32602,
                &format!("refinement must be between 1 and {limit} for mode '{mode}'"),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let layout = match LayoutStore::read(active, &layout_name) {
            Ok((layout, _)) => layout,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let flattened = match flatten_rectangles(&layout) {
            Ok(shapes) => shapes,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // Degenerate shapes carry no area and no capacitance; they are ignored
        // before the conductor cap so they cannot crowd out real conductors.
        let shapes: Vec<_> = flattened
            .into_iter()
            .filter(|shape| {
                shape.rect.min_x < shape.rect.max_x && shape.rect.min_y < shape.rect.max_y
            })
            .collect();
        if shapes.is_empty() {
            return error_response(id, -32001, &format!("layout '{layout_name}' has no area"));
        }
        let truncated = shapes.len() > MAX_EM_CONDUCTORS;
        let selected = &shapes[..shapes.len().min(MAX_EM_CONDUCTORS)];
        let names: Vec<String> = selected
            .iter()
            .enumerate()
            .map(|(index, shape)| format!("L{}D{}#{index}", shape.layer, shape.datatype))
            .collect();
        // One cross-section is one extrusion: every conductor uses the same
        // width into the page, the largest y extent of the selected shapes.
        let width = selected
            .iter()
            .map(|shape| shape.rect.max_y - shape.rect.min_y)
            .max()
            .unwrap_or(1);

        if electrostatic {
            match electrostatic_matrix(selected, &names, width, refinement, layout.dbu_in_meters) {
                Ok((matrix, iterations, residual)) => {
                    match summary_json(&mode, &matrix, truncated, Some(iterations), Some(residual))
                    {
                        Ok(body) => tool_result(id, &body),
                        Err(message) => error_response(id, -32001, &message),
                    }
                }
                Err(message) => error_response(id, -32001, &message),
            }
        } else {
            match mom_matrix(selected, &names, refinement, layout.dbu_in_meters) {
                Ok(matrix) => match summary_json(&mode, &matrix, truncated, None, None) {
                    Ok(body) => tool_result(id, &body),
                    Err(message) => error_response(id, -32001, &message),
                },
                Err(message) => error_response(id, -32001, &message),
            }
        }
    }
}

/// Builds and solves the 2.5D electrostatic problem for the selected shapes.
fn electrostatic_matrix(
    shapes: &[icstudio_pex::FlatRect],
    names: &[String],
    width: i64,
    refinement: usize,
    unit_in_meters: f64,
) -> Result<(CapacitanceMatrix, usize, f64), String> {
    let min_x = shapes
        .iter()
        .map(|shape| shape.rect.min_x)
        .min()
        .unwrap_or(0);
    let max_x = shapes
        .iter()
        .map(|shape| shape.rect.max_x)
        .max()
        .unwrap_or(0);
    let margin_x = ((max_x - min_x) / 2).max(4);
    let top = shapes
        .iter()
        .map(|shape| (i64::from(shape.layer) + 1) * LAYER_PITCH)
        .max()
        .unwrap_or(LAYER_PITCH);
    let top = top + (top / 2).max(4);
    let bounds = Rect::new(min_x - margin_x, 0, max_x + margin_x, top).map_err(|error| error.0)?;
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: top,
        relative_permittivity: 1.0,
    }];
    let mut conductors = Vec::with_capacity(shapes.len());
    for (index, shape) in shapes.iter().enumerate() {
        let rect =
            Rect::new(shape.rect.min_x, 0, shape.rect.max_x, width).map_err(|error| error.0)?;
        conductors.push(Conductor {
            name: names[index].clone(),
            rect,
            z: (i64::from(shape.layer) + 1) * LAYER_PITCH,
        });
    }
    let spacing = (BASE_SPACING / refinement as i64).max(1);
    let options = ElectrostaticOptions {
        spacing: (spacing, spacing),
        unit_in_meters,
        ..ElectrostaticOptions::default()
    };
    let extraction =
        extract_electrostatic(bounds, &layers, &conductors, &options).map_err(|error| error.0)?;
    Ok((
        extraction.capacitance,
        extraction.iterations,
        extraction.residual,
    ))
}

/// Builds and solves the planar method-of-moments problem.
fn mom_matrix(
    shapes: &[icstudio_pex::FlatRect],
    names: &[String],
    refinement: usize,
    unit_in_meters: f64,
) -> Result<CapacitanceMatrix, String> {
    let mut panels = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        let z = (i64::from(shape.layer) + 1) * LAYER_PITCH;
        let xs = split(shape.rect.min_x, shape.rect.max_x, refinement);
        let ys = split(shape.rect.min_y, shape.rect.max_y, refinement);
        for (x0, x1) in &xs {
            for (y0, y1) in &ys {
                panels.push(Panel {
                    conductor: index,
                    rect: Rect::new(*x0, *y0, *x1, *y1).map_err(|error| error.0)?,
                    z,
                });
            }
        }
    }
    let problem = MomProblem {
        conductors: names.to_vec(),
        panels,
        unit_in_meters,
    };
    Ok(solve_mom(&problem).map_err(|error| error.0)?.capacitance)
}

/// Splits `[min, max]` into at most `requested` non-empty intervals.
fn split(min: i64, max: i64, requested: usize) -> Vec<(i64, i64)> {
    let span = max - min;
    let parts = requested.min(span.max(1) as usize).max(1);
    (0..parts)
        .map(|part| {
            let low = min + span * part as i64 / parts as i64;
            let high = min + span * (part as i64 + 1) / parts as i64;
            (low, high)
        })
        .collect()
}

/// Bounded summary JSON with six significant digits.
fn summary_json(
    mode: &str,
    matrix: &CapacitanceMatrix,
    truncated: bool,
    iterations: Option<usize>,
    residual: Option<f64>,
) -> Result<String, String> {
    let reduced = reduce(matrix, matrix.dimension()).map_err(|error| error.0)?;
    let conductors = matrix
        .conductors
        .iter()
        .take(MAX_EM_CONDUCTORS)
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let rows = matrix
        .values
        .iter()
        .take(MAX_EM_CONDUCTORS)
        .map(|row| {
            let entries = row
                .iter()
                .take(MAX_EM_CONDUCTORS)
                .map(|value| significant(*value, 6))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", entries.join(",")))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut body = format!(
        "{{\"mode\":{},\"conductors\":[{}],\"truncated\":{},\"capacitanceMatrix\":[{}],\
\"minEigenvalue\":{},\"passive\":{}",
        json_string(mode),
        conductors,
        truncated,
        rows.join(","),
        significant(reduced.minimum_eigenvalue, 6)?,
        reduced.passive
    );
    if let Some(iterations) = iterations {
        body.push_str(&format!(",\"iterations\":{iterations}"));
    }
    if let Some(residual) = residual {
        body.push_str(&format!(",\"residual\":{}", significant(residual, 6)?));
    }
    body.push('}');
    Ok(body)
}
