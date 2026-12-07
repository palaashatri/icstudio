//! Shared simulation workflow: one request, one run manifest, one summary.
//!
//! This module is the SDK entry point behind the CLI `simulate` command, the
//! MCP `simulate` tool, the workbench `Simulate` action, and any programmatic
//! caller. A [`SimulationRequest`] names a stored schematic, one analysis, the
//! structural device package, the compact-model package, and whether to
//! persist. [`run_simulation`] loads the schematic from the project store,
//! flattens it against every stored schematic, binds the model package, runs
//! the analysis, and derives the run identity from the canonical netlist, the
//! model package, and the analysis parameters. The same request therefore
//! produces the same [`RunManifest`] and the same bounded
//! [`SimulationSummary::to_json`] text on every surface.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_netlist::{DeviceKind, Netlist, SpiceWriter};
use icstudio_pdk::DevicePackage;
use icstudio_platform::evidence::fnv1a64;
use icstudio_platform::json::escape;
use icstudio_project::{ProjectStore, ProjectStoreError};
use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal};
use icstudio_schematic::{Schematic, SchematicError, SchematicStore, netlist};

use crate::{
    AccuracyMode, Circuit, MosfetModel, SimError, from_netlist, from_netlist_with_model_package,
};

/// Structural primitive-device package used when a request does not name one.
pub const DEFAULT_DEVICE_PACKAGE: &str = "sky130_style";
/// Compact device-model package used when a request does not name one.
pub const DEFAULT_MODEL_PACKAGE: &str = "open_demo_level1";
/// Solver recorded in every run manifest.
pub const SOLVER: &str = "icstudio-reference";
/// Solver version recorded in every run manifest.
pub const SOLVER_VERSION: &str = "0.1.0";
/// Maximum node voltages carried by one bounded summary.
pub const MAX_SUMMARY_NODES: usize = 64;
/// Significant digits for every voltage in a summary.
pub const VOLTAGE_DIGITS: usize = 6;
/// Project id used by a non-persisted run when no project snapshot exists.
pub const UNVERSIONED_PROJECT_ID: &str = "unversioned";

/// One analysis request.
#[derive(Debug, Clone, PartialEq)]
pub enum Analysis {
    /// DC operating point.
    Op,
    /// DC sweep of one independent source.
    Dc {
        /// Independent source instance name (flattened, e.g. `V_V1`).
        source: String,
        /// First swept value.
        start: f64,
        /// Last swept value.
        stop: f64,
        /// Sweep increment.
        step: f64,
    },
    /// Small-signal AC sweep, logarithmically spaced.
    Ac {
        /// First frequency in hertz.
        start_frequency: f64,
        /// Last frequency in hertz.
        stop_frequency: f64,
        /// Number of frequency points.
        points: usize,
    },
}

impl Analysis {
    /// Stable analysis name used in run ids and manifests (`op`, `dc`, `ac`).
    pub fn name(&self) -> &'static str {
        match self {
            Analysis::Op => "op",
            Analysis::Dc { .. } => "dc",
            Analysis::Ac { .. } => "ac",
        }
    }

    /// The analysis parameters folded into the run identity.
    fn identity_text(&self) -> String {
        match self {
            Analysis::Op => String::new(),
            Analysis::Dc {
                source,
                start,
                stop,
                step,
            } => format!(
                "analysis: dc source={source} start={} stop={} step={}\n",
                canonical_number(*start),
                canonical_number(*stop),
                canonical_number(*step)
            ),
            Analysis::Ac {
                start_frequency,
                stop_frequency,
                points,
            } => format!(
                "analysis: ac start={} stop={} points={points}\n",
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency)
            ),
        }
    }
}

/// `-0` and `0` are the same operating point, so they format alike.
fn canonical_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// One simulation request shared by every surface.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationRequest {
    /// Stored schematic name.
    pub schematic_name: String,
    /// Analysis to run.
    pub analysis: Analysis,
    /// Structural primitive-device package name.
    pub device_package: String,
    /// Compact device-model package name.
    pub model_package: String,
    /// Whether to store the exact result set under the project.
    pub persist: bool,
}

impl SimulationRequest {
    /// A request with the default packages and no persistence.
    pub fn new(schematic_name: impl Into<String>, analysis: Analysis) -> Self {
        SimulationRequest {
            schematic_name: schematic_name.into(),
            analysis,
            device_package: DEFAULT_DEVICE_PACKAGE.to_string(),
            model_package: DEFAULT_MODEL_PACKAGE.to_string(),
            persist: false,
        }
    }

    /// An operating-point request.
    pub fn op(schematic_name: impl Into<String>) -> Self {
        Self::new(schematic_name, Analysis::Op)
    }

    /// A DC-sweep request.
    pub fn dc(
        schematic_name: impl Into<String>,
        source: impl Into<String>,
        start: f64,
        stop: f64,
        step: f64,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Dc {
                source: source.into(),
                start,
                stop,
                step,
            },
        )
    }

    /// An AC-sweep request.
    pub fn ac(
        schematic_name: impl Into<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Ac {
                start_frequency,
                stop_frequency,
                points,
            },
        )
    }

    /// Selects the structural primitive-device package.
    pub fn with_device_package(mut self, name: impl Into<String>) -> Self {
        self.device_package = name.into();
        self
    }

    /// Selects the compact device-model package.
    pub fn with_model_package(mut self, name: impl Into<String>) -> Self {
        self.model_package = name.into();
        self
    }

    /// Persists the exact result set when `persist` is true.
    pub fn with_persist(mut self, persist: bool) -> Self {
        self.persist = persist;
        self
    }
}

/// Whether a [`SimulationError`] is a malformed request or an execution failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimulationErrorKind {
    /// Unknown package or otherwise invalid request (MCP `-32602`).
    Request,
    /// Store, netlist, model, project, or solver failure (MCP `-32001`).
    Runtime,
}

/// Simulation workflow error with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationError {
    kind: SimulationErrorKind,
    message: String,
}

impl SimulationError {
    /// A malformed-request error.
    pub fn request(message: impl Into<String>) -> Self {
        SimulationError {
            kind: SimulationErrorKind::Request,
            message: message.into(),
        }
    }

    /// An execution error.
    pub fn runtime(message: impl Into<String>) -> Self {
        SimulationError {
            kind: SimulationErrorKind::Runtime,
            message: message.into(),
        }
    }

    /// Which class of failure this is.
    pub fn kind(&self) -> SimulationErrorKind {
        self.kind
    }

    /// The human-readable message, unchanged across surfaces.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for SimulationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SimulationError {}

impl From<SimError> for SimulationError {
    fn from(error: SimError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<SchematicError> for SimulationError {
    fn from(error: SchematicError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<icstudio_netlist::NetlistError> for SimulationError {
    fn from(error: icstudio_netlist::NetlistError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<icstudio_results::ResultError> for SimulationError {
    fn from(error: icstudio_results::ResultError) -> Self {
        SimulationError::runtime(error.0)
    }
}

/// Bounded DC-sweep summary of the swept source's positive node.
#[derive(Debug, Clone, PartialEq)]
pub struct DcSummary {
    /// Number of sweep points.
    pub points: usize,
    /// Swept independent source.
    pub source: String,
    /// Minimum output voltage.
    pub minimum: f64,
    /// Maximum output voltage.
    pub maximum: f64,
    /// Output voltage at the last point.
    pub final_value: f64,
}

/// Bounded AC-sweep summary.
#[derive(Debug, Clone, PartialEq)]
pub struct AcSummary {
    /// Number of frequency points.
    pub points: usize,
    /// First frequency in hertz.
    pub start_frequency: f64,
    /// Last frequency in hertz.
    pub stop_frequency: f64,
    /// Number of stored magnitude signals.
    pub signals: usize,
}

/// Bounded, deterministic simulation summary shared by every caller.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationSummary {
    analysis: String,
    run_id: String,
    persisted_run: Option<String>,
    accuracy: AccuracyMode,
    iterations: usize,
    converged: bool,
    warning: Option<String>,
    node_voltages: Vec<(String, f64)>,
    dc: Option<DcSummary>,
    ac: Option<AcSummary>,
}

impl SimulationSummary {
    /// Analysis name (`op`, `dc`, or `ac`).
    pub fn analysis(&self) -> &str {
        &self.analysis
    }

    /// Deterministic run id, `<schematic>-<analysis>-<input hash>`.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Run id of the persisted result set, when persistence was requested.
    pub fn persisted_run(&self) -> Option<&str> {
        self.persisted_run.as_deref()
    }

    /// Accuracy mode the analysis ran under.
    pub fn accuracy(&self) -> AccuracyMode {
        self.accuracy
    }

    /// Newton iterations spent by the analysis (the operating-point solve for
    /// AC, every sweep point for DC).
    pub fn iterations(&self) -> usize {
        self.iterations
    }

    /// Whether the analysis converged. A non-converged operating point still
    /// returns a summary, with this flag false and [`Self::warning`] set.
    pub fn converged(&self) -> bool {
        self.converged
    }

    /// Solver warning, when the analysis did not converge.
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Operating-point node voltages in circuit node order, capped at
    /// [`MAX_SUMMARY_NODES`] entries. Empty for a DC or AC sweep.
    pub fn node_voltages(&self) -> &[(String, f64)] {
        &self.node_voltages
    }

    /// DC-sweep summary, when the analysis was a DC sweep.
    pub fn dc(&self) -> Option<&DcSummary> {
        self.dc.as_ref()
    }

    /// AC-sweep summary, when the analysis was an AC sweep.
    pub fn ac(&self) -> Option<&AcSummary> {
        self.ac.as_ref()
    }

    /// The accuracy block plus iteration and convergence fields.
    fn accuracy_json(&self) -> String {
        let settings = self.accuracy.settings();
        let warning = match &self.warning {
            Some(warning) => format!(",\"warning\":\"{}\"", escape(warning)),
            None => String::new(),
        };
        format!(
            "\"accuracy\":{{\"mode\":\"{}\",\"reltol\":{},\"abstol\":{},\"vntol\":{},\
\"maxIterations\":{}}},\"iterations\":{},\"converged\":{}{warning}",
            self.accuracy.name(),
            format_voltage(settings.reltol),
            format_voltage(settings.abstol),
            format_voltage(settings.vntol),
            settings.max_iterations,
            self.iterations,
            self.converged
        )
    }

    /// The one-line summary JSON every surface prints or returns.
    pub fn to_json(&self) -> String {
        let persisted = match &self.persisted_run {
            Some(run) => format!(",\"persistedRun\":\"{}\"", escape(run)),
            None => String::new(),
        };
        let accuracy = self.accuracy_json();
        match (&self.dc, &self.ac) {
            (Some(dc), _) => format!(
                "{{\"analysis\":\"dc\",\"runId\":\"{}\",{accuracy},\"points\":{},\"source\":\"{}\",\
\"output\":{{\"min\":{},\"max\":{},\"final\":{}}}{persisted}}}",
                escape(&self.run_id),
                dc.points,
                escape(&dc.source),
                format_voltage(dc.minimum),
                format_voltage(dc.maximum),
                format_voltage(dc.final_value)
            ),
            (None, Some(ac)) => format!(
                "{{\"analysis\":\"ac\",\"runId\":\"{}\",{accuracy},\"points\":{},\"start\":{},\
\"stop\":{},\"signals\":{}{persisted}}}",
                escape(&self.run_id),
                ac.points,
                format_voltage(ac.start_frequency),
                format_voltage(ac.stop_frequency),
                ac.signals
            ),
            (None, None) => {
                let entries = self
                    .node_voltages
                    .iter()
                    .map(|(node, voltage)| {
                        format!(
                            "{{\"node\":\"{}\",\"voltage\":{}}}",
                            escape(node),
                            format_voltage(*voltage)
                        )
                    })
                    .collect::<Vec<_>>();
                format!(
                    "{{\"analysis\":\"op\",\"runId\":\"{}\",{accuracy},\"nodeVoltages\":[{}]{persisted}}}",
                    escape(&self.run_id),
                    entries.join(",")
                )
            }
        }
    }
}

fn format_voltage(value: f64) -> String {
    // run_simulation rejects non-finite values before a summary exists.
    significant(value, VOLTAGE_DIGITS).unwrap_or_else(|_| "null".to_string())
}

/// The built-in structural device package selected by name.
pub fn device_package(name: &str) -> Option<DevicePackage> {
    match name {
        "sky130_style" => Some(DevicePackage::sky130_style()),
        "gf180_style" => Some(DevicePackage::gf180_style()),
        _ => None,
    }
}

/// The built-in compact device-model package selected by name.
pub fn device_model_package(name: &str) -> Option<DeviceModelPackage> {
    match name {
        "open_demo_level1" => Some(DeviceModelPackage::open_demo_level1()),
        "open_demo_bsim4" => Some(DeviceModelPackage::open_demo_bsim4()),
        _ => None,
    }
}

/// The native Level-1 model for a MOSFET device declared by `package`.
///
/// A name that is not a MOSFET device of the package has no model.
pub fn mosfet_model(package: &DevicePackage, name: &str) -> Option<MosfetModel> {
    match package.device(name)?.kind {
        icstudio_pdk::PrimitiveDeviceKind::Nmos => Some(MosfetModel::nmos(0.4, 1e-3)),
        icstudio_pdk::PrimitiveDeviceKind::Pmos => Some(MosfetModel::pmos(0.4, 2e-3)),
        icstudio_pdk::PrimitiveDeviceKind::Resistor
        | icstudio_pdk::PrimitiveDeviceKind::Capacitor
        | icstudio_pdk::PrimitiveDeviceKind::Diode => None,
    }
}

/// Every stored schematic, keyed by name, as the netlister library.
pub fn schematic_library(root: &Path) -> Result<BTreeMap<String, Schematic>, SchematicError> {
    let mut library = BTreeMap::new();
    for name in SchematicStore::list(root)? {
        let schematic = SchematicStore::open(root, &name)?;
        library.insert(name, schematic);
    }
    Ok(library)
}

/// Result database directory of a project root.
pub fn results_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("results")
}

/// Run id and input hash for one simulation.
///
/// The hash is the first 8 lowercase hex digits of the FNV-1a-64 digest of the
/// run input text (canonical netlist, model package, and analysis parameters).
/// The run id is `<schematic>-<analysis>-<hash>` and the manifest's
/// `inputHash` is the same 8-digit text.
pub fn run_identity(schematic: &str, analysis: &str, run_input: &str) -> (String, String) {
    let digest = fnv1a64(run_input.as_bytes());
    let short = digest[..8].to_string();
    (format!("{schematic}-{analysis}-{short}"), short)
}

/// The deterministic manifest of one run: solver identity is fixed here.
pub fn build_run_manifest(
    run_id: impl Into<String>,
    project_id: impl Into<String>,
    project_revision: u64,
    analysis: impl Into<String>,
    input_hash: impl Into<String>,
) -> RunManifest {
    RunManifest {
        run_id: run_id.into(),
        project_id: project_id.into(),
        project_revision,
        analysis: analysis.into(),
        input_hash: input_hash.into(),
        solver: SOLVER.to_string(),
        solver_version: SOLVER_VERSION.to_string(),
    }
}

/// Loads a stored schematic into its bound native circuit and canonical
/// netlist text.
///
/// The structural package decides which device names exist; the model package
/// supplies the electrical cards. Unknown names are errors, never defaults.
fn load_bound(
    root: &Path,
    schematic_name: &str,
    device_package_name: &str,
    model_package_name: &str,
) -> Result<(Circuit, String), SimulationError> {
    let device_package = device_package(device_package_name).ok_or_else(|| {
        SimulationError::request(format!(
            "unknown device package '{device_package_name}'; expected 'sky130_style' or 'gf180_style'"
        ))
    })?;
    let model_package = device_model_package(model_package_name).ok_or_else(|| {
        SimulationError::request(format!(
            "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
        ))
    })?;
    let top = SchematicStore::open(root, schematic_name)?;
    let library = schematic_library(root)?;
    let flattened = netlist(&top, &library)?;
    let canonical = SpiceWriter::canonical_text(&flattened)?;
    let circuit = bind_circuit(&flattened, &device_package, &model_package)?;
    Ok((circuit, canonical))
}

/// Loads a stored schematic into the bound native circuit (no analysis).
///
/// This is the entry point for analyses that are not one of the shared
/// [`Analysis`] variants, such as RF S-parameter extraction.
pub fn load_circuit(
    root: &Path,
    schematic_name: &str,
    device_package_name: &str,
    model_package_name: &str,
) -> Result<Circuit, SimulationError> {
    load_bound(
        root,
        schematic_name,
        device_package_name,
        model_package_name,
    )
    .map(|(circuit, _)| circuit)
}

/// Runs one [`SimulationRequest`] against a project root with the default
/// [`AccuracyMode::Moderate`].
///
/// The run identity depends only on the stored schematic's canonical netlist,
/// the model package, the accuracy mode, and the analysis parameters, so
/// repeated calls and every surface agree. The manifest's project id and
/// revision come from the project snapshot; a non-persisted run tolerates a
/// project root with no snapshot so a bare schematic store stays simulatable,
/// while persistence requires one.
pub fn run_simulation(
    root: &Path,
    request: &SimulationRequest,
) -> Result<SimulationSummary, SimulationError> {
    run_simulation_with_accuracy(root, request, AccuracyMode::Moderate)
}

/// Runs one [`SimulationRequest`] against a project root under `accuracy`.
///
/// The mode changes the Newton tolerances, so it is part of the run identity:
/// two runs that differ only in accuracy get different run ids.
///
/// A non-converged operating-point analysis still returns a summary, with
/// `converged` false, the iterations spent, and a `warning`; DC and AC
/// analyses propagate the solver error instead.
pub fn run_simulation_with_accuracy(
    root: &Path,
    request: &SimulationRequest,
    accuracy: AccuracyMode,
) -> Result<SimulationSummary, SimulationError> {
    let (circuit, canonical) = load_bound(
        root,
        &request.schematic_name,
        &request.device_package,
        &request.model_package,
    )?;

    // The model package and accuracy mode change the electrical result and
    // the analysis parameters change the sampled data, so all are part of the
    // identity.
    let run_input = format!(
        "{canonical}model-package: {}\naccuracy: {}\n{}",
        request.model_package,
        accuracy.name(),
        request.analysis.identity_text()
    );
    let (run_id, input_hash) =
        run_identity(&request.schematic_name, request.analysis.name(), &run_input);
    let (project_id, project_revision) = project_identity(root, request.persist)?;
    let manifest = build_run_manifest(
        run_id.clone(),
        project_id,
        project_revision,
        request.analysis.name(),
        input_hash,
    );

    let mut summary = SimulationSummary {
        analysis: request.analysis.name().to_string(),
        run_id,
        persisted_run: None,
        accuracy,
        iterations: 0,
        converged: true,
        warning: None,
        node_voltages: Vec::new(),
        dc: None,
        ac: None,
    };
    let mut stored: Option<ResultSet> = None;
    match &request.analysis {
        Analysis::Op => {
            let point = match circuit.operating_point_with_accuracy(accuracy) {
                Ok(point) => point,
                Err(failure) => {
                    summary.converged = false;
                    summary.iterations = failure.iterations;
                    summary.warning = Some(failure.error.to_string());
                    return Ok(summary);
                }
            };
            summary.iterations = point.iterations;
            let solution = point.solution;
            let mut voltages = Vec::with_capacity(circuit.node_names().len());
            for node in circuit.node_names() {
                let voltage = solution.voltage(node)?;
                if !voltage.is_finite() {
                    return Err(SimulationError::runtime(format!(
                        "simulation produced a non-finite value {voltage}"
                    )));
                }
                voltages.push((node.clone(), voltage));
            }
            summary.node_voltages = voltages.iter().take(MAX_SUMMARY_NODES).cloned().collect();
            if request.persist {
                // One sample per node; the operating point has no sweep axis.
                let signals: Vec<Signal> = voltages
                    .iter()
                    .skip(1)
                    .map(|(node, voltage)| Signal {
                        name: node.clone(),
                        unit: "V".to_string(),
                        axis: vec![0.0],
                        values: vec![*voltage],
                    })
                    .collect();
                stored = Some(ResultSet::new(manifest.clone(), signals)?);
            }
        }
        Analysis::Dc {
            source,
            start,
            stop,
            step,
        } => {
            let node = swept_node(&circuit, source).ok_or_else(|| {
                SimulationError::runtime(format!("unknown independent source '{source}'"))
            })?;
            let (sweeps, iterations) =
                circuit.dc_sweep_with_accuracy(source, *start, *stop, *step, accuracy)?;
            summary.iterations = iterations;
            let mut values = Vec::with_capacity(sweeps.len());
            for (_, solution) in &sweeps {
                values.push(solution.voltage(&node)?);
            }
            for value in &values {
                if !value.is_finite() {
                    return Err(SimulationError::runtime(format!(
                        "simulation produced a non-finite value {value}"
                    )));
                }
            }
            let minimum = values.iter().copied().fold(f64::INFINITY, f64::min);
            let maximum = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let final_value = *values.last().expect("a DC sweep has at least one point");
            summary.dc = Some(DcSummary {
                points: sweeps.len(),
                source: source.clone(),
                minimum,
                maximum,
                final_value,
            });
            if request.persist {
                // Every non-ground node becomes a signal over the swept axis.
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
                stored = Some(ResultSet::new(manifest.clone(), signals)?);
            }
        }
        Analysis::Ac {
            start_frequency,
            stop_frequency,
            points,
        } => {
            let (set, iterations) = circuit.ac_results_with_accuracy(
                manifest.clone(),
                *start_frequency,
                *stop_frequency,
                *points,
                accuracy,
            )?;
            summary.iterations = iterations;
            summary.ac = Some(AcSummary {
                points: *points,
                start_frequency: *start_frequency,
                stop_frequency: *stop_frequency,
                signals: set.signals().len(),
            });
            if request.persist {
                stored = Some(set);
            }
        }
    }

    if request.persist {
        let stored = stored.ok_or_else(|| {
            SimulationError::runtime("simulation produced no result set to persist")
        })?;
        let directory = results_root(root).join(&summary.run_id);
        ResultStore::save(&directory, &stored)?;
        summary.persisted_run = Some(summary.run_id.clone());
    }
    Ok(summary)
}

/// Project id and revision of the snapshot at `root`.
///
/// A non-persisted run against a root with no snapshot falls back to
/// [`UNVERSIONED_PROJECT_ID`] at revision zero, so a bare schematic store is
/// still simulatable; every other failure, and any persisted run, is an error.
fn project_identity(root: &Path, required: bool) -> Result<(String, u64), SimulationError> {
    match ProjectStore::open(root) {
        Ok(store) => {
            let snapshot = store.snapshot();
            Ok((snapshot.project_id.to_hex(), snapshot.revision.0))
        }
        Err(ProjectStoreError::Io(error))
            if !required && error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok((UNVERSIONED_PROJECT_ID.to_string(), 0))
        }
        Err(error) => Err(SimulationError::runtime(error.to_string())),
    }
}

/// Binds a flattened netlist to the structural and compact-model packages.
///
/// The structural package decides which device names exist; the model package
/// supplies the electrical cards. Unknown names are errors, never defaults.
fn bind_circuit(
    flattened: &Netlist,
    package: &DevicePackage,
    models: &DeviceModelPackage,
) -> Result<Circuit, SimulationError> {
    let top_circuit = flattened
        .circuits()
        .get(flattened.top())
        .ok_or_else(|| SimulationError::runtime("netlist top circuit is missing"))?;
    let mut level1_models = BTreeMap::new();
    let mut all_level1 = true;
    for instance in top_circuit.instances().values() {
        if instance.kind != DeviceKind::Mosfet {
            continue;
        }
        if mosfet_model(package, &instance.model_or_value).is_none() {
            return Err(SimulationError::runtime(format!(
                "unknown MOSFET model '{}' in package '{}'",
                instance.model_or_value,
                package.name()
            )));
        }
        match models.device(&instance.model_or_value) {
            Some(DeviceModel::Level1(card)) => {
                level1_models.insert(instance.model_or_value.clone(), *card);
            }
            Some(DeviceModel::Bsim4(_)) => all_level1 = false,
            None => {
                return Err(SimulationError::runtime(format!(
                    "unknown MOSFET model '{}' in model package '{}'",
                    instance.model_or_value, models.name
                )));
            }
        }
    }
    if all_level1 {
        from_netlist(flattened, &level1_models, &BTreeMap::new()).map_err(SimulationError::from)
    } else {
        from_netlist_with_model_package(flattened, models).map_err(SimulationError::from)
    }
}

/// The node whose voltage a DC sweep reports: the swept source's positive node.
fn swept_node(circuit: &Circuit, source: &str) -> Option<String> {
    for element in circuit.elements() {
        match element {
            crate::Element::VoltageSource { name, positive, .. }
            | crate::Element::CurrentSource { name, positive, .. }
                if name == source =>
            {
                return circuit.node_names().get(*positive).cloned();
            }
            _ => {}
        }
    }
    None
}

/// Renders a finite number with `digits` significant digits.
///
/// Ordinary magnitudes use positional notation; very small or very large
/// values use scientific notation. Trailing zeros are removed from a
/// fractional part, so `0.5` prints as `0.5` and `2.0` as `2`.
pub fn significant(value: f64, digits: usize) -> Result<String, String> {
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

    #[test]
    fn run_identity_uses_the_first_eight_fnv_digits() {
        let (run, hash) = run_identity("divider", "op", ".subckt divider\n.ends divider\n");
        assert_eq!(run, format!("divider-op-{hash}"));
        assert_eq!(hash.len(), 8);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // Deterministic for the same canonical netlist.
        assert_eq!(
            (run, hash),
            run_identity("divider", "op", ".subckt divider\n.ends divider\n")
        );
    }

    #[test]
    fn analysis_parameters_change_the_run_identity() {
        let canonical = ".subckt divider\n.ends divider\n";
        let base = format!("{canonical}model-package: open_demo_level1\n");
        let op = format!("{base}{}", Analysis::Op.identity_text());
        let dc_a = format!(
            "{base}{}",
            Analysis::Dc {
                source: "V_V1".to_string(),
                start: 0.0,
                stop: 1.0,
                step: 0.1,
            }
            .identity_text()
        );
        let dc_b = format!(
            "{base}{}",
            Analysis::Dc {
                source: "V_V1".to_string(),
                start: 0.0,
                stop: 2.0,
                step: 0.1,
            }
            .identity_text()
        );
        assert_ne!(
            run_identity("divider", "op", &op),
            run_identity("divider", "dc", &dc_a)
        );
        // Same analysis, different parameters: different hash.
        assert_ne!(dc_a, dc_b);
    }

    #[test]
    fn manifest_records_the_reference_solver() {
        let manifest = build_run_manifest("run-1", "0123", 4, "op", "deadbeef");
        assert_eq!(manifest.run_id, "run-1");
        assert_eq!(manifest.project_id, "0123");
        assert_eq!(manifest.project_revision, 4);
        assert_eq!(manifest.analysis, "op");
        assert_eq!(manifest.input_hash, "deadbeef");
        assert_eq!(manifest.solver, SOLVER);
        assert_eq!(manifest.solver_version, SOLVER_VERSION);
    }
}
