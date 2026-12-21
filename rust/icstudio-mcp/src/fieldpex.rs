//! `pex.field`: bounded 3D field-solver capacitance extraction of a stored
//! layout.
//!
//! The stored layout is flattened to its bounding rectangles; every rectangle
//! with positive area becomes one zero-thick conductor plate named
//! `L<layer>D<datatype>#<index>` at height `(layer + 1) * LAYER_PITCH` mesh
//! units above the grounded substrate. At most [`MAX_FIELD_CONDUCTORS`]
//! rectangles are used and the rest are reported as truncated.
//!
//! The dielectric stack is derived from those layer heights: contiguous bands
//! between the substrate, every distinct conductor height, and a far top plane
//! above them. The layout model carries no process thickness or permittivity
//! data, so every band is vacuum (`eps_r = 1`, the documented uniform vacuum
//! default); the stack exists to place the z mesh lines and interfaces. The
//! x-y domain is the flattened bounding box plus a margin, with Neumann sides.
//!
//! `refinement` (1 to [`MAX_FIELD_REFINEMENT`]) sets the mesh density: spacing
//! is `max(1, 8 / refinement)` database units on every axis. `maxOrder` (1 to
//! [`MAX_FIELD_ORDER`]) bounds the passivity-aware modal reduction.
//!
//! The summary is bounded like every other MCP response: at most
//! [`MAX_FIELD_CONDUCTORS`] conductors, a 16x16 matrix with six significant
//! digits, and at most [`MAX_FIELD_EIGENVALUES`] dominant eigenvalues. With
//! `persist` the full JSON (unrounded numbers and mesh counts) is written
//! under `<activeProject>/.icstudio/fieldpex/<runId>/result.json`; the run id is
//! `<layout>-fieldpex-<8 hex>` over the stored layout bytes and the inputs, so
//! repeated calls are deterministic.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use icstudio_pex::{
    Conductor, DielectricLayer, FieldExtraction, FieldOptions, ReducedModel, extract_field,
    flatten_rectangles, reduce,
};
use icstudio_platform::json::{JsonValue, escape};
use icstudio_project::{Layout, LayoutStore, Rect};
use icstudio_spice::significant;

use crate::tools::{json_string, optional_bool, optional_usize, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum conductors (and matrix rows) in one field summary.
pub(crate) const MAX_FIELD_CONDUCTORS: usize = 16;
/// Maximum dominant eigenvalues in one field summary.
pub(crate) const MAX_FIELD_EIGENVALUES: usize = 8;
/// Maximum `refinement` of the field mesh.
pub(crate) const MAX_FIELD_REFINEMENT: usize = 4;
/// Maximum reduction order accepted from the MCP surface.
pub(crate) const MAX_FIELD_ORDER: usize = 16;
/// Vertical pitch between GDSII layers, in mesh units.
const LAYER_PITCH: i64 = 10;
/// Base mesh spacing (database units) before refinement divides it.
const BASE_SPACING: i64 = 8;
/// Minimum lateral margin around the flattened shapes, in database units.
const MIN_MARGIN: i64 = 4;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";

/// Field-PEX result directory of a project root.
pub(crate) fn fieldpex_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("fieldpex")
}

/// Deterministic run id: `<layout>-fieldpex-<8 hex FNV of layout bytes and
/// inputs>`.
pub(crate) fn run_identity(layout: &str, layout_bytes: &[u8], parameters: &str) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + parameters.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(parameters.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-fieldpex-{}", &digest[..8])
}

/// Plates and a vacuum stack from the flattened shapes.
struct FieldProblem {
    bounds: Rect,
    layers: Vec<DielectricLayer>,
    conductors: Vec<Conductor>,
    truncated: bool,
}

/// Builds the bounded field problem: at most [`MAX_FIELD_CONDUCTORS`] plates,
/// one vacuum band per distinct conductor height, and a far top plane.
fn field_problem(layout: &Layout) -> Result<FieldProblem, String> {
    let flattened = flatten_rectangles(layout).map_err(|error| error.0)?;
    // Degenerate shapes carry no area and no capacitance; they are ignored
    // before the conductor cap so they cannot crowd out real conductors.
    let shapes: Vec<_> = flattened
        .into_iter()
        .filter(|shape| shape.rect.min_x < shape.rect.max_x && shape.rect.min_y < shape.rect.max_y)
        .collect();
    if shapes.is_empty() {
        return Err(format!("layout '{}' has no area", layout.name));
    }
    let truncated = shapes.len() > MAX_FIELD_CONDUCTORS;
    let selected = &shapes[..shapes.len().min(MAX_FIELD_CONDUCTORS)];
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for shape in selected {
        min_x = min_x.min(shape.rect.min_x);
        min_y = min_y.min(shape.rect.min_y);
        max_x = max_x.max(shape.rect.max_x);
        max_y = max_y.max(shape.rect.max_y);
    }
    let margin_x = ((max_x - min_x) / 2).max(MIN_MARGIN);
    let margin_y = ((max_y - min_y) / 2).max(MIN_MARGIN);
    let bounds = Rect::new(
        min_x - margin_x,
        min_y - margin_y,
        max_x + margin_x,
        max_y + margin_y,
    )
    .map_err(|error| error.0)?;

    let heights: BTreeSet<i64> = selected
        .iter()
        .map(|shape| (i64::from(shape.layer) + 1) * LAYER_PITCH)
        .collect();
    let highest = heights.iter().next_back().copied().unwrap_or(LAYER_PITCH);
    let top = highest + (highest / 2).max(MIN_MARGIN);
    let mut boundaries: Vec<i64> = vec![0];
    boundaries.extend(heights.iter().copied());
    boundaries.push(top);
    boundaries.dedup();
    let layers: Vec<DielectricLayer> = boundaries
        .windows(2)
        .map(|pair| DielectricLayer {
            z_bottom: pair[0],
            z_top: pair[1],
            relative_permittivity: 1.0,
        })
        .collect();

    let conductors: Vec<Conductor> = selected
        .iter()
        .enumerate()
        .map(|(index, shape)| Conductor {
            name: format!("L{}D{}#{}", shape.layer, shape.datatype, index),
            rect: shape.rect,
            z: (i64::from(shape.layer) + 1) * LAYER_PITCH,
        })
        .collect();
    Ok(FieldProblem {
        bounds,
        layers,
        conductors,
        truncated,
    })
}

/// Bounded summary JSON with six significant digits.
fn summary_json(
    layout: &str,
    extraction: &FieldExtraction,
    reduced: &ReducedModel,
    truncated: bool,
) -> Result<String, String> {
    let matrix = &extraction.capacitance;
    let conductors = matrix
        .conductors
        .iter()
        .take(MAX_FIELD_CONDUCTORS)
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let rows = matrix
        .values
        .iter()
        .take(MAX_FIELD_CONDUCTORS)
        .map(|row| {
            let entries = row
                .iter()
                .take(MAX_FIELD_CONDUCTORS)
                .map(|value| significant(*value, 6))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(format!("[{}]", entries.join(",")))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let eigenvalues = reduced
        .eigenvalues
        .iter()
        .take(MAX_FIELD_EIGENVALUES)
        .map(|value| significant(*value, 6))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!(
        "{{\"layout\":{},\"conductors\":[{}],\"truncated\":{},\"capacitanceMatrix\":[{}],\
\"dominantEigenvalues\":[{}],\"passive\":{},\"iterations\":{},\"residual\":{}}}",
        json_string(layout),
        conductors,
        truncated,
        rows.join(","),
        eigenvalues.join(","),
        reduced.passive,
        extraction.iterations,
        significant(extraction.residual, 6)?
    ))
}

/// Full-precision JSON written by `persist`.
fn full_json(
    layout: &str,
    refinement: usize,
    max_order: usize,
    problem: &FieldProblem,
    extraction: &FieldExtraction,
    reduced: &ReducedModel,
) -> String {
    let matrix = &extraction.capacitance;
    let conductors = matrix
        .conductors
        .iter()
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let rows = matrix
        .values
        .iter()
        .map(|row| {
            format!(
                "[{}]",
                row.iter()
                    .map(|value| format!("{value}"))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let eigenvalues = reduced
        .eigenvalues
        .iter()
        .map(|value| format!("{value}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"layout\":{},\"refinement\":{refinement},\"maxOrder\":{max_order},\
\"truncated\":{},\"conductors\":[{}],\"capacitanceMatrix\":[{}],\
\"dominantEigenvalues\":[{}],\"passive\":{},\"iterations\":{},\"residual\":{},\
\"meshNodes\":{},\"meshCells\":{}}}",
        json_string(layout),
        problem.truncated,
        conductors,
        rows,
        eigenvalues,
        reduced.passive,
        extraction.iterations,
        extraction.residual,
        extraction.mesh_nodes,
        extraction.mesh_cells
    )
}

impl McpServer {
    /// `pex.field`: 3D field-solver extraction, reduction, and bounded
    /// summary; optionally persists the full JSON.
    pub(crate) fn pex_field_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let refinement = match optional_usize(arguments, "refinement", 1) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if refinement == 0 || refinement > MAX_FIELD_REFINEMENT {
            return error_response(
                id,
                -32602,
                &format!("refinement must be between 1 and {MAX_FIELD_REFINEMENT}"),
            );
        }
        let max_order = match optional_usize(arguments, "maxOrder", MAX_FIELD_EIGENVALUES) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if max_order == 0 || max_order > MAX_FIELD_ORDER {
            return error_response(
                id,
                -32602,
                &format!("maxOrder must be between 1 and {MAX_FIELD_ORDER}"),
            );
        }
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let (layout, layout_bytes) = match LayoutStore::read(active, &layout_name) {
            Ok(layout) => layout,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let problem = match field_problem(&layout) {
            Ok(problem) => problem,
            Err(message) => return error_response(id, -32001, &message),
        };
        let spacing = (BASE_SPACING / refinement as i64).max(1);
        let options = FieldOptions {
            spacing: (spacing, spacing, spacing),
            unit_in_meters: layout.dbu_in_meters,
            ..FieldOptions::default()
        };
        let extraction = match extract_field(
            problem.bounds,
            &problem.layers,
            &problem.conductors,
            &options,
        ) {
            Ok(extraction) => extraction,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let reduced = match reduce(&extraction.capacitance, max_order) {
            Ok(reduced) => reduced,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let mut body = match summary_json(&layout_name, &extraction, &reduced, problem.truncated) {
            Ok(body) => body,
            Err(message) => return error_response(id, -32001, &message),
        };
        if persist {
            let parameters = format!("refinement={refinement};maxOrder={max_order};");
            let run_id = run_identity(&layout_name, &layout_bytes, &parameters);
            let directory = fieldpex_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            let full = full_json(
                &layout_name,
                refinement,
                max_order,
                &problem,
                &extraction,
                &reduced,
            );
            if let Err(error) = std::fs::write(directory.join(RESULT_FILE), full) {
                return error_response(id, -32001, &error.to_string());
            }
            body.pop();
            body.push_str(&format!(",\"persistedRun\":\"{}\"}}", escape(&run_id)));
        }
        tool_result(id, &body)
    }
}
