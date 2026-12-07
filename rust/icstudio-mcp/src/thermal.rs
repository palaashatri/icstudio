//! `thermal.solve`: bounded steady or transient thermal summary of a stored
//! layout.
//!
//! The stored layout is flattened to its bounding rectangles and every
//! rectangle with positive area becomes one planar heat source at the top of
//! the stack, dissipating `powerDensityWPerUm2` times its area. The stack is
//! one silicon layer unless layers are given; each layer carries the
//! documented default heat capacity because the MCP stack schema exposes only
//! thickness and conductivity. The tensor mesh uses at most
//! [`LATERAL_DIVISIONS`] intervals per lateral axis and the solver's capped
//! vertical refinement.
//!
//! The summary is bounded like every other MCP response: at most
//! [`MAX_TIME_POINTS`] sampled time points and [`MAX_REGIONS`] sampled source
//! regions. With `persist` the full result JSON is written under
//! `<activeProject>/.icstudio/thermal/<runId>/result.json`; the run id is
//! `<layout>-thermal-<8 hex>` over the stored layout bytes and the inputs, so
//! repeated calls are deterministic.

use icstudio_pex::{
    FlatRect, HeatSource, ThermalLayer, ThermalResult, ThermalSolver, ThermalStack,
    flatten_rectangles,
};
use icstudio_platform::json::{JsonValue, escape};
use icstudio_project::{Layout, LayoutStore};
use icstudio_spice::significant;

use crate::results::sample_indices;
use crate::tools::{optional_bool, optional_number, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum time points in one bounded transient summary.
pub(crate) const MAX_TIME_POINTS: usize = 16;
/// Maximum source regions in one bounded summary.
pub(crate) const MAX_REGIONS: usize = 16;
/// Maximum layers accepted in one stack specification.
pub(crate) const MAX_STACK_LAYERS: usize = 32;
/// Target number of intervals per lateral axis.
pub(crate) const LATERAL_DIVISIONS: i64 = 16;
/// Default power density in W per square micrometre (1 W/mm2).
pub(crate) const DEFAULT_POWER_DENSITY_W_PER_UM2: f64 = 1e-6;
/// Default ambient temperature in kelvin.
pub(crate) const DEFAULT_AMBIENT_K: f64 = 300.15;
/// Default top convection in W/(m2 K).
pub(crate) const DEFAULT_CONVECTION_W_PER_M2K: f64 = 10.0;
/// Default single-layer thickness in micrometres.
pub(crate) const DEFAULT_THICKNESS_UM: f64 = 500.0;
/// Default silicon conductivity in W/(m K).
pub(crate) const DEFAULT_CONDUCTIVITY_W_PER_MK: f64 = 148.0;
/// Default volumetric heat capacity in J/(m3 K) (silicon at 300 K).
pub(crate) const DEFAULT_HEAT_CAPACITY_J_PER_M3K: f64 = 1.63e6;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";

/// Thermal result directory of a project root.
pub(crate) fn thermal_root(project: &std::path::Path) -> std::path::PathBuf {
    project.join(".icstudio").join("thermal")
}

/// Deterministic run id: `<layout>-thermal-<8 hex FNV of layout bytes and inputs>`.
pub(crate) fn run_identity(layout: &str, layout_bytes: &[u8], parameters: &str) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + parameters.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(parameters.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-thermal-{}", &digest[..8])
}

/// Parsed `stack` argument.
struct StackSpec {
    /// `(thicknessUm, conductivity)` per layer.
    layers: Vec<(f64, f64)>,
    ambient: f64,
    convection: f64,
}

impl Default for StackSpec {
    fn default() -> Self {
        StackSpec {
            layers: vec![(DEFAULT_THICKNESS_UM, DEFAULT_CONDUCTIVITY_W_PER_MK)],
            ambient: DEFAULT_AMBIENT_K,
            convection: DEFAULT_CONVECTION_W_PER_M2K,
        }
    }
}

/// Parsed `transient` argument.
struct TransientSpec {
    time_step: f64,
    stop_time: f64,
}

fn number_field(object: &JsonValue, key: &str, context: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => value
            .as_f64()
            .ok_or_else(|| format!("{context}: field '{key}' is not a number")),
        None => Err(format!("{context}: missing number field '{key}'")),
    }
}

fn stack_spec(arguments: &JsonValue) -> Result<StackSpec, String> {
    let Some(stack) = arguments.get("stack") else {
        return Ok(StackSpec::default());
    };
    let ambient = optional_number(stack, "ambient", DEFAULT_AMBIENT_K)?;
    let convection = optional_number(stack, "convection", DEFAULT_CONVECTION_W_PER_M2K)?;
    if !ambient.is_finite() || ambient <= 0.0 {
        return Err("stack.ambient must be a finite positive temperature".to_string());
    }
    if !convection.is_finite() || convection < 0.0 {
        return Err("stack.convection must be finite and non-negative".to_string());
    }
    let layers = match stack.get("layers") {
        Some(member) => {
            let items = member
                .as_array()
                .ok_or_else(|| "stack.layers is not an array".to_string())?;
            if items.is_empty() {
                return Err("stack.layers must not be empty".to_string());
            }
            if items.len() > MAX_STACK_LAYERS {
                return Err(format!(
                    "stack.layers has {} entries; the cap is {MAX_STACK_LAYERS}",
                    items.len()
                ));
            }
            let mut layers = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let context = format!("stack.layers[{index}]");
                let thickness = number_field(item, "thicknessUm", &context)?;
                let conductivity = number_field(item, "conductivity", &context)?;
                if !thickness.is_finite() || thickness <= 0.0 {
                    return Err(format!(
                        "{context}: thicknessUm must be finite and positive"
                    ));
                }
                if !conductivity.is_finite() || conductivity <= 0.0 {
                    return Err(format!(
                        "{context}: conductivity must be finite and positive"
                    ));
                }
                layers.push((thickness, conductivity));
            }
            layers
        }
        None => vec![(DEFAULT_THICKNESS_UM, DEFAULT_CONDUCTIVITY_W_PER_MK)],
    };
    Ok(StackSpec {
        layers,
        ambient,
        convection,
    })
}

fn transient_spec(arguments: &JsonValue) -> Result<Option<TransientSpec>, String> {
    let Some(transient) = arguments.get("transient") else {
        return Ok(None);
    };
    let time_step = number_field(transient, "timeStep", "transient")?;
    let stop_time = number_field(transient, "stopTime", "transient")?;
    if !time_step.is_finite() || time_step <= 0.0 {
        return Err("transient.timeStep must be finite and positive".to_string());
    }
    if !stop_time.is_finite() || stop_time <= 0.0 {
        return Err("transient.stopTime must be finite and positive".to_string());
    }
    Ok(Some(TransientSpec {
        time_step,
        stop_time,
    }))
}

/// Six-significant-digit JSON number; non-finite values (which the solver
/// does not produce on success) render as `null`.
fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// Steady temperature field of flattened layout shapes with the documented
/// default stack and heat sources.
///
/// Every shape with positive area becomes one planar heat source at the top
/// of a single default silicon layer, dissipating `power_density_w_per_um2`
/// times its area; the lateral mesh targets [`LATERAL_DIVISIONS`] intervals
/// per axis. This is the construction `thermal.solve` uses with its default
/// arguments, shared with the reliability surface.
pub(crate) fn layout_temperature(
    layout: &Layout,
    shapes: &[FlatRect],
    power_density_w_per_um2: f64,
) -> Result<ThermalResult, String> {
    let um_per_dbu = layout.dbu_in_meters * 1e6;
    if !um_per_dbu.is_finite() || um_per_dbu <= 0.0 {
        return Err(format!(
            "layout has an invalid database unit {}",
            layout.dbu_in_meters
        ));
    }
    let thickness = DEFAULT_THICKNESS_UM / um_per_dbu;
    if !thickness.is_finite() || thickness < 1.0 {
        return Err(
            "default stack thickness is below one database unit of this layout".to_string(),
        );
    }
    let top = thickness.round() as i64;
    let stack = ThermalStack::new(
        vec![ThermalLayer {
            z_bottom: 0,
            z_top: top,
            conductivity_w_per_mk: DEFAULT_CONDUCTIVITY_W_PER_MK,
            volumetric_heat_capacity_j_per_m3k: DEFAULT_HEAT_CAPACITY_J_PER_M3K,
        }],
        DEFAULT_AMBIENT_K,
        DEFAULT_CONVECTION_W_PER_M2K,
    )
    .map_err(|error| error.0)?;

    let mut sources = Vec::new();
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for shape in shapes {
        let width = shape.rect.max_x - shape.rect.min_x;
        let height = shape.rect.max_y - shape.rect.min_y;
        if width <= 0 || height <= 0 {
            continue;
        }
        let area_um2 = width as f64 * um_per_dbu * height as f64 * um_per_dbu;
        sources.push(
            HeatSource::new(shape.rect, top, power_density_w_per_um2 * area_um2)
                .map_err(|error| error.0)?,
        );
        min_x = min_x.min(shape.rect.min_x);
        min_y = min_y.min(shape.rect.min_y);
        max_x = max_x.max(shape.rect.max_x);
        max_y = max_y.max(shape.rect.max_y);
    }
    if sources.is_empty() {
        return Err("layout has no area".to_string());
    }
    let spacing_x = ((max_x - min_x) / LATERAL_DIVISIONS).max(1);
    let spacing_y = ((max_y - min_y) / LATERAL_DIVISIONS).max(1);
    let solver = ThermalSolver {
        spacing: (spacing_x, spacing_y),
        unit_in_meters: layout.dbu_in_meters,
        ..ThermalSolver::default()
    };
    solver.steady(&stack, &sources).map_err(|error| error.0)
}

impl McpServer {
    /// `thermal.solve`: steady or transient conduction summary over a stored
    /// layout, optionally persisting the full result.
    pub(crate) fn thermal_solve_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let power_density = match optional_number(
            arguments,
            "powerDensityWPerUm2",
            DEFAULT_POWER_DENSITY_W_PER_UM2,
        ) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !power_density.is_finite() || power_density < 0.0 {
            return error_response(
                id,
                -32602,
                "powerDensityWPerUm2 must be finite and non-negative",
            );
        }
        let spec = match stack_spec(arguments) {
            Ok(spec) => spec,
            Err(message) => return error_response(id, -32602, &message),
        };
        let transient = match transient_spec(arguments) {
            Ok(transient) => transient,
            Err(message) => return error_response(id, -32602, &message),
        };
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
        let um_per_dbu = layout.dbu_in_meters * 1e6;
        if !um_per_dbu.is_finite() || um_per_dbu <= 0.0 {
            return error_response(
                id,
                -32001,
                &format!(
                    "layout has an invalid database unit {}",
                    layout.dbu_in_meters
                ),
            );
        }
        let shapes = match flatten_rectangles(&layout) {
            Ok(shapes) => shapes,
            Err(error) => return error_response(id, -32001, &error.0),
        };

        // The stack is contiguous from z = 0; every layer carries the default
        // heat capacity because the schema exposes only conductivity.
        let mut z = 0i64;
        let mut layers = Vec::with_capacity(spec.layers.len());
        for (index, (thickness_um, conductivity)) in spec.layers.iter().enumerate() {
            let thickness = thickness_um / um_per_dbu;
            if !thickness.is_finite() || thickness < 1.0 {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "stack.layers[{index}]: thickness {thickness_um} um is below one database \
                         unit of this layout"
                    ),
                );
            }
            if thickness > i64::MAX as f64 / 4.0 {
                return error_response(
                    id,
                    -32602,
                    &format!("stack.layers[{index}]: thickness {thickness_um} um is too large"),
                );
            }
            let top = match z.checked_add(thickness.round() as i64) {
                Some(top) => top,
                None => {
                    return error_response(id, -32602, "stack thickness overflows the z grid");
                }
            };
            layers.push(ThermalLayer {
                z_bottom: z,
                z_top: top,
                conductivity_w_per_mk: *conductivity,
                volumetric_heat_capacity_j_per_m3k: DEFAULT_HEAT_CAPACITY_J_PER_M3K,
            });
            z = top;
        }
        let stack = match ThermalStack::new(layers, spec.ambient, spec.convection) {
            Ok(stack) => stack,
            Err(error) => return error_response(id, -32602, &error.0),
        };
        let source_z = stack.z_top();

        let mut sources = Vec::new();
        let mut regions: Vec<(u16, u16, f64, f64)> = Vec::new();
        let mut min_x = i64::MAX;
        let mut min_y = i64::MAX;
        let mut max_x = i64::MIN;
        let mut max_y = i64::MIN;
        for shape in &shapes {
            let width = shape.rect.max_x - shape.rect.min_x;
            let height = shape.rect.max_y - shape.rect.min_y;
            if width <= 0 || height <= 0 {
                continue;
            }
            let area_um2 = width as f64 * um_per_dbu * height as f64 * um_per_dbu;
            let power = power_density * area_um2;
            let source = match HeatSource::new(shape.rect, source_z, power) {
                Ok(source) => source,
                Err(error) => return error_response(id, -32602, &error.0),
            };
            regions.push((shape.layer, shape.datatype, area_um2, power));
            sources.push(source);
            min_x = min_x.min(shape.rect.min_x);
            min_y = min_y.min(shape.rect.min_y);
            max_x = max_x.max(shape.rect.max_x);
            max_y = max_y.max(shape.rect.max_y);
        }
        if sources.is_empty() {
            return error_response(id, -32001, &format!("layout '{layout_name}' has no area"));
        }
        let spacing_x = ((max_x - min_x) / LATERAL_DIVISIONS).max(1);
        let spacing_y = ((max_y - min_y) / LATERAL_DIVISIONS).max(1);
        let solver = ThermalSolver {
            spacing: (spacing_x, spacing_y),
            unit_in_meters: layout.dbu_in_meters,
            ..ThermalSolver::default()
        };

        let (mode, ambient, max_temperature, max_rise, nodes, residual, time_points, full) =
            match &transient {
                None => {
                    let result = match solver.steady(&stack, &sources) {
                        Ok(result) => result,
                        Err(error) => return error_response(id, -32001, &error.0),
                    };
                    let full = result.to_json();
                    (
                        "steady",
                        stack.ambient_temperature,
                        result.max_temperature,
                        result.max_rise,
                        result.grid.nodes(),
                        result.residual,
                        String::new(),
                        full,
                    )
                }
                Some(transient) => {
                    let result = match solver.transient(
                        &stack,
                        &sources,
                        transient.time_step,
                        transient.stop_time,
                    ) {
                        Ok(result) => result,
                        Err(error) => return error_response(id, -32001, &error.0),
                    };
                    let time_points = sample_indices(result.times.len(), MAX_TIME_POINTS)
                        .into_iter()
                        .map(|index| {
                            format!(
                                "{{\"time\":{},\"maxTemperature\":{}}}",
                                number(result.times[index]),
                                number(result.max_temperature[index])
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    let max_rise = result
                        .max_temperature
                        .iter()
                        .copied()
                        .fold(f64::NEG_INFINITY, f64::max)
                        - stack.ambient_temperature;
                    let max_temperature = result
                        .max_temperature
                        .iter()
                        .copied()
                        .fold(f64::NEG_INFINITY, f64::max);
                    let full = result.to_json();
                    (
                        "transient",
                        stack.ambient_temperature,
                        max_temperature,
                        max_rise,
                        result.grid.nodes(),
                        result.max_residual,
                        time_points,
                        full,
                    )
                }
            };

        let region_entries = sample_indices(regions.len(), MAX_REGIONS)
            .into_iter()
            .map(|index| {
                let (layer, datatype, area, power) = regions[index];
                format!(
                    "{{\"index\":{index},\"layer\":{layer},\"datatype\":{datatype},\
\"areaUm2\":{},\"powerW\":{}}}",
                    number(area),
                    number(power)
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let mut persisted = None;
        if persist {
            let mut parameters = format!(
                "powerDensity={power_density:?};ambient={:?};convection={:?};",
                spec.ambient, spec.convection
            );
            for (thickness, conductivity) in &spec.layers {
                parameters.push_str(&format!("layer={thickness:?}/{conductivity:?};"));
            }
            if let Some(transient) = &transient {
                parameters.push_str(&format!(
                    "transient={:?}/{:?};",
                    transient.time_step, transient.stop_time
                ));
            }
            let run_id = run_identity(&layout_name, &layout_bytes, &parameters);
            let directory = thermal_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Err(error) = std::fs::write(directory.join(RESULT_FILE), &full) {
                return error_response(id, -32001, &error.to_string());
            }
            persisted = Some(run_id);
        }

        let mut body = format!(
            "{{\"mode\":\"{mode}\",\"ambient\":{},\"maxTemperature\":{},\"maxRise\":{},\
\"nodes\":{nodes},\"converged\":true,\"residual\":{},\"timePoints\":[{time_points}],\
\"regions\":[{region_entries}]",
            number(ambient),
            number(max_temperature),
            number(max_rise),
            number(residual)
        );
        if let Some(run) = &persisted {
            body.push_str(&format!(",\"persistedRun\":\"{}\"", escape(run)));
        }
        body.push('}');
        tool_result(id, &body)
    }
}
