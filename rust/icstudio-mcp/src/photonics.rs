//! `photonics.solve`: bounded photonic model summaries.
//!
//! Three model classes share one tool:
//!
//! - `slab` solves the TE or TM eigenmodes of a three-layer slab waveguide
//!   (`icstudio_pex::slab_modes`) from the core and cladding indices,
//!   thickness, wavelength, and polarization;
//! - `ring` evaluates the add-drop microring compact model (`Microring`):
//!   first-order FSR, finesse and Q, exact constant-group-index resonances,
//!   and the Airy through/drop response over one sampled span;
//! - `mzi` evaluates the Mach-Zehnder compact model (`Mzi`): first-order FSR
//!   and the bar/cross response over the same sampled span.
//!
//! Every response is bounded: at most [`MAX_MODES`] slab modes,
//! [`MAX_RESONANCES`] resonances, and [`MAX_TRANSMISSION_POINTS`] transmission
//! samples, rendered with six significant digits. A summary carries only the
//! fields that apply to its model: `slab` has `effectiveIndex` and `modes`,
//! `ring` has `fsrNm`, `finesse`, `qFactor`, `resonances`, and `transmission`,
//! `mzi` has `fsrNm` and `transmission`, and every model reports `converged`.
//! With `persist` the full JSON
//! (up to [`MAX_SLAB_MODES`] modes, [`MAX_FULL_RESONANCES`] resonances, and
//! [`FULL_TRANSMISSION_POINTS`] samples) is written under
//! `<activeProject>/.icstudio/photonics/<runId>/result.json`; the run id is
//! `<model>-photonics-<8 hex FNV>` over the canonical parameters, so repeated
//! calls are deterministic.
//!
//! Parameter names are the MCP camelCase surface: slab `nCore`, `nClad`,
//! optional `nCladLower`/`nCladUpper` (defaulting to `nClad`), `thicknessUm`,
//! `wavelengthUm`, and optional `polarization` (`te` default, `tm`); ring
//! `radiusUm`, `groupIndex`, optional `lossDbPerCm` (default 2), `couplingKappa`
//! (default 0.1), `centerWavelengthUm` (default 1.55), and `spanNm` (default
//! 20); MZI `deltaLUm`, `groupIndex`, `centerWavelengthUm`, and `spanNm`.
//! Invalid parameters are `-32602`.

use std::path::{Path, PathBuf};

use icstudio_pex::{MAX_SLAB_MODES, Microring, Mzi, Polarization, slab_modes};
use icstudio_platform::json::{JsonValue, escape};
use icstudio_spice::significant;

use crate::results::sample_indices;
use crate::tools::{
    json_string, optional_bool, optional_number, optional_string, reject_unknown_fields,
    required_string, tool_result,
};
use crate::{McpServer, error_response};

/// Maximum slab modes in one bounded summary.
pub(crate) const MAX_MODES: usize = 16;
/// Maximum resonances in one bounded summary.
pub(crate) const MAX_RESONANCES: usize = 16;
/// Maximum transmission samples in one bounded summary.
pub(crate) const MAX_TRANSMISSION_POINTS: usize = 32;
/// Transmission samples of the persisted full JSON.
pub(crate) const FULL_TRANSMISSION_POINTS: usize = 256;
/// Hard cap of the persisted full resonance list.
pub(crate) const MAX_FULL_RESONANCES: usize = 1024;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";
/// Default ring propagation loss in dB/cm.
pub(crate) const DEFAULT_RING_LOSS_DB_PER_CM: f64 = 2.0;
/// Default coupler power cross-coupling.
pub(crate) const DEFAULT_COUPLING_KAPPA: f64 = 0.1;
/// Default centre wavelength in micrometres.
pub(crate) const DEFAULT_CENTER_UM: f64 = 1.55;
/// Default sampled span in nanometres.
pub(crate) const DEFAULT_SPAN_NM: f64 = 20.0;

/// Photonics result directory of a project root.
pub(crate) fn photonics_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("photonics")
}

/// Deterministic run id: `<model>-photonics-<8 hex FNV of the canonical
/// parameters>`.
pub(crate) fn run_identity(model: &str, parameters: &str) -> String {
    let digest = icstudio_platform::evidence::fnv1a64(parameters.as_bytes());
    format!("{model}-photonics-{}", &digest[..8])
}

/// Why a photonics request failed: bad arguments or a solver failure.
enum PhotonicError {
    /// Invalid parameters (`-32602`).
    InvalidParams(String),
    /// Solver failure (`-32001`).
    Solver(String),
}

/// One solved model: the bounded summary, the full persisted JSON, and the
/// canonical parameter text the run id hashes.
struct PhotonicReport {
    summary: String,
    full: String,
    identity: String,
}

impl McpServer {
    /// `photonics.solve`: slab eigenmodes, microring, or MZI summary,
    /// optionally persisting the full JSON.
    pub(crate) fn photonics_solve_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let model = match required_string(arguments, "model") {
            Ok(model) => model,
            Err(message) => return error_response(id, -32602, &message),
        };
        let parameters = match arguments.get("parameters") {
            Some(value @ JsonValue::Object(_)) => value,
            Some(_) => return error_response(id, -32602, "parameters is not an object"),
            None => {
                return error_response(id, -32602, "missing JSON object field 'parameters'");
            }
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let report = match model.as_str() {
            "slab" => slab_report(parameters),
            "ring" => ring_report(parameters),
            "mzi" => mzi_report(parameters),
            other => Err(PhotonicError::InvalidParams(format!(
                "unknown model '{other}'; expected 'slab', 'ring', or 'mzi'"
            ))),
        };
        let report = match report {
            Ok(report) => report,
            Err(PhotonicError::InvalidParams(message)) => {
                return error_response(id, -32602, &message);
            }
            Err(PhotonicError::Solver(message)) => {
                return error_response(id, -32001, &message);
            }
        };
        if !persist {
            return tool_result(id, &report.summary);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let run_id = run_identity(&model, &report.identity);
        let directory = photonics_root(active).join(&run_id);
        if let Err(error) = std::fs::create_dir_all(&directory)
            .and_then(|_| std::fs::write(directory.join(RESULT_FILE), &report.full))
        {
            return error_response(id, -32001, &error.to_string());
        }
        // Insert the persisted run id into the summary object.
        let mut summary = report.summary;
        summary.pop();
        summary.push_str(&format!(",\"persistedRun\":\"{}\"}}", escape(&run_id)));
        tool_result(id, &summary)
    }
}

fn slab_report(parameters: &JsonValue) -> Result<PhotonicReport, PhotonicError> {
    reject_unknown_fields(
        parameters,
        &[
            "nCore",
            "nClad",
            "nCladLower",
            "nCladUpper",
            "thicknessUm",
            "wavelengthUm",
            "polarization",
        ],
        "parameters",
    )
    .map_err(PhotonicError::InvalidParams)?;
    let n_core = number_field(parameters, "nCore")?;
    let n_clad = number_field(parameters, "nClad")?;
    let n_lower =
        optional_number(parameters, "nCladLower", n_clad).map_err(PhotonicError::InvalidParams)?;
    let n_upper =
        optional_number(parameters, "nCladUpper", n_clad).map_err(PhotonicError::InvalidParams)?;
    let thickness_um = number_field(parameters, "thicknessUm")?;
    let wavelength_um = number_field(parameters, "wavelengthUm")?;
    let polarization =
        match optional_string(parameters, "polarization").map_err(PhotonicError::InvalidParams)? {
            Some(name) => polarization(&name)?,
            None => Polarization::Te,
        };
    let positive = |name: &str, value: f64| {
        if value.is_finite() && value > 0.0 {
            Ok(value)
        } else {
            Err(PhotonicError::InvalidParams(format!(
                "parameters.{name} must be finite and positive, found {value}"
            )))
        }
    };
    let n_core = positive("nCore", n_core)?;
    let n_lower = positive("nCladLower", n_lower)?;
    let n_upper = positive("nCladUpper", n_upper)?;
    let thickness_um = positive("thicknessUm", thickness_um)?;
    let wavelength_um = positive("wavelengthUm", wavelength_um)?;
    if n_core <= n_lower.max(n_upper) {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.nCore ({n_core}) must exceed both cladding indices \
             ({n_lower}, {n_upper}) for a guided mode"
        )));
    }
    let modes = slab_modes(
        n_core,
        (n_lower, n_upper),
        thickness_um * 1e-6,
        wavelength_um * 1e-6,
        polarization,
    );
    let v = modes.first().map(|mode| mode.normalized_frequency_v);
    let mode_json = |mode: &icstudio_pex::SlabMode| {
        json_object(&[
            ("polarization", json_string(mode.polarization.name())),
            ("effectiveIndex", number(mode.effective_index)),
            ("confinementFactor", number(mode.confinement_factor)),
            ("normalizedFrequencyV", number(mode.normalized_frequency_v)),
        ])
    };
    let bounded_modes = sample_indices(modes.len(), MAX_MODES)
        .into_iter()
        .map(|index| mode_json(&modes[index]))
        .collect::<Vec<_>>()
        .join(",");
    let full_modes = modes
        .iter()
        .take(MAX_SLAB_MODES)
        .map(mode_json)
        .collect::<Vec<_>>()
        .join(",");
    let effective_index = modes
        .first()
        .map(|mode| number(mode.effective_index))
        .unwrap_or_else(|| "null".to_string());
    let summary = json_object(&[
        ("model", json_string("slab")),
        ("effectiveIndex", effective_index),
        ("modes", format!("[{bounded_modes}]")),
        ("converged", "true".to_string()),
    ]);
    let full = json_object(&[
        ("model", json_string("slab")),
        (
            "parameters",
            json_object(&[
                ("nCore", precise(n_core)),
                ("nCladLower", precise(n_lower)),
                ("nCladUpper", precise(n_upper)),
                ("thicknessUm", precise(thickness_um)),
                ("wavelengthUm", precise(wavelength_um)),
                ("polarization", json_string(polarization.name())),
            ]),
        ),
        (
            "normalizedFrequencyV",
            v.map(precise).unwrap_or_else(|| "null".to_string()),
        ),
        ("modes", format!("[{full_modes}]")),
    ]);
    Ok(PhotonicReport {
        summary,
        full,
        identity: format!(
            "slab;nCore={n_core:?};nCladLower={n_lower:?};nCladUpper={n_upper:?};\
             thicknessUm={thickness_um:?};wavelengthUm={wavelength_um:?};\
             polarization={}",
            polarization.name()
        ),
    })
}

fn ring_report(parameters: &JsonValue) -> Result<PhotonicReport, PhotonicError> {
    reject_unknown_fields(
        parameters,
        &[
            "radiusUm",
            "groupIndex",
            "lossDbPerCm",
            "couplingKappa",
            "centerWavelengthUm",
            "spanNm",
        ],
        "parameters",
    )
    .map_err(PhotonicError::InvalidParams)?;
    let radius_um = number_field(parameters, "radiusUm")?;
    let group_index = number_field(parameters, "groupIndex")?;
    let loss = optional_number(parameters, "lossDbPerCm", DEFAULT_RING_LOSS_DB_PER_CM)
        .map_err(PhotonicError::InvalidParams)?;
    let kappa = optional_number(parameters, "couplingKappa", DEFAULT_COUPLING_KAPPA)
        .map_err(PhotonicError::InvalidParams)?;
    let center_um = optional_number(parameters, "centerWavelengthUm", DEFAULT_CENTER_UM)
        .map_err(PhotonicError::InvalidParams)?;
    let span_nm = optional_number(parameters, "spanNm", DEFAULT_SPAN_NM)
        .map_err(PhotonicError::InvalidParams)?;
    let ring = Microring::new(radius_um * 1e-6, group_index, loss, kappa)
        .map_err(|error| PhotonicError::InvalidParams(error.0))?;
    let center = center_um * 1e-6;
    let span = span_nm * 1e-9;
    if !center.is_finite() || center <= 0.0 {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.centerWavelengthUm must be finite and positive, found {center_um}"
        )));
    }
    if !span.is_finite() || span <= 0.0 {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.spanNm must be finite and positive, found {span_nm}"
        )));
    }
    if span / 2.0 >= center {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.spanNm ({span_nm}) must be smaller than twice the centre \
             wavelength ({center_um} um)"
        )));
    }
    let fsr = ring
        .fsr_m(center)
        .map_err(|error| PhotonicError::Solver(error.0))?;
    let finesse = ring.finesse();
    let q = ring
        .q_factor(center)
        .map_err(|error| PhotonicError::Solver(error.0))?;
    // Every exact resonance inside the span, then bounded.
    let requested = ((span / fsr).ceil() as usize + 2).min(MAX_FULL_RESONANCES);
    let mut resonances: Vec<f64> = ring
        .resonance_wavelengths(center, requested)
        .map_err(|error| PhotonicError::Solver(error.0))?
        .into_iter()
        .filter(|wavelength| (wavelength - center).abs() <= span / 2.0)
        .collect();
    resonances.truncate(MAX_FULL_RESONANCES);
    let transmission = transmission_points(FULL_TRANSMISSION_POINTS, center, span, |wavelength| {
        let through = ring
            .through_power(wavelength)
            .map_err(|error| PhotonicError::Solver(error.0))?;
        let drop = ring
            .drop_power(wavelength)
            .map_err(|error| PhotonicError::Solver(error.0))?;
        Ok((through, drop))
    })?;
    let order = |wavelength: f64| {
        ring.round_trip_phase(wavelength)
            .map(|phase| (phase / (2.0 * std::f64::consts::PI)).round() as i64)
            .unwrap_or(0)
    };
    let resonance_json = |wavelength: &f64| {
        json_object(&[
            ("order", order(*wavelength).to_string()),
            ("wavelengthNm", number(*wavelength * 1e9)),
        ])
    };
    let transmission_json = |point: &(f64, f64, f64)| {
        json_object(&[
            ("wavelengthNm", number(point.0 * 1e9)),
            ("through", number(point.1)),
            ("drop", number(point.2)),
        ])
    };
    let bounded_resonances = sample_indices(resonances.len(), MAX_RESONANCES)
        .into_iter()
        .map(|index| resonance_json(&resonances[index]))
        .collect::<Vec<_>>()
        .join(",");
    let bounded_transmission = sample_indices(transmission.len(), MAX_TRANSMISSION_POINTS)
        .into_iter()
        .map(|index| transmission_json(&transmission[index]))
        .collect::<Vec<_>>()
        .join(",");
    let summary = json_object(&[
        ("model", json_string("ring")),
        ("fsrNm", number(fsr * 1e9)),
        ("finesse", number(finesse)),
        ("qFactor", number(q)),
        ("resonances", format!("[{bounded_resonances}]")),
        ("transmission", format!("[{bounded_transmission}]")),
        ("converged", "true".to_string()),
    ]);
    let full = json_object(&[
        ("model", json_string("ring")),
        (
            "parameters",
            json_object(&[
                ("radiusUm", precise(radius_um)),
                ("groupIndex", precise(group_index)),
                ("lossDbPerCm", precise(loss)),
                ("couplingKappa", precise(kappa)),
                ("centerWavelengthUm", precise(center_um)),
                ("spanNm", precise(span_nm)),
            ]),
        ),
        ("fsrNm", precise(fsr * 1e9)),
        ("finesse", precise(finesse)),
        ("qFactor", precise(q)),
        (
            "resonances",
            format!(
                "[{}]",
                resonances
                    .iter()
                    .map(resonance_json)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
        (
            "transmission",
            format!(
                "[{}]",
                transmission
                    .iter()
                    .map(transmission_json)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
    ]);
    Ok(PhotonicReport {
        summary,
        full,
        identity: format!(
            "ring;radiusUm={radius_um:?};groupIndex={group_index:?};lossDbPerCm={loss:?};\
             couplingKappa={kappa:?};centerWavelengthUm={center_um:?};spanNm={span_nm:?}"
        ),
    })
}

fn mzi_report(parameters: &JsonValue) -> Result<PhotonicReport, PhotonicError> {
    reject_unknown_fields(
        parameters,
        &["deltaLUm", "groupIndex", "centerWavelengthUm", "spanNm"],
        "parameters",
    )
    .map_err(PhotonicError::InvalidParams)?;
    let delta_l_um = number_field(parameters, "deltaLUm")?;
    let group_index = number_field(parameters, "groupIndex")?;
    let center_um = optional_number(parameters, "centerWavelengthUm", DEFAULT_CENTER_UM)
        .map_err(PhotonicError::InvalidParams)?;
    let span_nm = optional_number(parameters, "spanNm", DEFAULT_SPAN_NM)
        .map_err(PhotonicError::InvalidParams)?;
    let mzi = Mzi::new(delta_l_um * 1e-6, group_index)
        .map_err(|error| PhotonicError::InvalidParams(error.0))?;
    let center = center_um * 1e-6;
    let span = span_nm * 1e-9;
    if !center.is_finite() || center <= 0.0 {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.centerWavelengthUm must be finite and positive, found {center_um}"
        )));
    }
    if !span.is_finite() || span <= 0.0 {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.spanNm must be finite and positive, found {span_nm}"
        )));
    }
    if span / 2.0 >= center {
        return Err(PhotonicError::InvalidParams(format!(
            "parameters.spanNm ({span_nm}) must be smaller than twice the centre \
             wavelength ({center_um} um)"
        )));
    }
    let fsr = mzi
        .fsr_m(center)
        .map_err(|error| PhotonicError::Solver(error.0))?;
    let transmission = transmission_points(FULL_TRANSMISSION_POINTS, center, span, |wavelength| {
        let bar = mzi
            .bar_power(wavelength)
            .map_err(|error| PhotonicError::Solver(error.0))?;
        let cross = mzi
            .cross_power(wavelength)
            .map_err(|error| PhotonicError::Solver(error.0))?;
        Ok((bar, cross))
    })?;
    let transmission_json = |point: &(f64, f64, f64)| {
        json_object(&[
            ("wavelengthNm", number(point.0 * 1e9)),
            ("bar", number(point.1)),
            ("cross", number(point.2)),
        ])
    };
    let bounded_transmission = sample_indices(transmission.len(), MAX_TRANSMISSION_POINTS)
        .into_iter()
        .map(|index| transmission_json(&transmission[index]))
        .collect::<Vec<_>>()
        .join(",");
    let summary = json_object(&[
        ("model", json_string("mzi")),
        ("fsrNm", number(fsr * 1e9)),
        ("transmission", format!("[{bounded_transmission}]")),
        ("converged", "true".to_string()),
    ]);
    let full = json_object(&[
        ("model", json_string("mzi")),
        (
            "parameters",
            json_object(&[
                ("deltaLUm", precise(delta_l_um)),
                ("groupIndex", precise(group_index)),
                ("centerWavelengthUm", precise(center_um)),
                ("spanNm", precise(span_nm)),
            ]),
        ),
        ("fsrNm", precise(fsr * 1e9)),
        (
            "transmission",
            format!(
                "[{}]",
                transmission
                    .iter()
                    .map(transmission_json)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
    ]);
    Ok(PhotonicReport {
        summary,
        full,
        identity: format!(
            "mzi;deltaLUm={delta_l_um:?};groupIndex={group_index:?};\
             centerWavelengthUm={center_um:?};spanNm={span_nm:?}"
        ),
    })
}

/// Evenly spaced `(wavelength, first, second)` samples over the span.
fn transmission_points(
    count: usize,
    center: f64,
    span: f64,
    mut evaluate: impl FnMut(f64) -> Result<(f64, f64), PhotonicError>,
) -> Result<Vec<(f64, f64, f64)>, PhotonicError> {
    let start = center - span / 2.0;
    let mut points = Vec::with_capacity(count);
    for index in 0..count {
        let wavelength = if count == 1 {
            center
        } else {
            start + span * index as f64 / (count - 1) as f64
        };
        let (first, second) = evaluate(wavelength)?;
        points.push((wavelength, first, second));
    }
    Ok(points)
}

fn polarization(name: &str) -> Result<Polarization, PhotonicError> {
    match name.to_ascii_lowercase().as_str() {
        "te" => Ok(Polarization::Te),
        "tm" => Ok(Polarization::Tm),
        other => Err(PhotonicError::InvalidParams(format!(
            "unknown polarization '{other}'; expected 'te' or 'tm'"
        ))),
    }
}

fn number_field(object: &JsonValue, key: &str) -> Result<f64, PhotonicError> {
    match object.get(key) {
        Some(value) => value.as_f64().ok_or_else(|| {
            PhotonicError::InvalidParams(format!("parameters: field '{key}' is not a number"))
        }),
        None => Err(PhotonicError::InvalidParams(format!(
            "parameters: missing number field '{key}'"
        ))),
    }
}

/// Members rendered in order, without a trailing comma.
fn json_object(fields: &[(&str, String)]) -> String {
    let members = fields
        .iter()
        .map(|(key, value)| format!("\"{key}\":{value}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{members}}}")
}

/// Six-significant-digit JSON number; non-finite values render as `null`.
fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// Full-precision JSON number; non-finite values render as `null`.
fn precise(value: f64) -> String {
    if value.is_finite() {
        format!("{value:?}")
    } else {
        "null".to_string()
    }
}
