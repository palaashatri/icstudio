//! M2 write-surface tools: durable schematic inspection, semantic patches,
//! and native SPICE simulation.
//!
//! Every response is bounded: lists are capped at [`MAX_ENTRIES`] entries and
//! voltages are rendered with six significant digits.

use std::collections::BTreeMap;
use std::path::Path;

use icstudio_command::TransactionalProjectService;
use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_netlist::{DeviceKind, Netlist};
use icstudio_pdk::{DevicePackage, PrimitiveDeviceKind};
use icstudio_platform::json::{JsonValue, Members, escape};
use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal};
use icstudio_schematic::{
    Instance, Master, PatchOp, Schematic, SchematicPatch, SchematicStore, netlist,
};
use icstudio_spice::{
    Circuit, Element, MosfetModel, from_netlist, from_netlist_with_model_package,
};

use crate::results::{results_root, run_identity};
use crate::{McpServer, error_response, success};

/// Maximum number of ports, instances, parameters, or nodes in one response.
const MAX_ENTRIES: usize = 64;
/// Maximum number of flattened instances in a dry-run netlist summary.
const MAX_SUMMARY_INSTANCES: usize = 32;
/// Significant digits for every reported voltage.
const VOLTAGE_DIGITS: usize = 6;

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
        let Some(package) = device_package(&package_name) else {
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
        let Some(model_package) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        match analysis.as_str() {
            "op" => self.simulate_operating_point(id, &name, &package, &model_package, persist),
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
                self.simulate_dc(
                    id,
                    &name,
                    &source,
                    start,
                    stop,
                    step,
                    &package,
                    &model_package,
                    persist,
                )
            }
            other => error_response(
                id,
                -32602,
                &format!("unsupported analysis '{other}'; expected 'op' or 'dc'"),
            ),
        }
    }

    fn simulate_operating_point(
        &self,
        id: &str,
        name: &str,
        package: &DevicePackage,
        model_package: &DeviceModelPackage,
        persist: bool,
    ) -> String {
        let (circuit, canonical) = match self.simulation_input(name, package, model_package) {
            Ok(input) => input,
            Err((code, message)) => return error_response(id, code, &message),
        };
        let solution = match circuit.operating_point() {
            Ok(solution) => solution,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let mut voltages = Vec::with_capacity(circuit.node_names().len());
        for node in circuit.node_names() {
            match solution.voltage(node) {
                Ok(voltage) => voltages.push((node.clone(), voltage)),
                Err(error) => return error_response(id, -32001, &error.0),
            }
        }
        let mut entries = Vec::new();
        for (node, voltage) in voltages.iter().take(MAX_ENTRIES) {
            let text = match significant(*voltage, VOLTAGE_DIGITS) {
                Ok(text) => text,
                Err(message) => return error_response(id, -32001, &message),
            };
            entries.push(format!(
                "{{\"node\":{},\"voltage\":{text}}}",
                json_string(node)
            ));
        }
        let mut persisted = None;
        if persist {
            // One sample per node; the operating point has no sweep axis.
            let signals = voltages
                .iter()
                .skip(1)
                .map(|(node, voltage)| Signal {
                    name: node.clone(),
                    unit: "V".to_string(),
                    axis: vec![0.0],
                    values: vec![*voltage],
                })
                .collect();
            match self.persist_result(name, "op", &canonical, signals) {
                Ok(run) => persisted = Some(run),
                Err((code, message)) => return error_response(id, code, &message),
            }
        }
        tool_result(
            id,
            &format!(
                "{{\"analysis\":\"op\",\"nodeVoltages\":[{}]{}}}",
                entries.join(","),
                persisted_field(persisted)
            ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn simulate_dc(
        &self,
        id: &str,
        name: &str,
        source: &str,
        start: f64,
        stop: f64,
        step: f64,
        package: &DevicePackage,
        model_package: &DeviceModelPackage,
        persist: bool,
    ) -> String {
        let (circuit, canonical) = match self.simulation_input(name, package, model_package) {
            Ok(input) => input,
            Err((code, message)) => return error_response(id, code, &message),
        };
        let Some(node) = swept_node(&circuit, source) else {
            return error_response(
                id,
                -32001,
                &format!("unknown independent source '{source}'"),
            );
        };
        let sweeps = match circuit.dc_sweep(source, start, stop, step) {
            Ok(sweeps) => sweeps,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let mut values = Vec::with_capacity(sweeps.len());
        for (_, solution) in &sweeps {
            match solution.voltage(&node) {
                Ok(value) => values.push(value),
                Err(error) => return error_response(id, -32001, &error.0),
            }
        }
        let minimum = values.iter().copied().fold(f64::INFINITY, f64::min);
        let maximum = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let final_value = *values.last().expect("a DC sweep has at least one point");
        let mut texts = Vec::with_capacity(3);
        for value in [minimum, maximum, final_value] {
            match significant(value, VOLTAGE_DIGITS) {
                Ok(text) => texts.push(text),
                Err(message) => return error_response(id, -32001, &message),
            }
        }
        let mut persisted = None;
        if persist {
            // Every non-ground node becomes a signal over the swept source axis.
            let axis: Vec<f64> = sweeps.iter().map(|(value, _)| *value).collect();
            let mut signals = Vec::new();
            for node in circuit.node_names().iter().skip(1) {
                let values = sweeps
                    .iter()
                    .map(|(_, solution)| solution.voltage(node).unwrap_or(0.0))
                    .collect();
                signals.push(Signal {
                    name: node.clone(),
                    unit: "V".to_string(),
                    axis: axis.clone(),
                    values,
                });
            }
            match self.persist_result(name, "dc", &canonical, signals) {
                Ok(run) => persisted = Some(run),
                Err((code, message)) => return error_response(id, code, &message),
            }
        }
        tool_result(
            id,
            &format!(
                "{{\"analysis\":\"dc\",\"points\":{},\"source\":{},\"output\":{{\"min\":{},\"max\":{},\"final\":{}}}{}}}",
                sweeps.len(),
                json_string(source),
                texts[0],
                texts[1],
                texts[2],
                persisted_field(persisted)
            ),
        )
    }

    /// Netlists the named schematic against every stored schematic, binds
    /// MOSFET models through the selected structural device package and the
    /// selected compact-model package, and returns the circuit plus the run
    /// input text (canonical netlist and model package) used as the input hash.
    fn simulation_input(
        &self,
        name: &str,
        package: &DevicePackage,
        model_package: &DeviceModelPackage,
    ) -> Result<(Circuit, String), (i32, String)> {
        let Some(active) = &self.active_project else {
            return Err((
                -32003,
                "ICSTUDIO_ACTIVE_PROJECT is not configured".to_string(),
            ));
        };
        let top = SchematicStore::open(active, name).map_err(|error| (-32001, error.0))?;
        let library = schematic_library(active).map_err(|error| (-32001, error.0))?;
        let flattened = netlist(&top, &library).map_err(|error| (-32001, error.0))?;
        let canonical = icstudio_netlist::SpiceWriter::canonical_text(&flattened)
            .map_err(|error| (-32001, error.0))?;
        let top_circuit = flattened
            .circuits()
            .get(flattened.top())
            .ok_or_else(|| (-32001, "netlist top circuit is missing".to_string()))?;
        // The structural PDK package still decides which device names exist;
        // the model package supplies the electrical cards.
        let mut level1_models = BTreeMap::new();
        let mut all_level1 = true;
        for instance in top_circuit.instances().values() {
            if instance.kind != DeviceKind::Mosfet {
                continue;
            }
            if mosfet_model(package, &instance.model_or_value).is_none() {
                return Err((
                    -32001,
                    format!(
                        "unknown MOSFET model '{}' in package '{}'",
                        instance.model_or_value,
                        package.name()
                    ),
                ));
            }
            match model_package.device(&instance.model_or_value) {
                Some(DeviceModel::Level1(card)) => {
                    level1_models.insert(instance.model_or_value.clone(), *card);
                }
                Some(DeviceModel::Bsim4(_)) => all_level1 = false,
                None => {
                    return Err((
                        -32001,
                        format!(
                            "unknown MOSFET model '{}' in model package '{}'",
                            instance.model_or_value, model_package.name
                        ),
                    ));
                }
            }
        }
        let circuit = if all_level1 {
            from_netlist(&flattened, &level1_models, &BTreeMap::new())
        } else {
            from_netlist_with_model_package(&flattened, model_package)
        }
        .map_err(|error| (-32001, error.0))?;
        // The model package changes the electrical result, so it is part of
        // the run identity together with the canonical netlist.
        let run_input = format!("{canonical}model-package: {}\n", model_package.name);
        Ok((circuit, run_input))
    }

    /// Saves one exact result set under the active project and returns its run id.
    ///
    /// The manifest records the active project snapshot's id and revision, the
    /// analysis, the run-input hash (canonical netlist plus model package), and
    /// the reference solver identity; the run id is
    /// `<schematic>-<analysis>-<input hash>`.
    fn persist_result(
        &self,
        schematic: &str,
        analysis: &str,
        run_input: &str,
        signals: Vec<Signal>,
    ) -> Result<String, (i32, String)> {
        let Some(active) = &self.active_project else {
            return Err((
                -32003,
                "ICSTUDIO_ACTIVE_PROJECT is not configured".to_string(),
            ));
        };
        let service = TransactionalProjectService::open(active)
            .map_err(|error| (-32001, error.to_string()))?;
        let snapshot = service.snapshot();
        let (run_id, input_hash) = run_identity(schematic, analysis, run_input);
        let manifest = RunManifest {
            run_id: run_id.clone(),
            project_id: snapshot.project_id.to_hex(),
            project_revision: snapshot.revision.0,
            analysis: analysis.to_string(),
            input_hash,
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        let stored =
            ResultSet::new(manifest, signals).map_err(|error| (-32001, error.to_string()))?;
        let directory = results_root(active).join(&run_id);
        ResultStore::save(&directory, &stored).map_err(|error| (-32001, error.to_string()))?;
        Ok(run_id)
    }
}

/// Every stored schematic, keyed by name, as the netlister library.
pub(crate) fn schematic_library(
    root: &Path,
) -> Result<BTreeMap<String, Schematic>, icstudio_schematic::SchematicError> {
    let mut library = BTreeMap::new();
    for name in SchematicStore::list(root)? {
        let schematic = SchematicStore::open(root, &name)?;
        library.insert(name, schematic);
    }
    Ok(library)
}

/// The built-in device package selected by name.
fn device_package(name: &str) -> Option<DevicePackage> {
    match name {
        "sky130_style" => Some(DevicePackage::sky130_style()),
        "gf180_style" => Some(DevicePackage::gf180_style()),
        _ => None,
    }
}

/// The built-in compact device-model package selected by name.
fn device_model_package(name: &str) -> Option<DeviceModelPackage> {
    match name {
        "open_demo_level1" => Some(DeviceModelPackage::open_demo_level1()),
        "open_demo_bsim4" => Some(DeviceModelPackage::open_demo_bsim4()),
        _ => None,
    }
}

/// The native Level-1 model for a MOSFET device declared by `package`.
///
/// A name that is not a MOSFET device of the package has no model.
fn mosfet_model(package: &DevicePackage, name: &str) -> Option<MosfetModel> {
    match package.device(name)?.kind {
        PrimitiveDeviceKind::Nmos => Some(MosfetModel::nmos(0.4, 1e-3)),
        PrimitiveDeviceKind::Pmos => Some(MosfetModel::pmos(0.4, 2e-3)),
        PrimitiveDeviceKind::Resistor
        | PrimitiveDeviceKind::Capacitor
        | PrimitiveDeviceKind::Diode => None,
    }
}

/// The node whose voltage a DC sweep reports: the swept source's positive node.
fn swept_node(circuit: &Circuit, source: &str) -> Option<String> {
    for element in circuit.elements() {
        match element {
            Element::VoltageSource { name, positive, .. }
            | Element::CurrentSource { name, positive, .. }
                if name == source =>
            {
                return circuit.node_names().get(*positive).cloned();
            }
            _ => {}
        }
    }
    None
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

/// The optional `persistedRun` member appended to a simulation summary.
fn persisted_field(run: Option<String>) -> String {
    match run {
        Some(run) => format!(",\"persistedRun\":{}", json_string(&run)),
        None => String::new(),
    }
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

fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

fn json_array(items: impl IntoIterator<Item = String>) -> String {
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

fn required_u64(object: &JsonValue, key: &str) -> Result<u64, String> {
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

fn reject_unknown_fields(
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

/// Renders a finite voltage with `digits` significant digits.
fn significant(value: f64, digits: usize) -> Result<String, String> {
    if !value.is_finite() {
        return Err(format!("simulation produced a non-finite value {value}"));
    }
    if value == 0.0 {
        return Ok("0".to_string());
    }
    let exponent = value.abs().log10().floor() as i32;
    if exponent >= -4 && exponent < digits as i32 {
        let decimals = (digits as i32 - 1 - exponent).max(0) as usize;
        let mut text = format!("{value:.decimals$}");
        if text.contains('.') {
            while text.ends_with('0') {
                text.pop();
            }
            if text.ends_with('.') {
                text.pop();
            }
        }
        return Ok(text);
    }
    Ok(format!("{:.*e}", digits - 1, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltages_use_six_significant_digits() {
        assert_eq!(significant(0.0, 6).unwrap(), "0");
        assert_eq!(significant(-0.0, 6).unwrap(), "0");
        assert_eq!(significant(0.5, 6).unwrap(), "0.5");
        assert_eq!(significant(2.0, 6).unwrap(), "2");
        assert_eq!(significant(1.234_567_89, 6).unwrap(), "1.23457");
        assert_eq!(significant(1.0e-6, 6).unwrap(), "1.00000e-6");
        assert!(significant(f64::NAN, 6).is_err());
        assert!(significant(f64::INFINITY, 6).is_err());
    }

    #[test]
    fn supported_models_are_named() {
        let package = DevicePackage::sky130_style();
        assert!(mosfet_model(&package, "nmos").is_some());
        assert!(mosfet_model(&package, "pmos").is_some());
        // Non-MOSFET devices and unknown names have no MOSFET model.
        assert!(mosfet_model(&package, "res").is_none());
        assert!(mosfet_model(&package, "nope").is_none());
    }

    #[test]
    fn only_the_builtin_packages_are_selectable() {
        assert!(device_package("sky130_style").is_some());
        assert!(device_package("gf180_style").is_some());
        assert!(device_package("acme").is_none());
    }

    #[test]
    fn only_the_builtin_model_packages_are_selectable() {
        let level1 = device_model_package("open_demo_level1").unwrap();
        assert_eq!(level1.name, "open_demo_level1");
        assert!(!level1.qualified);
        let bsim4 = device_model_package("open_demo_bsim4").unwrap();
        assert_eq!(bsim4.name, "open_demo_bsim4");
        assert!(!bsim4.qualified);
        assert!(device_model_package("acme").is_none());
    }
}
