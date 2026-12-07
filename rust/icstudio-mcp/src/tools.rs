//! M2 write-surface tools: durable schematic inspection, semantic patches,
//! and native SPICE simulation.
//!
//! Every response is bounded: lists are capped at [`MAX_ENTRIES`] entries and
//! voltages are rendered with six significant digits.

use std::collections::BTreeMap;

use icstudio_netlist::Netlist;
use icstudio_platform::json::{JsonValue, Members, escape};
use icstudio_schematic::{
    Instance, Master, PatchOp, Schematic, SchematicPatch, SchematicStore, netlist,
};
use icstudio_spice::{
    Analysis, SimulationErrorKind, SimulationRequest, device_model_package, device_package,
    run_simulation, schematic_library,
};

use crate::{McpServer, error_response, success};

/// Maximum number of ports, instances, parameters, or nodes in one response.
const MAX_ENTRIES: usize = 64;
/// Maximum number of flattened instances in a dry-run netlist summary.
const MAX_SUMMARY_INSTANCES: usize = 32;

impl McpServer {
    pub(crate) fn schematic_inspect_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match SchematicStore::open(active, &name) {
            Ok(schematic) => tool_result(id, &schematic_summary(&schematic)),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    pub(crate) fn schematic_patch_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match required_u64(arguments, "expectedRevision") {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let dry_run = match optional_bool(arguments, "dryRun") {
            Ok(dry_run) => dry_run,
            Err(message) => return error_response(id, -32602, &message),
        };
        let patch = match patch_operations(arguments) {
            Ok(patch) => patch,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let schematic = match SchematicStore::open(active, &name) {
            Ok(schematic) => schematic,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let patched = match patch.apply(&schematic) {
            Ok(patched) => patched,
            Err(error) => return error_response(id, -32602, &error.0),
        };
        // A dry run previews the patch against the current revision. The
        // expected revision is enforced only on commit, by the store.
        if dry_run {
            let library = match schematic_library(active) {
                Ok(library) => library,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let flattened = match netlist(&patched, &library) {
                Ok(flattened) => flattened,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            return tool_result(
                id,
                &format!(
                    "{{\"dryRun\":true,\"describe\":{},\"revision\":{},\"nextRevision\":{},\"netlist\":{}}}",
                    json_string(&patch.describe()),
                    schematic.revision(),
                    schematic.revision() + 1,
                    netlist_summary(&flattened)
                ),
            );
        }
        match SchematicStore::save(active, expected_revision, &patched) {
            Ok(saved) => tool_result(
                id,
                &format!(
                    "{{\"dryRun\":false,\"describe\":{},\"revision\":{}}}",
                    json_string(&patch.describe()),
                    saved.revision()
                ),
            ),
            Err(error) if error.0.starts_with("revision conflict") => {
                error_response(id, -32004, &error.0)
            }
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    pub(crate) fn simulate_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = match required_string(arguments, "analysis") {
            Ok(analysis) => analysis,
            Err(message) => return error_response(id, -32602, &message),
        };
        let package_name = match optional_string(arguments, "package") {
            Ok(Some(package)) => package,
            Ok(None) => "sky130_style".to_string(),
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(_) = device_package(&package_name) else {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown device package '{package_name}'; expected 'sky130_style' or 'gf180_style'"
                ),
            );
        };
        let model_package_name = match optional_string(arguments, "modelPackage") {
            Ok(Some(package)) => package,
            Ok(None) => "open_demo_level1".to_string(),
            Err(message) => return error_response(id, -32602, &message),
        };
        if device_model_package(&model_package_name).is_none() {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        }
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = match analysis.as_str() {
            "op" => Analysis::Op,
            "dc" => {
                let source = match required_string(arguments, "source") {
                    Ok(source) => source,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let start = match required_number(arguments, "start") {
                    Ok(start) => start,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let stop = match required_number(arguments, "stop") {
                    Ok(stop) => stop,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let step = match required_number(arguments, "step") {
                    Ok(step) => step,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Dc {
                    source,
                    start,
                    stop,
                    step,
                }
            }
            other => {
                return error_response(
                    id,
                    -32602,
                    &format!("unsupported analysis '{other}'; expected 'op' or 'dc'"),
                );
            }
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let request = SimulationRequest {
            schematic_name: name,
            analysis,
            device_package: package_name,
            model_package: model_package_name,
            persist,
        };
        match run_simulation(active, &request) {
            Ok(summary) => tool_result(id, &summary.to_json()),
            Err(error) => error_response(
                id,
                match error.kind() {
                    SimulationErrorKind::Request => -32602,
                    SimulationErrorKind::Runtime => -32001,
                },
                error.message(),
            ),
        }
    }
}

fn schematic_summary(schematic: &Schematic) -> String {
    let instances = schematic
        .instances()
        .values()
        .take(MAX_ENTRIES)
        .map(instance_json)
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"revision\":{},\"ports\":{},\"instances\":[{}],\"parameters\":{}}}",
        json_string(schematic.name()),
        schematic.revision(),
        json_array(
            schematic
                .ports()
                .iter()
                .take(MAX_ENTRIES)
                .map(|port| json_string(port))
        ),
        instances.join(","),
        parameters_json(schematic.parameters())
    )
}

fn instance_json(instance: &Instance) -> String {
    format!(
        "{{\"name\":{},\"master\":{},\"terminals\":{},\"modelOrValue\":{},\"parameters\":{}}}",
        json_string(instance.name()),
        json_string(&instance.master().text()),
        json_array(
            instance
                .terminals()
                .iter()
                .take(MAX_ENTRIES)
                .map(|terminal| json_string(terminal))
        ),
        json_string(instance.model_or_value()),
        parameters_json(instance.parameters())
    )
}

fn parameters_json(parameters: &BTreeMap<String, String>) -> String {
    let members = parameters
        .iter()
        .take(MAX_ENTRIES)
        .map(|(name, value)| format!("{}:{}", json_string(name), json_string(value)))
        .collect::<Vec<_>>();
    format!("{{{}}}", members.join(","))
}

/// Bounded structural summary of a flattened netlist.
fn netlist_summary(netlist: &Netlist) -> String {
    let mut remaining = MAX_SUMMARY_INSTANCES;
    let mut truncated = false;
    let mut circuits = Vec::new();
    for circuit in netlist.circuits().values() {
        let mut instances = Vec::new();
        for instance in circuit.instances().values() {
            if remaining == 0 {
                truncated = true;
                break;
            }
            remaining -= 1;
            instances.push(format!(
                "{{\"name\":{},\"kind\":{}}}",
                json_string(&instance.name),
                json_string(instance.kind.canonical_name())
            ));
        }
        if instances.len() < circuit.instances().len() {
            truncated = true;
        }
        circuits.push(format!(
            "{{\"name\":{},\"ports\":{},\"instances\":[{}]}}",
            json_string(circuit.name()),
            json_array(circuit.ports().iter().map(|port| json_string(port))),
            instances.join(",")
        ));
    }
    format!(
        "{{\"top\":{},\"truncated\":{truncated},\"circuits\":[{}]}}",
        json_string(netlist.top()),
        circuits.join(",")
    )
}

pub(crate) fn tool_result(id: &str, structured: &str) -> String {
    success(
        id,
        &format!(
            "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"structuredContent\":{structured},\"isError\":false}}",
            escape(structured)
        ),
    )
}

pub(crate) fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

pub(crate) fn json_array(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// Reads the optional `arguments` object of a `tools/call`, defaulting to `{}`.
pub(crate) fn tool_arguments(params: &Members) -> Result<JsonValue, String> {
    match params.get("arguments") {
        Some(member) => match &member.value {
            value @ JsonValue::Object(_) => Ok(value.clone()),
            _ => Err("JSON value is not an object".to_string()),
        },
        None => Ok(JsonValue::Object(Default::default())),
    }
}

pub(crate) fn required_string(object: &JsonValue, key: &str) -> Result<String, String> {
    match object.get(key) {
        Some(value) => value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "JSON value is not a string".to_string()),
        None => Err(format!("missing JSON string field '{key}'")),
    }
}

pub(crate) fn optional_string(object: &JsonValue, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| "JSON value is not a string".to_string()),
        None => Ok(None),
    }
}

pub(crate) fn required_u64(object: &JsonValue, key: &str) -> Result<u64, String> {
    match object.get(key) {
        Some(value) => match value.as_i64() {
            Some(number) if number >= 0 => Ok(number as u64),
            Some(_) => Err(format!("field '{key}' must be a non-negative integer")),
            None => Err("JSON value is not an integer".to_string()),
        },
        None => Err(format!("missing JSON integer field '{key}'")),
    }
}

fn required_number(object: &JsonValue, key: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => value
            .as_f64()
            .ok_or_else(|| "JSON value is not a number".to_string()),
        None => Err(format!("missing JSON number field '{key}'")),
    }
}

pub(crate) fn optional_bool(object: &JsonValue, key: &str) -> Result<bool, String> {
    match object.get(key) {
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(_) => Err("JSON value is not a boolean".to_string()),
        None => Ok(false),
    }
}

fn string_array(object: &JsonValue, key: &str) -> Result<Vec<String>, String> {
    let member = object
        .get(key)
        .ok_or_else(|| format!("missing JSON array field '{key}'"))?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| "JSON value is not a string".to_string())
        })
        .collect()
}

fn optional_string_map(object: &JsonValue, key: &str) -> Result<BTreeMap<String, String>, String> {
    let Some(member) = object.get(key) else {
        return Ok(BTreeMap::new());
    };
    let JsonValue::Object(members) = member else {
        return Err("JSON value is not an object".to_string());
    };
    let mut map = BTreeMap::new();
    for (name, value) in members.iter() {
        let value = value
            .as_str()
            .ok_or_else(|| "JSON value is not a string".to_string())?;
        map.insert(name.to_string(), value.to_string());
    }
    Ok(map)
}

pub(crate) fn reject_unknown_fields(
    object: &JsonValue,
    allowed: &[&str],
    context: &str,
) -> Result<(), String> {
    let JsonValue::Object(members) = object else {
        return Err(format!("{context} is not an object"));
    };
    for (key, _) in members.iter() {
        if !allowed.contains(&key) {
            return Err(format!("{context}: unsupported field '{key}'"));
        }
    }
    Ok(())
}

fn patch_operations(arguments: &JsonValue) -> Result<SchematicPatch, String> {
    let member = arguments
        .get("operations")
        .ok_or_else(|| "missing JSON array field 'operations'".to_string())?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    let mut operations = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        operations.push(operation(item, index)?);
    }
    Ok(SchematicPatch::new(operations))
}

fn operation(json: &JsonValue, index: usize) -> Result<PatchOp, String> {
    let context = format!("operation {index}");
    let op = required_string(json, "op")?;
    let result = match op.as_str() {
        "add_instance" => {
            reject_unknown_fields(
                json,
                &[
                    "op",
                    "name",
                    "master",
                    "terminals",
                    "modelOrValue",
                    "parameters",
                ],
                &context,
            )?;
            let name = required_string(json, "name")?;
            let master =
                Master::parse(&required_string(json, "master")?).map_err(|error| error.0)?;
            let terminals = string_array(json, "terminals")?;
            let model_or_value = optional_string(json, "modelOrValue")?;
            let parameters = optional_string_map(json, "parameters")?;
            PatchOp::add_instance(name, master, terminals, model_or_value, parameters)
                .map_err(|error| error.0)
        }
        "remove_instance" => {
            reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_instance(required_string(json, "name")?).map_err(|error| error.0)
        }
        "add_port" => {
            reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::add_port(required_string(json, "name")?).map_err(|error| error.0)
        }
        "remove_port" => {
            reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_port(required_string(json, "name")?).map_err(|error| error.0)
        }
        "set_parameter" => {
            reject_unknown_fields(json, &["op", "name", "value"], &context)?;
            PatchOp::set_parameter(
                required_string(json, "name")?,
                required_string(json, "value")?,
            )
            .map_err(|error| error.0)
        }
        "remove_parameter" => {
            reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_parameter(required_string(json, "name")?).map_err(|error| error.0)
        }
        "set_instance_parameter" => {
            reject_unknown_fields(json, &["op", "instance", "name", "value"], &context)?;
            PatchOp::set_instance_parameter(
                required_string(json, "instance")?,
                required_string(json, "name")?,
                required_string(json, "value")?,
            )
            .map_err(|error| error.0)
        }
        other => return Err(format!("{context}: unknown operation '{other}'")),
    };
    result.map_err(|message| format!("{context}: {message}"))
}
