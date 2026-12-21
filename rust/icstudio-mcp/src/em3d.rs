//! `em3d.solve`: bounded 3D FDTD reference simulation.
//!
//! A uniform vacuum box of `grid = [nx, ny, nz]` Yee cells with PEC walls. The
//! cell size is set by `cellsPerWavelength` at the highest requested frequency
//! (`h = c / (f_ref * cellsPerWavelength)`, `f_ref` defaulting to 1 GHz when no
//! frequency is given), so every requested frequency is resolved by at least
//! that many cells per wavelength on the coarse side.
//!
//! The soft source is a Gaussian pulse on one electric component
//! (`ex`/`ey`/`ez`, default `ey` at the grid centre) with an optional centre
//! frequency (default: `f_ref`) and amplitude (default 1 V/m). Every probe
//! (default: the grid centre) records all six Yee components; the summary
//! reports:
//!
//! - `resonancePeaks`: up to [`MAX_EM3D_PEAKS`] local maxima of the first
//!   probe's source-component magnitude spectrum;
//! - `impedanceAtFrequencies`: up to [`MAX_EM3D_FREQUENCIES`] entries
//!   `{frequencyHz, magnitude, phaseDeg}` of the wave impedance
//!   `Z = -E_t/H_t` from the first probe (the sign convention is documented in
//!   `icstudio_pex::em3d`);
//! - `energyInitial` (after the first step) and `energyFinal`, and `stable`
//!   (every recorded value stayed finite).
//!
//! Bounds: [`MAX_EM3D_CELLS`] cells, [`MAX_EM3D_STEPS`] steps,
//! [`MAX_EM3D_PROBES`] probes, and [`MAX_EM3D_FREQUENCIES`] frequencies. With
//! `persist` the full-precision JSON is written to
//! `<activeProject>/.icstudio/em3d/<runId>/result.json`; the run id is
//! `em3d-<8 hex>` over the canonical inputs, so repeated calls are
//! deterministic.

use std::path::{Path, PathBuf};

use icstudio_pex::{
    Boundaries, C0, Em3dOptions, Em3dSolver, Em3dSource, FieldComponent, run_em3d, spectrum_peaks,
    wave_impedance,
};
use icstudio_platform::json::JsonValue;
use icstudio_spice::significant;

use crate::tools::{
    json_string, optional_bool, optional_number, optional_usize, reject_unknown_fields,
    required_string, tool_result,
};
use crate::{McpServer, error_response};

/// Maximum Yee cells in one MCP simulation (the solver's own cap is higher).
pub(crate) const MAX_EM3D_CELLS: usize = 32_768;
/// Maximum time steps in one MCP simulation.
pub(crate) const MAX_EM3D_STEPS: usize = 4_096;
/// Maximum probes per simulation.
pub(crate) const MAX_EM3D_PROBES: usize = 16;
/// Maximum DFT frequencies per simulation.
pub(crate) const MAX_EM3D_FREQUENCIES: usize = 16;
/// Maximum reported resonance peaks.
pub(crate) const MAX_EM3D_PEAKS: usize = 16;
/// Minimum cells per wavelength.
pub(crate) const MIN_CELLS_PER_WAVELENGTH: usize = 4;
/// Maximum cells per wavelength.
pub(crate) const MAX_CELLS_PER_WAVELENGTH: usize = 64;
/// Default cells per wavelength.
pub(crate) const DEFAULT_CELLS_PER_WAVELENGTH: usize = 20;
/// Reference frequency when no source or probe frequency is supplied (Hz).
pub(crate) const DEFAULT_REFERENCE_FREQUENCY: f64 = 1.0e9;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";

/// EM-3D result directory of a project root.
pub(crate) fn em3d_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("em3d")
}

/// Deterministic run id: `em3d-<8 hex FNV of the canonical inputs>`.
pub(crate) fn run_identity(parameters: &str) -> String {
    let digest = icstudio_platform::evidence::fnv1a64(parameters.as_bytes());
    format!("em3d-{}", &digest[..8])
}

/// One parsed `em3d.solve` request.
struct Em3dRequest {
    grid: (usize, usize, usize),
    steps: usize,
    courant: f64,
    spacing: f64,
    source: Em3dSource,
    probes: Vec<(usize, usize, usize)>,
    frequencies: Vec<f64>,
    persist: bool,
}

/// Six-significant-digit JSON number (`null` when not finite).
fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// Full-precision JSON number (`null` when not finite).
fn exact(value: f64) -> String {
    if value.is_finite() {
        format!("{value}")
    } else {
        "null".to_string()
    }
}

/// Reads a three-integer array such as `[8, 8, 8]`.
fn triple(value: &JsonValue, context: &str) -> Result<(usize, usize, usize), String> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("{context} is not an array"))?;
    if items.len() != 3 {
        return Err(format!(
            "{context} must be an array of exactly three integers"
        ));
    }
    let mut values = [0usize; 3];
    for (slot, item) in values.iter_mut().zip(items) {
        let number = item
            .as_i64()
            .ok_or_else(|| format!("{context} must contain integers"))?;
        if number < 0 {
            return Err(format!("{context} must contain non-negative integers"));
        }
        *slot = number as usize;
    }
    Ok((values[0], values[1], values[2]))
}

/// Reads a required three-integer member of an object.
fn triple_usize(object: &JsonValue, key: &str) -> Result<(usize, usize, usize), String> {
    let member = object
        .get(key)
        .ok_or_else(|| format!("missing JSON array field '{key}'"))?;
    triple(member, &format!("field '{key}'"))
}

/// Reads an array of three-integer arrays such as `[[1, 2, 3], [4, 5, 6]]`.
fn positions(object: &JsonValue, key: &str) -> Result<Vec<(usize, usize, usize)>, String> {
    let Some(member) = object.get(key) else {
        return Ok(Vec::new());
    };
    let items = member
        .as_array()
        .ok_or_else(|| format!("field '{key}' is not an array"))?;
    if items.len() > MAX_EM3D_PROBES {
        return Err(format!(
            "field '{key}' has {} entries; the cap is {MAX_EM3D_PROBES}",
            items.len()
        ));
    }
    items
        .iter()
        .map(|item| triple(item, &format!("field '{key}' entry")))
        .collect()
}

/// Reads an optional array of finite positive numbers.
fn number_list(object: &JsonValue, key: &str) -> Result<Vec<f64>, String> {
    let Some(member) = object.get(key) else {
        return Ok(Vec::new());
    };
    let items = member
        .as_array()
        .ok_or_else(|| format!("field '{key}' is not an array"))?;
    if items.len() > MAX_EM3D_FREQUENCIES {
        return Err(format!(
            "field '{key}' has {} entries; the cap is {MAX_EM3D_FREQUENCIES}",
            items.len()
        ));
    }
    items
        .iter()
        .map(|item| {
            let value = item
                .as_f64()
                .ok_or_else(|| format!("field '{key}' must contain numbers"))?;
            if !value.is_finite() || value <= 0.0 {
                return Err(format!(
                    "field '{key}' must contain finite positive frequencies"
                ));
            }
            Ok(value)
        })
        .collect()
}

impl Em3dRequest {
    /// Validates the arguments and resolves every default.
    fn parse(arguments: &JsonValue) -> Result<Self, String> {
        let grid = triple_usize(arguments, "grid")?;
        if grid.0 < 2 || grid.1 < 2 || grid.2 < 2 {
            return Err("grid must have at least two cells per axis".to_string());
        }
        if grid.0 as u128 * grid.1 as u128 * grid.2 as u128 > MAX_EM3D_CELLS as u128 {
            return Err(format!(
                "grid has {} cells; the cap is {MAX_EM3D_CELLS}",
                grid.0 as u128 * grid.1 as u128 * grid.2 as u128
            ));
        }
        let courant = optional_number(arguments, "courant", icstudio_pex::DEFAULT_COURANT)?;
        if !courant.is_finite() || courant <= 0.0 || courant > 1.0 {
            return Err("courant must be in (0, 1], the fraction of the 3D CFL limit".to_string());
        }
        let cells_per_wavelength = optional_usize(
            arguments,
            "cellsPerWavelength",
            DEFAULT_CELLS_PER_WAVELENGTH,
        )?;
        if !(MIN_CELLS_PER_WAVELENGTH..=MAX_CELLS_PER_WAVELENGTH).contains(&cells_per_wavelength) {
            return Err(format!(
                "cellsPerWavelength must be between {MIN_CELLS_PER_WAVELENGTH} and \
                 {MAX_CELLS_PER_WAVELENGTH}"
            ));
        }
        let mut source_component = FieldComponent::Ey;
        let mut source_position = (grid.0 / 2, grid.1 / 2, grid.2 / 2);
        let mut source_frequency: Option<f64> = None;
        let mut source_amplitude = 1.0;
        if let Some(source) = arguments.get("source") {
            reject_unknown_fields(
                source,
                &["component", "position", "frequencyHz", "amplitude"],
                "source",
            )?;
            if source.get("component").is_some() {
                let name = required_string(source, "component")?;
                source_component = FieldComponent::parse(&name)
                    .ok_or_else(|| format!("unknown component '{name}'; expected ex, ey, or ez"))?;
                if !source_component.is_electric() {
                    return Err(format!(
                        "component '{name}' is magnetic; the soft source drives an electric component"
                    ));
                }
            }
            if source.get("position").is_some() {
                source_position = triple_usize(source, "position")?;
            }
            if source.get("frequencyHz").is_some() {
                let frequency = optional_number(source, "frequencyHz", 0.0)?;
                if !frequency.is_finite() || frequency <= 0.0 {
                    return Err("source.frequencyHz must be finite and positive".to_string());
                }
                source_frequency = Some(frequency);
            }
            if source.get("amplitude").is_some() {
                source_amplitude = optional_number(source, "amplitude", 1.0)?;
                if !source_amplitude.is_finite() {
                    return Err("source.amplitude must be finite".to_string());
                }
            }
        }
        if source_position.0 >= grid.0 || source_position.1 >= grid.1 || source_position.2 >= grid.2
        {
            return Err(format!(
                "source position ({}, {}, {}) is outside the grid",
                source_position.0, source_position.1, source_position.2
            ));
        }
        let mut probes = positions(arguments, "probes")?;
        for &(i, j, k) in &probes {
            if i >= grid.0 || j >= grid.1 || k >= grid.2 {
                return Err(format!("probe ({i}, {j}, {k}) is outside the grid"));
            }
        }
        if probes.is_empty() {
            probes.push((grid.0 / 2, grid.1 / 2, grid.2 / 2));
        }
        let mut frequencies = number_list(arguments, "frequencies")?;
        let reference = source_frequency
            .into_iter()
            .chain(frequencies.iter().copied())
            .fold(0.0f64, f64::max);
        let reference = if reference > 0.0 {
            reference
        } else {
            DEFAULT_REFERENCE_FREQUENCY
        };
        let spacing = C0 / (reference * cells_per_wavelength as f64);
        let frequency = source_frequency.unwrap_or(reference);
        if frequencies.is_empty() {
            frequencies.push(frequency);
        }
        let default_steps = (8 * grid.0.max(grid.1).max(grid.2)).clamp(256, MAX_EM3D_STEPS);
        let steps = optional_usize(arguments, "steps", default_steps)?;
        if steps == 0 || steps > MAX_EM3D_STEPS {
            return Err(format!("steps must be between 1 and {MAX_EM3D_STEPS}"));
        }
        let persist = optional_bool(arguments, "persist")?;
        Ok(Em3dRequest {
            grid,
            steps,
            courant,
            spacing,
            source: Em3dSource {
                component: source_component,
                position: source_position,
                amplitude: source_amplitude,
                frequency,
            },
            probes,
            frequencies,
            persist,
        })
    }

    /// Canonical input text for the deterministic run id.
    fn parameters(&self) -> String {
        let probes = self
            .probes
            .iter()
            .map(|(i, j, k)| format!("{i},{j},{k}"))
            .collect::<Vec<_>>()
            .join(";");
        let frequencies = self
            .frequencies
            .iter()
            .map(|frequency| format!("{frequency:.9e}"))
            .collect::<Vec<_>>()
            .join(";");
        format!(
            "grid={},{},{};steps={};courant={:.9};spacing={:.9e};source={}@{},{},{};frequency={:.9e};\
             amplitude={:.9};probes={probes};frequencies={frequencies};",
            self.grid.0,
            self.grid.1,
            self.grid.2,
            self.steps,
            self.courant,
            self.spacing,
            self.source.component.name(),
            self.source.position.0,
            self.source.position.1,
            self.source.position.2,
            self.source.frequency,
            self.source.amplitude
        )
    }
}

impl McpServer {
    /// `em3d.solve`: bounded FDTD reference simulation and summary.
    pub(crate) fn em3d_solve_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let request = match Em3dRequest::parse(arguments) {
            Ok(request) => request,
            Err(message) => return error_response(id, -32602, &message),
        };
        if request.persist && self.active_project.is_none() {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        }
        let options = Em3dOptions {
            grid: request.grid,
            spacing: request.spacing,
            courant: request.courant,
            boundaries: Boundaries::pec(),
        };
        let mut solver = match Em3dSolver::new(&options) {
            Ok(solver) => solver,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let run = match run_em3d(
            &mut solver,
            request.steps,
            Some(&request.source),
            &request.probes,
        ) {
            Ok(run) => run,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !run.stable {
            return error_response(id, -32001, "FDTD run diverged");
        }
        let first = &run.probes[0];
        let peaks = spectrum_peaks(
            first.series(request.source.component),
            run.dt,
            MAX_EM3D_PEAKS,
        );
        let direction = (
            (first.position.0 as f64 - request.source.position.0 as f64) * request.spacing,
            (first.position.1 as f64 - request.source.position.1 as f64) * request.spacing,
            (first.position.2 as f64 - request.source.position.2 as f64) * request.spacing,
        );
        let impedances: Vec<_> = request
            .frequencies
            .iter()
            .map(|&frequency| {
                let impedance = wave_impedance(
                    first,
                    request.source.component,
                    direction,
                    run.dt,
                    frequency,
                );
                (frequency, impedance)
            })
            .collect();
        let peaks_json = peaks
            .iter()
            .map(|peak| {
                format!(
                    "{{\"frequencyHz\":{},\"magnitude\":{}}}",
                    number(peak.frequency),
                    number(peak.magnitude)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let impedances_json = impedances
            .iter()
            .map(|(frequency, impedance)| {
                format!(
                    "{{\"frequencyHz\":{},\"magnitude\":{},\"phaseDeg\":{}}}",
                    number(*frequency),
                    number(impedance.magnitude()),
                    number(impedance.phase_degrees())
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let mut body = format!(
            "{{\"grid\":[{},{},{}],\"dt\":{},\"courant\":{},\"steps\":{},\"probeCount\":{},\
             \"resonancePeaks\":[{peaks_json}],\"impedanceAtFrequencies\":[{impedances_json}],\
             \"energyInitial\":{},\"energyFinal\":{},\"stable\":{}}}",
            request.grid.0,
            request.grid.1,
            request.grid.2,
            number(run.dt),
            number(run.courant),
            run.steps,
            run.probes.len(),
            number(run.energy_initial),
            number(run.energy_final),
            run.stable
        );
        if request.persist {
            let Some(active) = &self.active_project else {
                return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
            };
            let parameters = request.parameters();
            let run_id = run_identity(&parameters);
            let directory = em3d_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            let peaks_full = peaks
                .iter()
                .map(|peak| {
                    format!(
                        "{{\"frequencyHz\":{},\"magnitude\":{}}}",
                        exact(peak.frequency),
                        exact(peak.magnitude)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let impedances_full = impedances
                .iter()
                .map(|(frequency, impedance)| {
                    format!(
                        "{{\"frequencyHz\":{},\"real\":{},\"imag\":{},\"magnitude\":{},\"phaseDeg\":{}}}",
                        exact(*frequency),
                        exact(impedance.re),
                        exact(impedance.im),
                        exact(impedance.magnitude()),
                        exact(impedance.phase_degrees())
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let full = format!(
                "{{\"grid\":[{},{},{}],\"dt\":{},\"courant\":{},\"steps\":{},\"probeCount\":{},\
                 \"parameters\":{},\"resonancePeaks\":[{peaks_full}],\
                 \"impedanceAtFrequencies\":[{impedances_full}],\
                 \"energyInitial\":{},\"energyFinal\":{},\"stable\":{}}}",
                request.grid.0,
                request.grid.1,
                request.grid.2,
                exact(run.dt),
                exact(run.courant),
                run.steps,
                run.probes.len(),
                json_string(&parameters),
                exact(run.energy_initial),
                exact(run.energy_final),
                run.stable
            );
            if let Err(error) = std::fs::write(directory.join(RESULT_FILE), full) {
                return error_response(id, -32001, &error.to_string());
            }
            body.pop();
            body.push_str(&format!(",\"persistedRun\":\"{run_id}\"}}"));
        }
        tool_result(id, &body)
    }
}
