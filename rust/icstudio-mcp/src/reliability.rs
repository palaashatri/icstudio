//! `reliability.solve`: bounded HCI/BTI aging summary of a stored layout.
//!
//! The stored layout is flattened to its bounding rectangles. Temperature is a
//! supplied uniform value, or the hottest node of a steady thermal solve over
//! the same shapes with the documented default stack (a mission profile
//! overrides it because the profile carries its own temperature per segment).
//! Every shape is a conductor of the EM/IR network with the documented default
//! sheet resistance; every extracted net is solved with its first node as an
//! ideal supply pad and the documented default load current at its last node.
//! Each solved branch becomes one device stress (name `<net>:<from>-<to>`,
//! NMOS, width from the conductor, drain current `|I|`, temperature from the
//! thermal field at the branch midpoint).
//!
//! The summary is bounded like every other MCP response: at most
//! [`MAX_DEVICES`] sampled devices, with worst degradation and lifetime
//! computed over all of them. With `persist` the full result JSON is written
//! under `<activeProject>/.icstudio/reliability/<runId>/result.json`; the run
//! id is `<layout>-reliability-<8 hex>` over the stored layout bytes and the
//! inputs, so repeated calls are deterministic.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icstudio_pex::{
    DeviceReport, EmirAnchor, EmirInjection, EmirOptions, EmirStack, ReliabilityParameters,
    ReliabilityResult, ReliabilitySolver, extract_emir_network, flatten_rectangles, from_emir,
    from_thermal_and_emir, solve_emir,
};
use icstudio_platform::json::JsonValue;
use icstudio_project::LayoutStore;
use icstudio_spice::significant;

use crate::results::sample_indices;
use crate::thermal::layout_temperature;
use crate::tools::{json_string, optional_bool, optional_number, required_string, tool_result};
use crate::{McpServer, emir, error_response, thermal};

/// Maximum device entries in one bounded summary.
pub(crate) const MAX_DEVICES: usize = 16;
/// Maximum mission-profile segments in one request.
pub(crate) const MAX_PROFILE_SEGMENTS: usize = 1024;
/// Maximum stress devices solved in one request.
pub(crate) const MAX_STRESS_DEVICES: usize = 4096;
/// Default gate and supply voltage in volts.
pub(crate) const DEFAULT_SUPPLY_VOLTAGE_V: f64 = 1.8;
/// Default stress time in seconds (one hour).
pub(crate) const DEFAULT_STRESS_TIME_S: f64 = 3600.0;
/// Default threshold-voltage shift limit in millivolts.
pub(crate) const DEFAULT_VTH_LIMIT_MV: f64 = 50.0;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";

/// Reliability result directory of a project root.
pub(crate) fn reliability_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("reliability")
}

/// Deterministic run id: `<layout>-reliability-<8 hex FNV of layout bytes and
/// inputs>`.
pub(crate) fn run_identity(layout: &str, layout_bytes: &[u8], parameters: &str) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + parameters.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(parameters.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-reliability-{}", &digest[..8])
}

/// Six-significant-digit JSON number; non-finite values render as `null`.
fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// Parses the optional `profile` array of `[timeS, temperatureK, vgs, vds]`
/// segments with strictly increasing positive cumulative end times.
fn profile_segments(arguments: &JsonValue) -> Result<Vec<(f64, f64, f64, f64)>, String> {
    let Some(member) = arguments.get("profile") else {
        return Ok(Vec::new());
    };
    let items = member
        .as_array()
        .ok_or_else(|| "profile is not an array".to_string())?;
    if items.len() > MAX_PROFILE_SEGMENTS {
        return Err(format!(
            "profile has {} segments; the cap is {MAX_PROFILE_SEGMENTS}",
            items.len()
        ));
    }
    let mut previous = 0.0;
    let mut segments = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let values = item
            .as_array()
            .ok_or_else(|| format!("profile[{index}] is not an array"))?;
        if values.len() != 4 {
            return Err(format!(
                "profile[{index}] must be [timeS, temperatureK, vgs, vds]"
            ));
        }
        let mut numbers = [0.0f64; 4];
        for (slot, value) in numbers.iter_mut().zip(values) {
            *slot = value
                .as_f64()
                .ok_or_else(|| format!("profile[{index}]: field is not a number"))?;
        }
        let [time_s, temperature_k, vgs_v, vds_v] = numbers;
        if !time_s.is_finite() || time_s <= previous {
            return Err(format!(
                "profile[{index}]: time must be finite and strictly increasing, found {time_s} \
                 after {previous}"
            ));
        }
        if !temperature_k.is_finite() || temperature_k <= 0.0 {
            return Err(format!(
                "profile[{index}]: temperatureK must be finite and positive"
            ));
        }
        if !vgs_v.is_finite() {
            return Err(format!("profile[{index}]: vgs must be finite"));
        }
        if !vds_v.is_finite() || vds_v < 0.0 {
            return Err(format!(
                "profile[{index}]: vds must be finite and non-negative"
            ));
        }
        previous = time_s;
        segments.push((time_s, temperature_k, vgs_v, vds_v));
    }
    Ok(segments)
}

impl McpServer {
    /// `reliability.solve`: HCI/BTI aging summary over a stored layout,
    /// optionally persisting the full result.
    pub(crate) fn reliability_solve_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let temperature_argument = match arguments.get("temperatureK") {
            Some(_) => match optional_number(arguments, "temperatureK", 0.0) {
                Ok(value) if value.is_finite() && value > 0.0 => Some(value),
                Ok(_) => {
                    return error_response(
                        id,
                        -32602,
                        "temperatureK must be a finite positive number",
                    );
                }
                Err(message) => return error_response(id, -32602, &message),
            },
            None => None,
        };
        let supply_voltage =
            match optional_number(arguments, "supplyVoltage", DEFAULT_SUPPLY_VOLTAGE_V) {
                Ok(value) if value.is_finite() && value >= 0.0 => value,
                Ok(_) => {
                    return error_response(
                        id,
                        -32602,
                        "supplyVoltage must be a finite non-negative number",
                    );
                }
                Err(message) => return error_response(id, -32602, &message),
            };
        let stress_time_s = match optional_number(arguments, "stressTimeS", DEFAULT_STRESS_TIME_S) {
            Ok(value) if value.is_finite() && value > 0.0 => value,
            Ok(_) => {
                return error_response(id, -32602, "stressTimeS must be a finite positive number");
            }
            Err(message) => return error_response(id, -32602, &message),
        };
        let vth_limit_mv = match optional_number(arguments, "vthLimitMv", DEFAULT_VTH_LIMIT_MV) {
            Ok(value) if value.is_finite() && value > 0.0 => value,
            Ok(_) => {
                return error_response(id, -32602, "vthLimitMv must be a finite positive number");
            }
            Err(message) => return error_response(id, -32602, &message),
        };
        let profile = match profile_segments(arguments) {
            Ok(profile) => profile,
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
        let shapes = match flatten_rectangles(&layout) {
            Ok(shapes) => shapes,
            Err(error) => return error_response(id, -32001, &error.0),
        };

        // A mission profile carries its own temperature per segment, so the
        // thermal solve only runs for a plain stress point.
        let thermal_result = if profile.is_empty() && temperature_argument.is_none() {
            match layout_temperature(&layout, &shapes, thermal::DEFAULT_POWER_DENSITY_W_PER_UM2) {
                Ok(result) => Some(result),
                Err(message) => return error_response(id, -32001, &message),
            }
        } else {
            None
        };
        let temperature = temperature_argument
            .or_else(|| thermal_result.as_ref().map(|result| result.max_temperature))
            .unwrap_or(emir::DEFAULT_TEMPERATURE_K);

        // The layout model carries no layer roles: every drawn layer is a
        // conductor with the documented default sheet resistance.
        let mut sheet = BTreeMap::new();
        for shape in &shapes {
            sheet.insert(
                (shape.layer, shape.datatype),
                emir::DEFAULT_SHEET_RESISTANCE_OHM_PER_SQUARE,
            );
        }
        if sheet.is_empty() {
            return error_response(id, -32001, &format!("layout '{layout_name}' has no shapes"));
        }
        let stack = EmirStack {
            sheet_resistance_ohm_per_square: sheet,
            metal_thickness_m: emir::DEFAULT_METAL_THICKNESS_M,
            current_density_limit_a_per_m2: emir::DEFAULT_CURRENT_DENSITY_LIMIT_A_PER_UM2 * 1e12,
            supply_voltage_v: supply_voltage,
            temperature_k: temperature,
            black_n: 2.0,
            black_activation_ev: 0.7,
            black_coefficient: 1.0,
        };
        let network = match extract_emir_network(&layout, &stack) {
            Ok(network) => network,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let nets = network.net_names();
        if nets.is_empty() {
            return error_response(id, -32001, "layout has no extracted nets");
        }
        let mut stresses = Vec::new();
        for net in &nets {
            let nodes = network.nodes_of(net);
            if nodes.is_empty() {
                continue;
            }
            let anchors = [EmirAnchor {
                node: nodes[0],
                voltage_v: supply_voltage,
            }];
            let injections = match nodes.last() {
                Some(last) if nodes.len() > 1 => vec![EmirInjection {
                    node: *last,
                    current_a: emir::DEFAULT_LOAD_CURRENT_A,
                }],
                _ => Vec::new(),
            };
            let solved = match solve_emir(
                &network,
                &stack,
                net,
                &anchors,
                &injections,
                &EmirOptions::default(),
            ) {
                Ok(solved) => solved,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let mapped = match &thermal_result {
                Some(thermal_result) => from_thermal_and_emir(thermal_result, &solved),
                None => match from_emir(&solved, temperature) {
                    Ok(mapped) => mapped,
                    Err(error) => return error_response(id, -32001, &error.0),
                },
            };
            stresses.extend(mapped);
        }
        if stresses.is_empty() {
            return error_response(id, -32001, "layout yields no stress devices");
        }
        if stresses.len() > MAX_STRESS_DEVICES {
            return error_response(
                id,
                -32001,
                &format!(
                    "layout yields {} stress devices; the cap is {MAX_STRESS_DEVICES}",
                    stresses.len()
                ),
            );
        }

        let solver = ReliabilitySolver::default();
        let params = ReliabilityParameters {
            temperature_k: temperature,
            vgs_v: supply_voltage,
            vds_v: supply_voltage,
            stress_time_s,
            device_width_m: 1e-6,
            vth_limit_mv,
        };
        let mut reports: Vec<DeviceReport> = Vec::with_capacity(stresses.len());
        for stress in &stresses {
            let outcome = if profile.is_empty() {
                solver.degrade(stress, stress_time_s, vth_limit_mv)
            } else {
                solver.integrate_profile_for_device(&profile, stress, &params)
            };
            match outcome {
                Ok(report) => reports.push(report),
                Err(error) => return error_response(id, -32001, &error.0),
            }
        }
        let max_temperature = if profile.is_empty() {
            stresses
                .iter()
                .map(|stress| stress.temperature_k)
                .fold(f64::NEG_INFINITY, f64::max)
        } else {
            profile
                .iter()
                .map(|segment| segment.1)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let result = ReliabilityResult::from_reports(reports, max_temperature);

        // Bounded summary: sampled devices, worst values over all devices.
        let device_entries = sample_indices(result.devices.len(), MAX_DEVICES)
            .into_iter()
            .map(|index| {
                let device = &result.devices[index];
                format!(
                    "{{\"name\":{},\"deltaVthHciMv\":{},\"deltaVthBtiMv\":{},\
\"deltaVthTotalMv\":{},\"lifetimeS\":{}}}",
                    json_string(&device.name),
                    number(device.delta_vth_hci_mv),
                    number(device.delta_vth_bti_mv),
                    number(device.delta_vth_total_mv),
                    number(device.lifetime_s)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let hci_total: f64 = result
            .devices
            .iter()
            .map(|device| device.delta_vth_hci_mv)
            .sum();
        let bti_total: f64 = result
            .devices
            .iter()
            .map(|device| device.delta_vth_bti_mv)
            .sum();
        let total = hci_total + bti_total;
        let (hci_fraction, bti_fraction) = if total > 0.0 {
            (hci_total / total, bti_total / total)
        } else {
            (0.0, 0.0)
        };
        let worst_delta = result
            .devices
            .iter()
            .map(|device| device.delta_vth_total_mv)
            .fold(f64::NEG_INFINITY, f64::max)
            .max(0.0);

        let mut persisted = None;
        if persist {
            let mut parameters = format!(
                "temperature={temperature:?};supply={supply_voltage:?};\
                 stress={stress_time_s:?};limit={vth_limit_mv:?};"
            );
            for (time_s, temperature_k, vgs_v, vds_v) in &profile {
                parameters.push_str(&format!(
                    "profile={time_s:?}/{temperature_k:?}/{vgs_v:?}/{vds_v:?};"
                ));
            }
            let run_id = run_identity(&layout_name, &layout_bytes, &parameters);
            let directory = reliability_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Err(error) = std::fs::write(directory.join(RESULT_FILE), result.to_json()) {
                return error_response(id, -32001, &error.to_string());
            }
            persisted = Some(run_id);
        }

        let mut body = format!(
            "{{\"devices\":[{device_entries}],\"worstDeltaVthMv\":{},\"worstLifetimeS\":{},\
\"hciFraction\":{},\"btiFraction\":{},\"maxTemperatureK\":{},\"converged\":true",
            number(worst_delta),
            number(result.worst_lifetime_s),
            number(hci_fraction),
            number(bti_fraction),
            number(result.max_temperature_k)
        );
        if let Some(run) = &persisted {
            body.push_str(&format!(",\"persistedRun\":{}", json_string(run)));
        }
        body.push('}');
        tool_result(id, &body)
    }
}
