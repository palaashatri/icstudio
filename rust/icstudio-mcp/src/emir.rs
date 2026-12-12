//! `emir.solve`: bounded EM/IR summary of a stored layout.
//!
//! The stored layout is flattened to its bounding rectangles and every shape
//! becomes a conductor of the resistive network (the layout model has no
//! layer roles, so every layer uses [`DEFAULT_SHEET_RESISTANCE_OHM_PER_SQUARE`]).
//! Touching shapes of the same layer/datatype form one net, named `N$<id>`;
//! `supplyNet` selects the net to solve (the first net by default), its first
//! node is the ideal supply pad, and `loadCurrentA` is drawn at its last node.
//!
//! The summary is bounded like every other MCP response: at most
//! [`MAX_SUMMARY_NODES`] sampled nodes and [`MAX_VIOLATED_BRANCHES`] violated
//! branches, worst first. With `persist` the full result JSON is written under
//! `<activeProject>/.icstudio/emir/<runId>/result.json`; the run id is
//! `<layout>-emir-<8 hex>` over the stored layout bytes and the inputs, so
//! repeated calls are deterministic.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icstudio_pex::{
    Branch, EmirAnchor, EmirInjection, EmirOptions, EmirStack, extract_emir_network,
    flatten_rectangles, solve_emir,
};
use icstudio_platform::json::JsonValue;
use icstudio_project::LayoutStore;
use icstudio_spice::significant;

use crate::results::sample_indices;
use crate::tools::{optional_bool, optional_number, optional_string, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum node entries in one bounded summary.
pub(crate) const MAX_SUMMARY_NODES: usize = 64;
/// Maximum violated branch entries in one bounded summary.
pub(crate) const MAX_VIOLATED_BRANCHES: usize = 32;
/// File name of a persisted full result.
pub(crate) const RESULT_FILE: &str = "result.json";
/// Default supply pad voltage in volts.
pub(crate) const DEFAULT_SUPPLY_VOLTAGE_V: f64 = 1.8;
/// Default load current in amperes (1 mA).
pub(crate) const DEFAULT_LOAD_CURRENT_A: f64 = 1e-3;
/// Default electromigration limit in A per square micrometre (1e10 A/m2).
pub(crate) const DEFAULT_CURRENT_DENSITY_LIMIT_A_PER_UM2: f64 = 0.01;
/// Default operating temperature in kelvin.
pub(crate) const DEFAULT_TEMPERATURE_K: f64 = 300.15;
/// Default sheet resistance of every conductor layer in ohms per square.
pub(crate) const DEFAULT_SHEET_RESISTANCE_OHM_PER_SQUARE: f64 = 0.1;
/// Default conductor thickness in metres (0.5 um).
pub(crate) const DEFAULT_METAL_THICKNESS_M: f64 = 0.5e-6;

/// EM/IR result directory of a project root.
pub(crate) fn emir_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("emir")
}

/// Deterministic run id: `<layout>-emir-<8 hex FNV of layout bytes and inputs>`.
pub(crate) fn run_identity(layout: &str, layout_bytes: &[u8], parameters: &str) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + parameters.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(parameters.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-emir-{}", &digest[..8])
}

/// Six-significant-digit JSON number; non-finite values render as `null`.
fn number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

impl McpServer {
    /// `emir.solve`: static IR drop and electromigration summary over a stored
    /// layout, optionally persisting the full result.
    pub(crate) fn emir_solve_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let requested_net = match optional_string(arguments, "supplyNet") {
            Ok(net) => net,
            Err(message) => return error_response(id, -32602, &message),
        };
        let supply_voltage =
            match optional_number(arguments, "supplyVoltage", DEFAULT_SUPPLY_VOLTAGE_V) {
                Ok(value) => value,
                Err(message) => return error_response(id, -32602, &message),
            };
        if !supply_voltage.is_finite() || supply_voltage < 0.0 {
            return error_response(
                id,
                -32602,
                "supplyVoltage must be a finite non-negative number",
            );
        }
        let load_current = match optional_number(arguments, "loadCurrentA", DEFAULT_LOAD_CURRENT_A)
        {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !load_current.is_finite() || load_current < 0.0 {
            return error_response(
                id,
                -32602,
                "loadCurrentA must be a finite non-negative number",
            );
        }
        let limit_per_um2 = match optional_number(
            arguments,
            "currentDensityLimitAPerUm2",
            DEFAULT_CURRENT_DENSITY_LIMIT_A_PER_UM2,
        ) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !limit_per_um2.is_finite() || limit_per_um2 <= 0.0 {
            return error_response(
                id,
                -32602,
                "currentDensityLimitAPerUm2 must be a finite positive number",
            );
        }
        let temperature = match optional_number(arguments, "temperatureK", DEFAULT_TEMPERATURE_K) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !temperature.is_finite() || temperature <= 0.0 {
            return error_response(id, -32602, "temperatureK must be a finite positive number");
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
        let shapes = match flatten_rectangles(&layout) {
            Ok(shapes) => shapes,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // The layout model carries no layer roles: every drawn layer is a
        // conductor with the documented default sheet resistance.
        let mut sheet = BTreeMap::new();
        for shape in &shapes {
            sheet.insert(
                (shape.layer, shape.datatype),
                DEFAULT_SHEET_RESISTANCE_OHM_PER_SQUARE,
            );
        }
        if sheet.is_empty() {
            return error_response(id, -32001, &format!("layout '{layout_name}' has no shapes"));
        }
        let stack = EmirStack {
            sheet_resistance_ohm_per_square: sheet,
            metal_thickness_m: DEFAULT_METAL_THICKNESS_M,
            current_density_limit_a_per_m2: limit_per_um2 * 1e12,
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
        let net = match requested_net {
            Some(name) => {
                if !nets.contains(&name) {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "supplyNet '{name}' names no extracted net (available: {})",
                            nets.join(", ")
                        ),
                    );
                }
                name
            }
            None => match nets.first() {
                Some(name) => name.clone(),
                None => return error_response(id, -32001, "layout has no extracted nets"),
            },
        };
        let net_nodes = network.nodes_of(&net);
        let anchors = [EmirAnchor {
            node: net_nodes[0],
            voltage_v: supply_voltage,
        }];
        let injections = [EmirInjection {
            node: *net_nodes.last().expect("non-empty net"),
            current_a: load_current,
        }];
        let result = match solve_emir(
            &network,
            &stack,
            &net,
            &anchors,
            &injections,
            &EmirOptions::default(),
        ) {
            Ok(result) => result,
            Err(error) => return error_response(id, -32001, &error.0),
        };

        // Violated branches worst first, capped.
        let mut violated: Vec<&Branch> = result
            .branches
            .iter()
            .filter(|branch| branch.violates_em_limit())
            .collect();
        violated.sort_by(|a, b| {
            b.em_ratio
                .total_cmp(&a.em_ratio)
                .then_with(|| (a.from, a.to).cmp(&(b.from, b.to)))
        });
        let violated_entries = violated
            .iter()
            .take(MAX_VIOLATED_BRANCHES)
            .map(|branch| {
                format!(
                    "{{\"from\":{},\"to\":{},\"currentA\":{},\"currentDensityAPerM2\":{},\
\"emRatio\":{}}}",
                    branch.from,
                    branch.to,
                    number(branch.current_a),
                    number(branch.current_density_a_per_m2),
                    number(branch.em_ratio)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let node_entries = sample_indices(result.nodes.len(), MAX_SUMMARY_NODES)
            .into_iter()
            .map(|index| {
                let node = &result.nodes[index];
                format!(
                    "{{\"x\":{},\"y\":{},\"voltage\":{},\"irDrop\":{}}}",
                    node.x,
                    node.y,
                    number(node.voltage),
                    number(node.ir_drop)
                )
            })
            .collect::<Vec<_>>()
            .join(",");

        let full = result.to_json();
        let mut persisted = None;
        if persist {
            let parameters = format!(
                "net={net};supplyVoltage={supply_voltage:?};load={load_current:?};\
limit={limit_per_um2:?};temperature={temperature:?};"
            );
            let run_id = run_identity(&layout_name, &layout_bytes, &parameters);
            let directory = emir_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Err(error) = std::fs::write(directory.join(RESULT_FILE), &full) {
                return error_response(id, -32001, &error.to_string());
            }
            persisted = Some(run_id);
        }

        let mut body = format!(
            "{{\"net\":{},\"maxIrDrop\":{},\"worstEmRatio\":{},\"violatedBranches\":[{}],\
\"nodes\":[{}],\"powerDissipated\":{},\"converged\":true,\"residual\":{}",
            crate::tools::json_string(&result.net),
            number(result.max_ir_drop_v),
            number(result.worst_em_ratio),
            violated_entries,
            node_entries,
            number(result.power_dissipated_w),
            number(result.residual)
        );
        if let Some(run) = &persisted {
            body.push_str(&format!(
                ",\"persistedRun\":\"{}\"",
                icstudio_platform::json::escape(run)
            ));
        }
        body.push('}');
        tool_result(id, &body)
    }
}
