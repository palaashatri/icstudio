//! M2 write-surface tools: durable schematic inspection, semantic patches,
//! and native SPICE simulation.
//!
//! Every response is bounded: lists are capped at [`MAX_ENTRIES`] entries and
//! voltages are rendered with six significant digits.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use icstudio_netlist::{DeviceKind, Netlist, SpiceParser};
use icstudio_platform::json::{JsonValue, Members, escape, parse};
use icstudio_project::{
    ExperimentHistoryRecord, ExperimentHistoryVariation, ExperimentStore,
    experiment_history_corners_descriptor, experiment_history_input_hash,
    experiment_history_montecarlo_descriptor, experiment_history_number,
    experiment_history_optimize_descriptor, experiment_history_sensitivity_descriptor,
    experiment_history_yield_descriptor,
};
use icstudio_results::{
    DEFAULT_TRACE_COLORS, ResultStore, float_signals_to_vcd_trace, rasterize_waveform, read_fst,
    read_vcd, write_csv, write_fst, write_png, write_vcd,
};
use icstudio_schematic::{
    DevicePackage, Instance, Master, ParameterDef, ParameterType, PatchOp, Schematic,
    SchematicPatch, SchematicStore, SymbolStore, generate_symbol, netlist, netlist_with_package,
    schematic_kind_for_primitive_device, validate_instance_against_device,
    validate_instance_parameters,
};
use icstudio_spice::{
    AccuracyMode, Analysis, Circuit, DEFAULT_DEVICE_PACKAGE, DEFAULT_MAX_EVENTS,
    DEFAULT_MODEL_PACKAGE, DigitalCircuit, DigitalTrace, Element, Logic, MAX_EVENTS_LIMIT,
    SimulationErrorKind, SimulationRequest, SimulationSummary, SolverKind, Sparams, VerilogAModule,
    ac_node_magnitude, dc_endpoint_node_voltage, device_model_package, device_package,
    hb_endpoint_node_voltage, load_circuit, load_circuit_with_device_package, mosfet_model,
    noise_node_density, pac_k0_node_magnitude, parse_spice_value, parse_verilog_a,
    pnoise_node_density, pnoise_referred_density, pss_endpoint_node_voltage,
    pxf_first_k0_node_magnitude, run_netlist_simulation_with_supply_verilog_a_and_device_package,
    run_simulation_with_accuracy_and_device_package, schematic_library, significant,
    tran_endpoint_node_voltage,
};

use crate::{McpServer, error_response, success};

/// Maximum number of ports, instances, parameters, or nodes in one response.
const MAX_ENTRIES: usize = 64;
/// Maximum number of flattened instances in a dry-run netlist summary.
const MAX_SUMMARY_INSTANCES: usize = 32;
/// Maximum number of frequencies one `rf.sparams` call simulates.
const MAX_RF_POINTS: usize = 512;
/// Maximum number of frequency samples rendered by one `rf.sparams` summary.
const MAX_RF_SAMPLES: usize = 16;
/// Default S-parameter reference impedance (ohm).
const DEFAULT_RF_Z0: f64 = 50.0;
/// Default S-parameter sweep start (Hz).
const DEFAULT_RF_START: f64 = 1.0e6;
/// Default S-parameter sweep stop (Hz).
const DEFAULT_RF_STOP: f64 = 1.0e9;
/// Default number of S-parameter sweep points.
const DEFAULT_RF_POINTS: usize = 11;
/// Maximum number of nets described by one `digital.simulate` summary.
const MAX_DIGITAL_NETS: usize = 16;
/// Maximum number of transitions described per net by `digital.simulate`.
const MAX_DIGITAL_TRANSITIONS: usize = 32;
/// Default width in pixels of a `waveform.export` PNG.
const DEFAULT_EXPORT_PNG_WIDTH: usize = 800;
/// Default height in pixels of a `waveform.export` PNG.
const DEFAULT_EXPORT_PNG_HEIGHT: usize = 600;
/// Maximum width/height in pixels of a `waveform.export` PNG.
const MAX_EXPORT_PNG_DIMENSION: usize = 4096;
/// Maximum values swept by one `experiment.corners` call (the CLI bound).
const MAX_EXPERIMENT_CORNER_VALUES: usize = 64;
/// Maximum samples drawn by one `experiment.montecarlo` call (the CLI bound).
const MAX_EXPERIMENT_MONTECARLO_SAMPLES: usize = 256;
/// Maximum objective-history entries shown by one `experiment.optimize`
/// call (the CLI bound); the exact length is reported separately.
const MAX_EXPERIMENT_OPTIMIZE_HISTORY: usize = 64;
/// Maximum parameters measured by one `experiment.sensitivity` call.
const MAX_EXPERIMENT_SENSITIVITY_PARAMETERS: usize = 64;
/// Maximum retained harmonics of one `simulate` `hb`/`pac`/`pxf`/
/// `pnoise` call (the core harmonic-balance/PAC/PXF/PNoise cap; at
/// least one harmonic is required).
const MAX_HB_HARMONICS: i64 = 10;

impl McpServer {
    /// `schematic.create`: persist a new empty schematic at revision 1,
    /// mirroring the CLI `schematic create` semantics.
    ///
    /// Like the CLI, the name is used verbatim (never trimmed): the CLI
    /// passes `--name` straight to [`Schematic::new`], which rejects empty
    /// names and names containing whitespace or control characters, so a
    /// name such as `" amp "` is invalid here rather than silently trimmed.
    /// Missing or mistyped `name` is an invalid parameter (`-32602`); an
    /// invalid schematic, an already-existing schematic name, and store
    /// failures are execution failures (`-32001`). Nothing is written when
    /// the name is taken. On success the response is the same bounded
    /// summary `schematic.inspect` returns for the created schematic.
    pub(crate) fn schematic_create_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let schematic = match Schematic::new(name.clone()) {
            Ok(schematic) => schematic,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!("invalid schematic '{name}': {}", error.0),
                );
            }
        };
        // Validate here so an invalid schematic is a named execution error
        // before anything is written.
        if let Err(error) = schematic.validate() {
            return error_response(
                id,
                -32001,
                &format!("invalid schematic '{name}': {}", error.0),
            );
        }
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if available.contains(&name) {
            return error_response(id, -32001, &format!("schematic '{name}' already exists"));
        }
        match SchematicStore::save(active, 0, &schematic) {
            Ok(saved) => tool_result(id, &schematic_summary(&saved)),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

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

    /// `schematic.import`: read a project-relative CDL or Spectre netlist,
    /// convert every circuit to a stored schematic, and save each at
    /// revision 1, mirroring the CLI `schematic import` semantics.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `path`/`format` fields and an
    /// unknown format (only `"cdl"` and `"spectre"` are accepted). With no
    /// active project the tool reports `-32003`. A missing file
    /// (`cannot read input '<path>': ...`), a malformed netlist
    /// (`invalid <format> netlist '<path>': ...`), a circuit that cannot be
    /// converted or validated, an existing schematic of any destination
    /// name, and store failures are execution failures (`-32001`). Every
    /// circuit is converted and validated and every destination name is
    /// checked against the store before anything is written, so those
    /// failures leave the store untouched. On success the response is one
    /// bounded JSON object `{"schematics":[{"name":...,"revision":1},...]}`
    /// (the CLI `schematic import` shape), at most [`MAX_ENTRIES`] entries;
    /// every imported schematic is stored at revision 1.
    pub(crate) fn schematic_import_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        let format_text = match required_string(arguments, "format") {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let import_format = match SchematicImportFormat::parse(&format_text) {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_schematic_import_path(&path) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let file = active.join(Path::new(&path));
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) => {
                return error_response(id, -32001, &format!("cannot read input '{path}': {error}"));
            }
        };
        let netlist = match import_format.parse_netlist(&text) {
            Ok(netlist) => netlist,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "invalid {} netlist '{path}': {}",
                        import_format.as_str(),
                        error.0
                    ),
                );
            }
        };
        // Convert and validate EVERY circuit, and check EVERY destination
        // name against the store, before writing anything: a parse,
        // conversion, validation, or name-clash failure therefore leaves
        // the store untouched (atomicity for those failures; the saves
        // below are the first writes).
        let mut schematics = Vec::new();
        for circuit in netlist.circuits().values() {
            let schematic = match circuit_to_schematic(circuit) {
                Ok(schematic) => schematic,
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "cannot import {} circuit '{}' from '{path}': {}",
                            import_format.as_str(),
                            circuit.name(),
                            error.0
                        ),
                    );
                }
            };
            schematics.push(schematic);
        }
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        for schematic in &schematics {
            if available
                .iter()
                .any(|candidate| candidate == schematic.name())
            {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "schematic '{}' already exists; available: {}",
                        schematic.name(),
                        bounded_names(&available)
                    ),
                );
            }
        }
        // Success output: one bounded JSON object
        // {"schematics":[{"name":...,"revision":1},...]} (the CLI
        // `schematic import` shape), at most MAX_ENTRIES entries; every
        // imported schematic is stored at revision 1.
        let mut created = Vec::new();
        for schematic in &schematics {
            match SchematicStore::save(active, 0, schematic) {
                Ok(saved) => created.push(format!(
                    "{{\"name\":{},\"revision\":{}}}",
                    json_string(saved.name()),
                    saved.revision()
                )),
                Err(error) => return error_response(id, -32001, &error.0),
            }
        }
        let shown = created
            .iter()
            .take(MAX_ENTRIES)
            .cloned()
            .collect::<Vec<_>>();
        tool_result(id, &format!("{{\"schematics\":[{}]}}", shown.join(",")))
    }

    /// `schematic.export`: serialize a stored schematic to a
    /// project-relative CDL or Spectre netlist file, mirroring the CLI
    /// `schematic export` semantics.
    ///
    /// Missing or mistyped `name`/`format`/`path` fields, an unknown
    /// format (only `"cdl"` and `"spectre"` are accepted; the error names
    /// `cdl|spectre`), and absolute paths or any `..` component are
    /// invalid parameters (`-32602`). With no active project the tool
    /// reports `-32003`. An unknown schematic is a named execution
    /// failure (`-32001`, listing what exists, as the CLI `schematic
    /// show`/`export` error does) and writes nothing; flattening,
    /// serialization, and write failures are likewise `-32001`.
    ///
    /// Flattened bounds (the CLI export contract): the library is built
    /// with the same shared [`schematic_library`] helper the CLI
    /// simulate/LVS/PEX/export paths use (every stored schematic keyed by
    /// name), and the hierarchy is flattened via
    /// [`netlist`](icstudio_schematic::netlist) before serialization, so
    /// subcircuit boundaries are lost, the netlister's substitution of
    /// every schematic parameter into the generated device text means no
    /// `.param`/`*.PARAM`/`parameters` survive from the schematic
    /// scopes, and no graphical data (positions, wires, labels) is
    /// carried into the netlist file. Serialization uses the canonical
    /// CDL/Spectre writers. Parent directories are created when needed
    /// and an existing destination is truncated and replaced via
    /// `std::fs::write` (the documented CLI `schematic export` /
    /// `layout export` overwrite policy); the stored schematic is not
    /// modified. The structured result is
    /// `{name, format, path, bytes, top, devices}`: the CLI summary
    /// fields with `path` (the MCP argument name, echoed as given)
    /// instead of the CLI's `output`, where `bytes` is the exported text
    /// length, `top` is the flattened netlist's top circuit name, and
    /// `devices` is the total instance count across the flattened
    /// circuits (the single top circuit, so its device count).
    pub(crate) fn schematic_export_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let format_text = match required_string(arguments, "format") {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let export_format = match SchematicExportFormat::parse(&format_text) {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_schematic_export_path(&path) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Same named error as the CLI `schematic export` (via
        // `schematic show`): name the missing schematic and list what
        // exists; nothing is written on that path.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let schematic = match SchematicStore::open(active, &name) {
            Ok(schematic) => schematic,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // The same library construction the CLI export (and the
        // simulate/LVS/PEX paths) use: every stored schematic in the
        // project, keyed by name.
        let library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let flattened = match netlist(&schematic, &library) {
            Ok(flattened) => flattened,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let text = match export_format.write(&flattened) {
            Ok(text) => text,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "cannot export schematic '{name}' as {}: {}",
                        export_format.as_str(),
                        error.0
                    ),
                );
            }
        };
        // Overwrite policy: like the CLI `schematic export` and
        // `layout.export`, the destination is written with
        // `std::fs::write`, which truncates and replaces any existing
        // file; parent directories are created first. There is no
        // existence check, so re-exporting replaces the old file.
        let destination = active.join(Path::new(&path));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(
                id,
                -32001,
                &format!(
                    "cannot write {} schematic '{path}': {error}",
                    export_format.as_str()
                ),
            );
        }
        if let Err(error) = std::fs::write(&destination, &text) {
            return error_response(
                id,
                -32001,
                &format!(
                    "cannot write {} schematic '{path}': {error}",
                    export_format.as_str()
                ),
            );
        }
        let devices: usize = flattened
            .circuits()
            .values()
            .map(|circuit| circuit.instances().len())
            .sum();
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"format\":{},\"path\":{},\"bytes\":{},\"top\":{},\"devices\":{devices}}}",
                json_string(schematic.name()),
                json_string(export_format.as_str()),
                json_string(&path),
                text.len(),
                json_string(flattened.top())
            ),
        )
    }

    /// `schematic.patch`: apply semantic operations to a stored
    /// schematic all-or-nothing, mirroring the CLI `schematic patch`
    /// semantics, including the `set_parameter_def` /
    /// `remove_parameter_def` operations (fields `name`, `type`
    /// — `paramType`/`param_type` accepted as aliases — optional
    /// `values`, `min`, `max`, `visible`).
    ///
    /// Missing or mistyped arguments and operations, unknown fields,
    /// and a patch that does not apply are invalid parameters
    /// (`-32602`); a missing active project is `-32003`, store
    /// failures `-32001`, and a stale commit revision `-32004`.
    ///
    /// Parameter-definition enforcement: after the patch applies (on
    /// both the commit and dry-run paths), the patched schematic's
    /// subcircuit instances are validated against the stored project
    /// library's masters and its primitive instances against the
    /// shared structural device package (see
    /// [`validate_patched_instance_parameters`]); a violation is a
    /// named `-32602` patch error before anything is saved, on the
    /// dry-run path too. Masters absent from the library are
    /// skipped — a patch worked without library context for a master
    /// keeps the historical behaviour (the netlister still reports
    /// a missing master at flatten/dry-run time). The structural
    /// selection is the shared default resolved through
    /// [`device_package`] with [`DEFAULT_DEVICE_PACKAGE`] -- exactly
    /// the selection every simulate path uses; no patch argument
    /// selects it.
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
        // CDF enforcement, before any save (and before the dry-run
        // flatten below): the stored project library supplies the
        // masters and the shared structural default supplies the
        // primitive devices, exactly as on the CLI patch path (and
        // as the simulate arms resolve them).
        let library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let Some(devices) = device_package(DEFAULT_DEVICE_PACKAGE) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown device package '{DEFAULT_DEVICE_PACKAGE}'; expected 'sky130_style' or 'gf180_style'"
                ),
            );
        };
        if let Err(message) = validate_patched_instance_parameters(&patched, &library, &devices) {
            return error_response(id, -32602, &message);
        }
        // A dry run previews the patch against the current revision. The
        // expected revision is enforced only on commit, by the store.
        if dry_run {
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
            Err(error) => error_response(id, crate::execution_error_code(&error.0), &error.0),
        }
    }

    /// `symbol.generate`: generate a symbol for a stored schematic from
    /// its ports (via [`generate_symbol`]) and store it as a symbol
    /// artifact under the active project (`.icstudio/symbols/<name>.icsym`
    /// through [`SymbolStore`]), mirroring the CLI `symbol generate`
    /// semantics. Artifact only: no view link is created or changed and
    /// the stored schematic is unchanged.
    ///
    /// Arguments are validated before the active-project check: a missing
    /// or mistyped `schematic` string, a non-boolean `overwrite`, or an
    /// `expectedRevision` that is not a non-negative integer are invalid
    /// parameters (`-32602`), checked before `-32003`. An unknown
    /// schematic surfaces the schematic store's wording verbatim
    /// (`-32001`, from [`SchematicStore::open`]), as do generation errors
    /// (for example a schematic with no ports: `schematic '<name>' has no
    /// ports`, verbatim from [`generate_symbol`]). The schematic is
    /// opened and the symbol generated before the collision check, so a
    /// generation error precedes an already-exists refusal.
    ///
    /// Collision and revision semantics follow the [`SymbolStore`]
    /// contract precisely (a save commits at `expected + 1` only when the
    /// stored revision -- 0 when no symbol file exists -- equals the
    /// expectation, otherwise `revision conflict: expected N, current M`
    /// verbatim, `-32004`; other save failures `-32001`):
    ///
    /// * A symbol of the same name already exists and `overwrite` is
    ///   false or absent: refused with `symbol '<name>' already exists`
    ///   (`-32001`) and nothing is written. No CLI `symbol generate`
    ///   precedent has landed in this tree yet (neither `icstudio-cli`
    ///   nor `icstudio-ui` has a generate path), so this wording mirrors
    ///   the store/GUI style of `schematic.create` (`schematic '<name>'
    ///   already exists`) and the technology store.
    /// * `overwrite: true` with a given `expectedRevision`: that value is
    ///   passed to the store unchanged, so a stale expectation -- including
    ///   `0` against an existing symbol -- is the store's revision-conflict
    ///   message verbatim and writes nothing.
    /// * `overwrite: true` with `expectedRevision` omitted: the current
    ///   stored revision is read and used as the expectation (the CLI
    ///   `--overwrite` read-then-save shape). The bound on that race is
    ///   the store lock: a concurrent writer who commits between the read
    ///   and the save makes the save conflict verbatim instead of
    ///   clobbering.
    /// * No existing symbol: omitted `expectedRevision` means create at
    ///   expectation 0 (stored at revision 1), an explicit `0` is the same
    ///   create, and any other value conflicts against the absent
    ///   revision 0 through the store.
    ///
    /// On success the structured result is
    /// `{name, revision, pins:[{name, direction}]}`: `revision` is the
    /// newly stored revision, pins are in generated (port declaration)
    /// order, and `direction` is [`PinDirection::text`](icstudio_schematic::PinDirection::text)
    /// -- the lowercase codec encoding also used for the schematic
    /// codec's `portdir` records (`schematic.inspect` carries port names
    /// only and has no direction field to mirror).
    pub(crate) fn symbol_generate_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let overwrite = match optional_bool(arguments, "overwrite") {
            Ok(overwrite) => overwrite,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match optional_u64(arguments, "expectedRevision") {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let schematic = match SchematicStore::open(active, &schematic_name) {
            Ok(schematic) => schematic,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let generated = match generate_symbol(&schematic) {
            Ok(symbol) => symbol,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let name = generated.name().to_string();
        let available = match SymbolStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let exists = available.iter().any(|candidate| candidate == &name);
        if exists && !overwrite {
            return error_response(id, -32001, &format!("symbol '{name}' already exists"));
        }
        let expected = match expected_revision {
            Some(revision) => revision,
            None if exists => match SymbolStore::open(active, &name) {
                Ok(current) => current.revision(),
                Err(error) => return error_response(id, -32001, &error.0),
            },
            None => 0,
        };
        let saved = match SymbolStore::save(active, expected, &generated) {
            Ok(saved) => saved,
            Err(error) => {
                return error_response(id, crate::execution_error_code(&error.0), &error.0);
            }
        };
        let pins = saved
            .pins()
            .iter()
            .map(|pin| {
                format!(
                    "{{\"name\":{},\"direction\":{}}}",
                    json_string(pin.name()),
                    json_string(pin.direction().text())
                )
            })
            .collect::<Vec<_>>();
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"revision\":{},\"pins\":[{}]}}",
                json_string(saved.name()),
                saved.revision(),
                pins.join(",")
            ),
        )
    }

    /// `simulate`: run a stored schematic (`name`) or a SPICE netlist file
    /// (`netlist`, mutually exclusive) through the shared native SPICE entry
    /// points, so run identity, summaries, and persistence match the CLI.
    ///
    /// The optional `temperatureCelsius` argument (degrees Celsius) is
    /// converted to kelvin (+273.15) and threaded to every execution
    /// branch: schematic mode via the `temperature_k` field of
    /// [`SimulationRequest`] (its `with_temperature_k` hook), and netlist
    /// and parameters-override modes via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package`. A present value must be a
    /// finite number converting to a positive kelvin temperature; anything
    /// else (wrong type including `null`, non-finite such as `1e999`, or
    /// at/below absolute zero) is `-32602` naming `temperatureCelsius` and
    /// the offending value, checked before the active-project `-32003`.
    /// Absent is `temperature_k = None`: the spice hook's historical
    /// behaviour and run ids are preserved byte-identically, including
    /// through the parameters branch (whose absent/empty form already
    /// reproduces the schematic-mode run). The summary shape is unchanged:
    /// `SimulationSummary` carries no temperature field on any surface, so
    /// no new output field is added this slice; a present temperature is
    /// visible only through the changed values and the changed run id (the
    /// spice identity folds `Some(temperature)` in and adds nothing for
    /// `None`).
    ///
    /// The `pss` analysis is bounded driven periodic steady state by
    /// shooting (see the `icstudio-spice` `pss` module): the circuit
    /// must carry a periodic source, and the engine integrates one
    /// user `period` (seconds) on a fixed `timeStep` grid, seeded from
    /// the operating point, until the period flow closes. `period` and
    /// `timeStep` are both required and must be finite positive
    /// numbers (the CLI `pss` arm validates the same pair positively);
    /// a missing, wrong-typed, non-finite, or non-positive value for
    /// either is `-32602` naming the field, checked before the
    /// active-project `-32003`. A `period` present
    /// with any other analysis is `-32602` naming `period` (the CLI
    /// refuses a leftover `--period` the same way). The existing
    /// adaptive guard rejects `pss` with `adaptive` as `-32602`
    /// ("adaptive is only supported for tran analysis"), before the
    /// `-32003`. Core named refusals surface through the shared
    /// runner unchanged: no periodic source (autonomous PSS needs a
    /// period plus a phase condition, not supported), a damped sine,
    /// a PWL source, a single-shot pulse, a Verilog-A element (`idt`
    /// state is not part of the shooting unknown), a period that is
    /// not an integer multiple of a source fundamental or of
    /// `timeStep`, and shooting-budget exhaustion without
    /// convergence. Accuracy, solver, temperature, `verilogA`, and
    /// package arguments compose exactly as for `tran` on every
    /// branch (schematic, `parameters`-override flattened, and
    /// `netlist`), because all branches share the one analysis value
    /// through the same request/wrapper chain. A `pss` summary
    /// carries the `pss` counters block; every legacy summary is
    /// byte-identical and carries no such block.
    ///
    /// The `pss-auto` analysis is autonomous (free-running oscillator)
    /// periodic steady state by shooting over `(state, period)` (see
    /// the `icstudio-spice` `pss` module): `period` is the initial
    /// period guess in seconds -- the period is solved, not given --
    /// and `timeStep` is the step divisor, so steps per period is
    /// `round(period / timeStep)` (at least 2, otherwise `-32602`
    /// echoing both values) and the integration step inside one period
    /// evaluation is `T / steps` for the trial period `T`. The phase
    /// condition fixing the period freedom is internal (no argument).
    /// Both arguments are required finite positive numbers, validated
    /// exactly like `pss` (`-32602` naming the field, before the
    /// active-project `-32003`); a `period` present with any other
    /// analysis is `-32602` naming `period`, and the existing adaptive
    /// guard rejects `pss-auto` with `adaptive` as `-32602`. Driven
    /// circuits are rejected by the core by name (`-32001`, periodic
    /// source: use driven PSS `pss`); a lossless LC tank likewise
    /// fails by name (singular / did not converge with
    /// `residual_ratio`) rather than succeeding. Accuracy, solver,
    /// temperature, `verilogA`, and package arguments compose exactly
    /// as for `pss` on every branch, because all branches share the
    /// one analysis value; a `pss-auto` summary carries the `pss`
    /// counters block with the solved period.
    ///
    /// The `hb` analysis is bounded single-tone harmonic balance over
    /// one stimulus period, truncated to a retained harmonic count
    /// (see the `icstudio-spice` `hb` module): `period` (seconds) and
    /// `harmonics` (an integer from 1 to [`MAX_HB_HARMONICS`]) are both
    /// required -- `period` through the same
    /// [`required_positive_finite_number`] validation as `pss`, and
    /// `harmonics` through [`required_hb_harmonics`] -- with every
    /// refusal `-32602` naming the field (`period` before `harmonics`)
    /// and checked before the active-project `-32003`. Stray-argument
    /// discipline mirrors the `pss` precedent exactly: a `period`
    /// present with a legacy analysis (`op`/`dc`/`tran`/`ac`/`noise`)
    /// is `-32602` naming `period`, and a `harmonics` present with any
    /// other known analysis (including `pss`/`pss-auto`, but not
    /// `pac`, which shares the argument) is `-32602` naming
    /// `harmonics`, rather than either being silently ignored.
    /// The existing adaptive guard rejects `hb` with `adaptive` as
    /// `-32602` ("adaptive is only supported for tran analysis"),
    /// before the `-32003`, exactly as for `pss`. Accuracy, solver,
    /// temperature, `verilogA`, and package arguments compose exactly
    /// as for `pss` on every branch (schematic, `parameters`-override
    /// flattened, and `netlist`), because all branches share the one
    /// analysis value; an `hb` summary carries the `hb` counters
    /// block, and every other summary is byte-identical with no such
    /// block. The `experiment.*` tools gain no `hb` arguments in this
    /// slice (the core defers HB measure wiring).
    ///
    /// The `pac` analysis is bounded periodic AC: the small-signal
    /// sideband response about the single-tone HB trajectory at the
    /// LO period (see the `icstudio-spice` `pac` module): `period`
    /// (seconds) and `harmonics` (an integer from 1 to
    /// [`MAX_HB_HARMONICS`]) exactly as for `hb` (through
    /// [`required_positive_finite_number`] and
    /// [`required_hb_harmonics`]), `startFrequency`/`stopFrequency`
    /// (Hz) through [`required_positive_finite_number`], and
    /// `points` through [`required_usize`] exactly as for `ac` --
    /// every refusal `-32602` naming the field (`period` before
    /// `harmonics` before `inputSource` before `startFrequency`
    /// before `stopFrequency` before `points`), and `pacSteps`
    /// after `points` through [`optional_usize`] with the refusal
    /// `-32602` naming `pacSteps` (wrong type, negative, or
    /// non-integer, including `null`), checked before the
    /// active-project `-32003`. `pacSteps` is optional: absent or
    /// `0` keeps the HB trajectory (the legacy run identity,
    /// byte-identical), while a positive value selects the PSS
    /// (shooting) trajectory with that many steps per LO period
    /// (the core runtime range `[4*harmonics+1, 20000]` is a named
    /// `-32001` refusal, mirroring the `points` cap philosophy:
    /// MCP checks shape only). A pulse-waveform LO is supported
    /// only in PSS-trajectory mode; HB mode refuses it by name
    /// from the core. PSS trajectory adds shooting cost over the
    /// HB trajectory. `inputSource` is optional,
    /// mirroring the landed core `resolve` contract (an empty
    /// `input_source` selects the first independent source, like
    /// the noise input-source default): absent or empty (including
    /// whitespace-only) passes through to that core default, while
    /// a wrong-typed value is `-32602` naming `inputSource`.
    /// Stray-argument discipline mirrors `hb`, with the family
    /// lists extended to `pac`: a `period` present with a legacy
    /// analysis is `-32602` naming `period` (now listing `pac`
    /// among the analyses that take it), a `harmonics` present
    /// with any known analysis other than `hb`/`pac` is `-32602`
    /// naming `harmonics`, and a `pacSteps` present with any known
    /// analysis other than `pac` (including `pxf`/`hb`) is
    /// `-32602` naming `pacSteps` — the analysis-specific
    /// argument precedent of `period`/`harmonics`, never silently
    /// ignored. The existing adaptive guard rejects
    /// `pac` with `adaptive` as `-32602` ("adaptive is only
    /// supported for tran analysis"), before the `-32003`, exactly
    /// as for `hb`. Accuracy, solver, temperature, `verilogA`, and
    /// package arguments compose exactly as for `hb` on every
    /// branch (schematic, `parameters`-override flattened, and
    /// `netlist`), because all branches share the one analysis
    /// value; a `pac` summary carries the `pac` counters block
    /// plus the `k = 0` sweep preview, and a persisted run carries
    /// the full `<node>|sb{k:+}|mag|` sideband signals, and a
    /// PSS-trajectory summary alone carries the core trajectory
    /// keys (`trajectory`/`trajectorySteps`/`trajectoryPhaseTime`/
    /// `pssPeriodEvaluations`, PSS mode only). The
    /// `experiment.*` tools gain no `pac` trajectory argument
    /// (HB-only, documented deferred, as for `hb`).
    ///
    /// The `pxf` analysis is bounded periodic transfer functions:
    /// the PAC sideband block system solved in turn for each named
    /// probe source about the single-tone HB trajectory at the LO
    /// period (see the `icstudio-spice` `pac` module): `period`,
    /// `harmonics`, `startFrequency`/`stopFrequency`, and `points`
    /// validate exactly as for `pac` (through the same helpers,
    /// every refusal `-32602` naming the field — `period` before
    /// `harmonics` before `inputSources` before `startFrequency`
    /// before `stopFrequency` before `points`, and `pxfSteps`
    /// after `points` — checked before the active-project
    /// `-32003`). `pxfSteps` mirrors `pacSteps`: absent or `0`
    /// keeps the HB trajectory (legacy identity byte-identical),
    /// a positive value selects the PSS trajectory with that many
    /// steps per period (core runtime range
    /// `[4*harmonics+1, 20000]` a named `-32001`; pulse LO only in
    /// PSS mode; shooting cost added). Unlike `pac` there is no default
    /// probe: `inputSources` is required and must be a non-empty
    /// array of non-blank source-name strings (missing, empty,
    /// non-array, a non-string element, and a blank element are all
    /// `-32602` naming `inputSources`, an element refusal naming
    /// its `inputSources[index]`; see
    /// [`required_pxf_input_sources`]), mirroring the `verilogA`
    /// array discipline. Duplicate probes, an over-cap probe count
    /// (more than 8), an unknown source, the graded work cap, and
    /// DC-crossing refusals are deliberately NOT pre-checked here:
    /// they surface as named runtime `-32001` errors from the core
    /// PXF validation / bound-circuit resolution (the `pac`
    /// points-cap precedent, where MCP passes the value through to
    /// the runtime cap). Stray-argument discipline mirrors `pac`,
    /// with the family lists extended to `pxf`: a `period` present
    /// with a legacy analysis is `-32602` naming `period` (now
    /// listing `pxf` among the analyses that take it), a
    /// `harmonics` present with any known analysis other than
    /// `hb`/`pac`/`pxf` is `-32602` naming `harmonics`, and a
    /// `pxfSteps` present with any known analysis other than
    /// `pxf` (including `pac`/`hb`) is `-32602` naming `pxfSteps`.
    /// The existing
    /// adaptive guard rejects `pxf` with `adaptive` as `-32602`
    /// ("adaptive is only supported for tran analysis"), before the
    /// `-32003`, exactly as for `pac`. Accuracy, solver,
    /// temperature, `verilogA`, and package arguments compose
    /// exactly as for `pac` on every branch (schematic,
    /// `parameters`-override flattened, and `netlist`), because all
    /// branches share the one analysis value; a `pxf` summary
    /// carries the `pxf` counters block plus the first probe's
    /// `k = 0` sweep preview, and a persisted run carries the full
    /// `{probe}|<node>|sb{k:+}|mag|` signals for every probe, and
    /// a PSS-trajectory summary alone carries the core trajectory
    /// keys (PSS mode only). Cost
    /// is `probes * points` dense LU solves about one shared
    /// trajectory — HB by default, PSS shooting when `pxfSteps`
    /// is positive (no multi-RHS reuse). The `experiment.*` tools
    /// gain no `pxf` trajectory argument (HB-only, documented
    /// deferred, as for `pac`).
    ///
    /// The `pnoise` analysis is bounded periodic noise: the
    /// one-sided output noise density (V^2/Hz, full cross-term
    /// mode — one adjoint solve per output frequency, with no
    /// noise-source multiplier) about the single-tone HB
    /// trajectory at the LO period (or about a PSS trajectory
    /// when `pnoiseSteps > 0`; see the `icstudio-spice` `pnoise`
    /// module): `period`, `harmonics`, `startFrequency`/
    /// `stopFrequency`, and `points` validate exactly as for
    /// `pac` (through the same helpers, every refusal `-32602`
    /// naming the field — `period` before `harmonics` before
    /// `outputNode` before `startFrequency` before
    /// `stopFrequency` before `points`, and `pnoiseSteps` after
    /// `points` — checked before the active-project `-32003`).
    /// `pnoiseSteps` mirrors `pacSteps`/`pxfSteps`: absent or `0`
    /// keeps the HB trajectory (legacy identity byte-identical),
    /// a positive value selects the PSS trajectory with that many
    /// steps per period (core runtime range
    /// `[4*harmonics+1, 20000]` a named `-32001`; pulse LO only in
    /// PSS mode; shooting cost added). Input referral (the D1
    /// pair referral, SSB-style): the shared `inputSource`
    /// argument also names the pnoise referral probe `p` paired
    /// with the new signed-integer `conversionSideband` argument
    /// `κ`, so the persisted `inputReferred` signal is the full
    /// output density at `f_out` divided by
    /// `|G_{p,κ}(f_in)|^2` at the derived `f_in = f_out - κ*f0`
    /// (unit by probe kind: V^2/Hz for a voltage-source probe,
    /// A^2/Hz for a current-source probe); the summary referral
    /// keys appear only when referral is on, and `outputDensity`
    /// is unchanged by referral. Validation continues the
    /// `pnoise` order after `pnoiseSteps`: `conversionSideband`
    /// is parsed next (a signed integer through
    /// [`optional_i32`]; wrong type, non-integer, or `null` is
    /// `-32602` naming `conversionSideband`), then `inputSource`
    /// resolution (a wrong-typed value is `-32602` naming
    /// `inputSource`). Unlike `pac`, an absent, empty, or
    /// whitespace-only pnoise `inputSource` maps to `None` here
    /// — referral OFF — following the landed `pac` trim check
    /// (`trim().is_empty()`) but with pnoise semantics: there is
    /// no core default-first-source for the referral probe
    /// (`None` = off; `Some("")` would be a blank-probe core
    /// refusal, so the surface never constructs it). An absent
    /// `conversionSideband` with a probe defaults to `0` (the
    /// carrier sideband); a present `conversionSideband` (any
    /// value, including an explicit `0`) without a probe is
    /// `-32602` naming `conversionSideband` requires
    /// `inputSource`, mirroring the core pair rule shape-only.
    /// `|κ| > harmonics`, a non-positive or DC-crossing derived
    /// `f_in`, and a zero forward gain are deliberately NOT
    /// pre-checked here: they surface as named core runtime
    /// `-32001` refusals (the `pac` points-cap philosophy). A
    /// `conversionSideband` present with any other known analysis
    /// is `-32602` naming `conversionSideband` (the `steps`
    /// stray precedent); `inputSource` stray semantics are
    /// unchanged (it is the shared pac/noise/pnoise argument).
    /// The `experiment.*` tools gain their own referral pair
    /// (`pnoiseInputSource`/`pnoiseConversionSideband`, below):
    /// with a probe they measure the pair-referred density, otherwise
    /// the output density only. `outputNode` is optional,
    /// mirroring the landed core `resolve` contract in its
    /// `String` form (the `pac` `inputSource` precedent): an
    /// absent, empty, or whitespace-only value passes through to
    /// the core default (the first non-ground node), while a
    /// wrong-typed value is `-32602` naming `outputNode`. An
    /// unknown node name is deliberately NOT pre-checked here: it
    /// surfaces as the core's named runtime `unknown output node
    /// '<name>'` refusal (`-32001`). White noise plus MOSFET
    /// flicker: resistors are included (thermal; flicker
    /// zero), MOSFETs are included (thermal plus flicker
    /// under the core POST stipulated convention --
    /// shape-then-modulate `n(t) = sqrt(s(t)) y(t)`,
    /// `s(t) = KF |Id(t)|^AF / (Cox L^2)` -- at the
    /// `NoiseParameters` defaults, KF = 1e-25 a representative
    /// reference value, not process data, exactly as the
    /// OP-noise docs state), and Shockley diodes
    /// (shot+thermal) are included with diode flicker zero;
    /// capacitor/inductor/Verilog-A noise is excluded by
    /// name. The `4 k T` prefactors use the circuit-effective
    /// (HB-context) temperature: the passed
    /// `NoiseParameters.temperature_k` is validated but
    /// superseded inside the core, so `temperatureCelsius`
    /// applies through the circuit temperature, not a
    /// noise-parameters temperature knob. Stray-argument discipline
    /// mirrors `pac`/`pxf`, with the family lists extended to
    /// `pnoise`: a `period` present with a legacy analysis is
    /// `-32602` naming `period` (now listing `pnoise` among the
    /// analyses that take it), a `harmonics` present with any
    /// known analysis other than `hb`/`pac`/`pxf`/`pnoise` is
    /// `-32602` naming `harmonics`, and a `pnoiseSteps` present
    /// with any known analysis other than `pnoise` (including
    /// `pac`/`pxf`/`hb`) is `-32602` naming `pnoiseSteps`;
    /// `outputNode` is shared with `noise` (a pre-existing
    /// argument), so it gains no stray change. The existing
    /// adaptive guard rejects `pnoise` with `adaptive` as
    /// `-32602` ("adaptive is only supported for tran analysis"),
    /// before the `-32003`, exactly as for `pac`. Accuracy,
    /// solver, temperature, `verilogA`, and package arguments
    /// compose exactly as for `pac` on every branch (schematic,
    /// `parameters`-override flattened, and `netlist`), because
    /// all branches share the one analysis value; a `pnoise`
    /// summary carries the `pnoise` counters block plus the
    /// single `outputDensity` (V^2/Hz) sweep preview, and a
    /// persisted run carries the same single `outputDensity`
    /// signal over the output-frequency axis, and a
    /// PSS-trajectory summary alone carries the core trajectory
    /// keys (PSS mode only). Cost is one adjoint LU per output
    /// point about one shared trajectory — HB by default, PSS
    /// shooting when `pnoiseSteps` is positive. The
    /// `experiment.*` tools accept `pnoiseSteps` (as `pac`/`pxf`
    /// accept `pacSteps`/`pxfSteps`), selecting a PSS trajectory
    /// when positive; HB-only experiments run at the same defaults
    /// (MOSFET flicker included).
    ///
    /// Autonomous trajectory selection (`autonomous`, shared by
    /// `pac`/`pxf`/`pnoise` only): a boolean parsed like
    /// `adaptive` (through [`optional_bool`] beside it, before the
    /// active-project `-32003`); a wrong-typed value (including
    /// `null`) is `-32602` naming `autonomous`. `true` selects the
    /// autonomous PSS shooting trajectory
    /// (`PacTrajectory::PssAutonomous`) at the mode's steps
    /// (`pacSteps`/`pxfSteps`/`pnoiseSteps`): `period` is then only
    /// the initial-period guess, the solved period echoes in the
    /// `pac`/`pxf`/`pnoise` block's `period` field, and the
    /// trajectory keys read `"trajectory":"pss-autonomous"`.
    /// Steps are required in effect: `true` with the mode's steps
    /// absent/`0` is deliberately NOT pre-checked here -- the core
    /// steps floor (`4*harmonics+1 <= steps <= 20000`), the rho
    /// guard (`rho >= 3e-2` at the solved harmonics), and the
    /// trajectory work cap surface as named runtime `-32001`
    /// refusals (the `points`-cap philosophy: MCP checks shape
    /// only). An explicit `false` (or absent) is the legacy
    /// HB/driven-PSS behaviour byte-identically on every branch
    /// and is admitted for any analysis; `true` on any other known
    /// analysis is the stray-argument `-32602` naming `autonomous`
    /// in the guard region above (never silently ignored).
    /// Threading: the schematic branch builds through the
    /// trailing `autonomous` parameter of
    /// `SimulationRequest::pac`/`pxf`/`pnoise`, while the
    /// `netlist` and `parameters`-override branches consume the
    /// same `Analysis` value carrying the field, and typed
    /// source-name resolution (below) is unchanged. PNoise
    /// referral composes with autonomous: a probe plus
    /// `conversionSideband` is admitted alongside `true`, with
    /// the derived-axis rho guard applied at the solved `f0` in
    /// the core. The `experiment.*` tools wire the same selection
    /// per mode through `pacAutonomous`/`pxfAutonomous`/
    /// `pnoiseAutonomous` (each requiring its mode's steps key
    /// present and positive at validation, with the guess-period
    /// DC-crossing mirrors skipped when true), while a stray bare
    /// `autonomous` there remains the top-level unknown-field
    /// `-32602` (the experiment tools never accepted that name);
    /// absent/`false` keeps every legacy descriptor and run id
    /// unchanged.
    ///
    /// Typed source-name resolution (shared with the
    /// `experiment.*` arms' [`resolve_bound_supply_source`]): on
    /// the plain stored-schematic branch and on the
    /// `parameters`-override branch, every caller-named source
    /// field -- a DC sweep's `source`, a non-empty `inputSource`
    /// (after trim) for `pac`/`noise`, each `inputSources` entry
    /// for `pxf`, and a pnoise referral probe (`Analysis::Pnoise`
    /// `input_source` when `Some`, which by construction is
    /// already the trim-checked non-blank name) -- is resolved
    /// against the bound circuit's independent-source element
    /// names before the request runs, exactly as the CLI
    /// `simulate` pac/pxf arms resolve each typed name through
    /// `source_circuit`/`resolve_independent_source`
    /// (`icstudio-cli` `lib.rs`, pac/pxf arms) (see
    /// [`resolve_schematic_input_source`] /
    /// [`resolve_analysis_source_names`], sharing
    /// [`resolve_bound_supply_source`]'s candidate rule and
    /// decision): an exact bound name wins verbatim, else the
    /// unique bound match resolves to that bound name, so a typed
    /// schematic instance name (`APROBE`) and its flattened bound
    /// name (`V_APROBE`) build the identical resolved analysis
    /// and therefore the same run id, on either branch. An
    /// ambiguous instance-path match is a named `-32001`
    /// (`ambiguous independent source '<name>'; matches: ...`,
    /// the CLI wording) before anything runs. A name with no
    /// match passes through verbatim instead of being pre-refused
    /// here: a truly unknown name reaches the core and surfaces
    /// its named runtime `unknown independent source '<name>'`
    /// refusal (`-32001`), rather than the CLI simulate arm's
    /// pre-refusal with an available list. An empty or
    /// whitespace-only `pac` `inputSource` skips resolution
    /// entirely and keeps the core first-source default, and
    /// duplicate entries (including duplicates created by
    /// resolution) pass through to the core's named duplicate
    /// refusal. An absent/blank pnoise `inputSource` is already
    /// `None` (referral off) at parse time, so it never reaches
    /// resolution and never selects a default probe. The
    /// `netlist` branch alone is unchanged by this resolution:
    /// its names are the deck's own bound-form element names, so
    /// it keeps consuming the analysis value as built above. If
    /// the bound circuit cannot be loaded for resolution on the
    /// plain branch, the typed names likewise pass through
    /// verbatim and the shared schematic entry surfaces its
    /// original named error unchanged.
    ///
    /// The optional `parameters` object (parameter name to string value)
    /// overrides schematic parameters for this run only, mirroring the CLI
    /// `simulate --param` discipline: it is a named `-32602` refusal with
    /// `netlist`, and with `name` the stored schematic is loaded, copied via
    /// [`Schematic::with_overridden_parameters`], flattened over the project
    /// library, and run through `run_netlist_simulation_with_supply_verilog_a_and_device_package`
    /// under this tool's own `accuracy`/`solver`/`adaptive`/`persist`
    /// arguments (the CLI's overridden runs hard-code moderate accuracy
    /// because the CLI has no accuracy option; MCP honours the caller's).
    /// The stored schematic is never modified. Absent or empty
    /// `parameters` takes the existing schematic-mode path unchanged.
    ///
    /// The optional `verilogA` array of file-path strings supplies
    /// companion Verilog-A module files (one module per file, bounded
    /// subset -- see the `icstudio-spice` `veriloga` module docs), bound
    /// through the spice binder's X-spelling registry: a netlist instance
    /// `X1 <node>... <module-name>` whose model name matches a loaded
    /// module binds as that module (no instance parameter overrides in
    /// v1; declared defaults apply). This mirrors the CLI `--verilog-a`
    /// discipline exactly: it is a named `-32602` refusal for a plain
    /// stored-schematic run (`name` without `parameters`), and it is
    /// threaded into both netlist-based executions -- the `netlist`
    /// branch and the `parameters`-override branch, which flattens to a
    /// netlist -- via `run_netlist_simulation_with_supply_verilog_a_and_device_package`;
    /// MCP resolves no sources separately (the wrapper's bound circuit
    /// resolves DC/noise sources), so no other bind needs the registry.
    /// A wrong-typed `verilogA` (non-array, or a non-string entry) and an
    /// escaping or absolute companion path are `-32602` naming
    /// `verilogA`, checked before the active-project `-32003`; each file
    /// is read and parsed (missing/unreadable, parse error verbatim, or
    /// a duplicate module name across files) as a named `-32001` before
    /// any simulation, so nothing is persisted on failure. Absent or
    /// empty `verilogA` is an empty registry and keeps the legacy
    /// wrapper call (and run identity) byte-identically.
    ///
    /// Deck `.lib`/`D`/`NMOS`/`PMOS` extraction in `netlist` decks:
    /// `icstudio_spice::expand_lib_directives` expands `.lib <file> <section>`
    /// and `.include <file>` relative to the netlist's parent directory, and
    /// `icstudio_spice::extract_deck_models` claims `D`, level-1 `NMOS`/`PMOS`,
    /// and BSIM4 (`LEVEL=54`, `VERSION=4.0..=4.8`) `.model` cards before
    /// structural parsing. `icstudio_spice::merge_extracted_models` folds
    /// them into the selected model package (`DeviceModel::Diode`,
    /// `DeviceModel::Level1`, `DeviceModel::Bsim4`); invalid cards, missing
    /// libraries/sections, and duplicate or colliding model names are `-32001`
    /// invalid-netlist errors before simulation, while other `.model` types
    /// stay left for the structural parser to reject. Extracted diode cards
    /// also feed the netlist branch's run-identity fold so differing cards
    /// never collide in persisted runs.
    ///
    /// Structural `DevicePackage` selection and threading: the
    /// resolved structural package is threaded as `Some(package)` into
    /// the package-aware spice entries on every branch -- schematic
    /// mode's `run_simulation_with_accuracy_and_device_package`, and
    /// the `netlist`/`parameters` branches'
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package`
    /// (the `parameters` branch also flattens via
    /// `netlist_with_package`) -- so primitive parameter validation
    /// fires from MCP with the shared validator's verbatim message.
    /// A validation failure is a runtime failure (`-32001`, naming
    /// the instance, parameter, and expected form) before any
    /// binding, and nothing is persisted. The package is
    /// validation-only in spice and is not folded into the run
    /// identity, so every passing design keeps byte-identical run ids
    /// and summaries. The `experiment.*` arms select the same way
    /// through their own `devicePackage`/`pdkRegistry` arguments
    /// (resolved once per call, threaded the same way through their
    /// flatten and measure/persist runs, with per-arm error routing
    /// unchanged: per-corner/sample slots, optimize objective
    /// failure, or the sensitivity whole-call `-32001`);
    /// measure-first persistence is preserved, so a validation
    /// failure stores no run. Absent there keeps the shared default
    /// scaffold byte-identically; the GUI experiment arms keep that
    /// default (out of scope for this selection).
    ///
    /// Selection: neither new argument resolves the structural package
    /// through the legacy `package` argument (default `sky130_style`,
    /// validated against the spice resolver), exactly as before.
    /// `devicePackage` alone resolves through the same spice resolver
    /// ([`device_package`]); an unknown scaffold name is `-32602`
    /// (`invalid 'devicePackage': unknown device package '<name>';
    /// expected 'sky130_style' or 'gf180_style'`, mirroring
    /// `modelPackage`'s wording) and it also names the binding package
    /// of the schematic request, superseding `package` for this call.
    /// `pdkRegistry` together with `devicePackage` instead discovers
    /// the registry directory (a path relative to the active project,
    /// validated like `netlist` before the `-32003`) with
    /// [`icstudio_pdk::PdkPackRegistry::discover`], opens the named
    /// pack, and converts it with
    /// [`icstudio_pdk::PdkPack::to_device_package`] as the structural
    /// package, superseding both scaffold selections for validation
    /// while binding still resolves through the `package` scaffold (a
    /// pack name is not a built-in binding name). `pdkRegistry`
    /// without `devicePackage` is `-32602` naming the missing partner
    /// (the `pdk.importSymbols` both-or-neither rule); a missing or
    /// unreadable registry and an unknown pack are `-32001` with the
    /// pack crate's wording verbatim, before any simulation. This
    /// makes min/max *bounds* enforcement reachable via MCP: the
    /// `sky130_style`/`gf180_style` scaffolds define unbounded `w`/`l`
    /// numbers, but a pack may bound them.
    pub(crate) fn simulate_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match optional_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let netlist_arg = match optional_string(arguments, "netlist") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        match (&name, &netlist_arg) {
            (Some(_), Some(_)) => {
                return error_response(
                    id,
                    -32602,
                    "simulate accepts either 'name' or 'netlist', not both",
                );
            }
            (None, None) => {
                return error_response(
                    id,
                    -32602,
                    "simulate requires either 'name' (stored schematic) or 'netlist' \
                     (SPICE netlist path relative to the active project)",
                );
            }
            _ => {}
        }
        if let Some(path) = &netlist_arg
            && let Err(message) = validate_netlist_path(path)
        {
            return error_response(id, -32602, &message);
        }
        // The structural selection arguments, validated here -- before
        // the active-project `-32003`, like `netlist` -- mirroring the
        // `pdk.importSymbols` discipline: wrong-typed values name the
        // argument, `pdkRegistry` must be a project-relative directory
        // path, and the pair is both-or-neither in the registry
        // direction (`pdkRegistry` requires `devicePackage`; a
        // `devicePackage` alone is the scaffold selection below). A
        // scaffold name given without a registry is also resolved here,
        // so an unknown name is `-32602` naming `devicePackage` in the
        // `modelPackage` wording; with a registry the name is a pack
        // name and is only checked against the registry after the
        // active-project check.
        let device_package_arg = match optional_string(arguments, "devicePackage") {
            Ok(name) => name,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'devicePackage': {message}; expected a string"),
                );
            }
        };
        if device_package_arg.as_deref() == Some("") {
            return error_response(
                id,
                -32602,
                "invalid 'devicePackage': 'devicePackage' must not be empty",
            );
        }
        let pdk_registry_arg = match optional_string(arguments, "pdkRegistry") {
            Ok(path) => path,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'pdkRegistry': {message}; expected a string"),
                );
            }
        };
        if let Some(path) = &pdk_registry_arg
            && let Err(message) = validate_pdk_registry_path(path)
        {
            return error_response(id, -32602, &message);
        }
        match (&pdk_registry_arg, &device_package_arg) {
            (Some(_), None) => {
                return error_response(
                    id,
                    -32602,
                    "invalid 'pdkRegistry': 'pdkRegistry' requires devicePackage",
                );
            }
            (None, Some(name)) if device_package(name).is_none() => {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "invalid 'devicePackage': unknown device package '{name}'; \
                         expected 'sky130_style' or 'gf180_style'"
                    ),
                );
            }
            _ => {}
        }
        let verilog_a_paths = match optional_string_array(arguments, "verilogA") {
            Ok(paths) => paths,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "invalid 'verilogA': {message}; expected an array of file \
                         path strings"
                    ),
                );
            }
        };
        for path in &verilog_a_paths {
            if let Err(message) = validate_verilog_a_path(path) {
                return error_response(id, -32602, &message);
            }
        }
        let parameters = match optional_string_map(arguments, "parameters") {
            Ok(parameters) => parameters,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "invalid 'parameters': {message}; expected an object mapping \
                         parameter names to string values"
                    ),
                );
            }
        };
        if !parameters.is_empty() && netlist_arg.is_some() {
            return error_response(
                id,
                -32602,
                "simulate 'parameters' requires 'name' (stored schematic); \
                 it cannot be used with 'netlist'",
            );
        }
        // Mirrors the CLI `--verilog-a` refusal exactly: a plain
        // stored-schematic run has no netlist binder to thread a
        // Verilog-A registry through, while the `parameters`-override
        // path flattens to a netlist and shares the binder. An empty
        // array counts as absent, as on the CLI.
        if !verilog_a_paths.is_empty() && name.is_some() && parameters.is_empty() {
            return error_response(
                id,
                -32602,
                "simulate 'verilogA' cannot be used with 'name' alone; \
                 use 'netlist' (or 'name' with 'parameters')",
            );
        }
        let analysis = match required_string(arguments, "analysis") {
            Ok(analysis) => analysis,
            Err(message) => return error_response(id, -32602, &message),
        };
        // `period` belongs to `pss`, `pss-auto`, `hb`, `pac`,
        // `pxf`, and `pnoise` alone, and `harmonics` to `hb`,
        // `pac`, `pxf`, and `pnoise` alone: present with a known
        // analysis that does not take
        // them, either is refused by name here (before the
        // `-32003`), mirroring the CLI's refusal of a leftover
        // `--period` (stray arguments are rejected, never silently
        // ignored). An unknown analysis name falls through to the
        // unsupported-analysis refusal below.
        if matches!(analysis.as_str(), "op" | "dc" | "tran" | "ac" | "noise")
            && arguments.get("period").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'period': 'period' is only supported for pss, pss-auto, hb, pac, and pxf analysis, plus pnoise",
            );
        }
        if matches!(
            analysis.as_str(),
            "op" | "dc" | "tran" | "ac" | "noise" | "pss" | "pss-auto"
        ) && arguments.get("harmonics").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'harmonics': 'harmonics' is only supported for hb, pac, and pxf analysis, plus pnoise",
            );
        }
        // `pacSteps`/`pxfSteps`/`pnoiseSteps` are analysis-specific
        // like `period`/`harmonics` above: present with any other
        // known analysis (including each other and `hb`), any of
        // them is refused by name here (before the `-32003`), never
        // silently ignored. An unknown analysis name falls
        // through to the unsupported-analysis refusal below.
        if analysis.as_str() != "pac"
            && matches!(
                analysis.as_str(),
                "op" | "dc"
                    | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pxf"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("pacSteps").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'pacSteps': 'pacSteps' is only supported for pac analysis",
            );
        }
        if analysis.as_str() != "pxf"
            && matches!(
                analysis.as_str(),
                "op" | "dc"
                    | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("pxfSteps").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'pxfSteps': 'pxfSteps' is only supported for pxf analysis",
            );
        }
        if analysis.as_str() != "pnoise"
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb" | "pac" | "pxf" | "ac" | "noise"
            )
            && arguments.get("pnoiseSteps").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'pnoiseSteps': 'pnoiseSteps' is only supported for pnoise analysis",
            );
        }
        // `conversionSideband` is pnoise-only like `pnoiseSteps`
        // above (the D1 referral pair's sideband): present with
        // any other known analysis, it is refused by name here
        // (before the `-32003`), never silently ignored. An
        // unknown analysis name falls through to the
        // unsupported-analysis refusal below.
        if analysis.as_str() != "pnoise"
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb" | "pac" | "pxf" | "ac" | "noise"
            )
            && arguments.get("conversionSideband").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'conversionSideband': 'conversionSideband' is only supported \
                 for pnoise analysis",
            );
        }
        // `autonomous` is pac/pxf/pnoise-only when true (the
        // autonomous-PSS trajectory selection, see the tool docs):
        // `true` present with any other known analysis is refused
        // by name here (before the `-32003`), never silently
        // ignored. Unlike the presence-keyed guards above, an
        // explicit `false` is admitted for every analysis as the
        // legacy no-op (and a wrong-typed value is not this guard's
        // concern: the boolean parse beside `adaptive` below
        // refuses it naming `autonomous`). An unknown analysis
        // name falls through to the unsupported-analysis refusal.
        if !matches!(analysis.as_str(), "pac" | "pxf" | "pnoise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb" | "ac" | "noise"
            )
            && arguments.get("autonomous") == Some(&JsonValue::Bool(true))
        {
            return error_response(
                id,
                -32602,
                "invalid 'autonomous': 'autonomous' is only supported for pac, pxf, \
                 and pnoise analysis",
            );
        }
        // Every other analysis-specific field is stray-guarded the
        // same way: the fields each analysis arm below reads are
        // `dc`'s `source`/`start`/`stop`/`step`, `tran`'s `stopTime`
        // (plus `timeStep` with `pss`/`pss-auto`), and the shared
        // `startFrequency`/`stopFrequency`/`points` of `ac`, `pac`,
        // `pxf`, `pnoise`, and `noise`, `outputNode` of `noise` and
        // `pnoise`, `inputSource` of `pac`, `pnoise`, and `noise`,
        // and `pxf`'s `inputSources`. Present with any other known
        // analysis, each is refused by name here (before the
        // `-32003`), never silently ignored. An unknown analysis
        // name falls through to the unsupported-analysis refusal.
        if analysis.as_str() != "dc"
            && matches!(
                analysis.as_str(),
                "op" | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pxf"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("source").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'source': 'source' is only supported for dc analysis",
            );
        }
        if analysis.as_str() != "dc"
            && matches!(
                analysis.as_str(),
                "op" | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pxf"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("start").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'start': 'start' is only supported for dc analysis",
            );
        }
        if analysis.as_str() != "dc"
            && matches!(
                analysis.as_str(),
                "op" | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pxf"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("stop").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'stop': 'stop' is only supported for dc analysis",
            );
        }
        if analysis.as_str() != "dc"
            && matches!(
                analysis.as_str(),
                "op" | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pxf"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("step").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'step': 'step' is only supported for dc analysis",
            );
        }
        if !matches!(analysis.as_str(), "tran" | "pss" | "pss-auto")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "hb" | "pac" | "pxf" | "pnoise" | "ac" | "noise"
            )
            && arguments.get("timeStep").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'timeStep': 'timeStep' is only supported for tran, pss, and pss-auto analysis",
            );
        }
        if analysis.as_str() != "tran"
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "pss" | "pss-auto" | "hb" | "pac" | "pxf" | "pnoise" | "ac" | "noise"
            )
            && arguments.get("stopTime").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'stopTime': 'stopTime' is only supported for tran analysis",
            );
        }
        if !matches!(analysis.as_str(), "ac" | "pac" | "pxf" | "pnoise" | "noise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb"
            )
            && arguments.get("startFrequency").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'startFrequency': 'startFrequency' is only supported for ac, pac, pxf, pnoise, and noise analysis",
            );
        }
        if !matches!(analysis.as_str(), "ac" | "pac" | "pxf" | "pnoise" | "noise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb"
            )
            && arguments.get("stopFrequency").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'stopFrequency': 'stopFrequency' is only supported for ac, pac, pxf, pnoise, and noise analysis",
            );
        }
        if !matches!(analysis.as_str(), "ac" | "pac" | "pxf" | "pnoise" | "noise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb"
            )
            && arguments.get("points").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'points': 'points' is only supported for ac, pac, pxf, pnoise, and noise analysis",
            );
        }
        if !matches!(analysis.as_str(), "noise" | "pnoise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb" | "pac" | "pxf" | "ac"
            )
            && arguments.get("outputNode").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'outputNode': 'outputNode' is only supported for noise and pnoise analysis",
            );
        }
        if !matches!(analysis.as_str(), "pac" | "pnoise" | "noise")
            && matches!(
                analysis.as_str(),
                "op" | "dc" | "tran" | "pss" | "pss-auto" | "hb" | "pxf" | "ac"
            )
            && arguments.get("inputSource").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'inputSource': 'inputSource' is only supported for pac, pnoise, and noise analysis",
            );
        }
        if analysis.as_str() != "pxf"
            && matches!(
                analysis.as_str(),
                "op" | "dc"
                    | "tran"
                    | "pss"
                    | "pss-auto"
                    | "hb"
                    | "pac"
                    | "pnoise"
                    | "ac"
                    | "noise"
            )
            && arguments.get("inputSources").is_some()
        {
            return error_response(
                id,
                -32602,
                "invalid 'inputSources': 'inputSources' is only supported for pxf analysis",
            );
        }
        let package_name = match optional_string(arguments, "package") {
            Ok(Some(package)) => package,
            Ok(None) => "sky130_style".to_string(),
            Err(message) => return error_response(id, -32602, &message),
        };
        if device_package(&package_name).is_none() {
            return error_response(
                id,
                -32602,
                &format!(
                    "unknown device package '{package_name}'; expected 'sky130_style' or 'gf180_style'"
                ),
            );
        }
        // The scaffold the schematic request binds through: a
        // `devicePackage` scaffold name supersedes `package` when no
        // registry is involved; with a registry the pack validates but
        // binding still resolves through `package` (a pack name is not
        // a built-in binding name). The scaffold structural package
        // itself is resolved now except in the registry case, which is
        // deferred until after the active-project check below (it needs
        // the active root); `None` marks exactly that deferred case.
        let binding_package_name = match (&pdk_registry_arg, &device_package_arg) {
            (Some(_), Some(_)) => package_name.clone(),
            (_, Some(name)) => name.clone(),
            _ => package_name.clone(),
        };
        let scaffold_structural_package = if pdk_registry_arg.is_some() {
            None
        } else if let Some(name) = &device_package_arg {
            device_package(name)
        } else {
            device_package(&package_name)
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
        let accuracy = match optional_string(arguments, "accuracy") {
            Ok(Some(name)) => match AccuracyMode::parse(&name) {
                Some(mode) => mode,
                None => {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "unknown accuracy mode '{name}'; expected 'liberal', 'moderate', or 'conservative'"
                        ),
                    );
                }
            },
            Ok(None) => AccuracyMode::Moderate,
            Err(message) => return error_response(id, -32602, &message),
        };
        let solver = match optional_string(arguments, "solver") {
            Ok(Some(name)) => match SolverKind::parse(&name) {
                Some(kind) => kind,
                None => {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "unknown solver '{name}'; expected 'dense', 'sparse', or 'sparse-lu'"
                        ),
                    );
                }
            },
            Ok(None) => SolverKind::SparseLu,
            Err(message) => return error_response(id, -32602, &message),
        };
        let adaptive_arg = match optional_bool_option(arguments, "adaptive") {
            Ok(adaptive) => adaptive,
            Err(message) => return error_response(id, -32602, &message),
        };
        // `autonomous`, parsed exactly like `adaptive` above (the
        // boolean precedent) but naming the field on a wrong type:
        // absent/`false` is the legacy trajectory selection for
        // every analysis, and the stray-`true` guard in the guard
        // region has already refused `true` on a non-pac/pxf/pnoise
        // analysis. The pac/pxf/pnoise arms below consume this one
        // value into their `Analysis` fields; the steps floor, rho
        // guard, and trajectory work cap are deliberately NOT
        // checked here (core runtime `-32001`, see the tool docs).
        let autonomous = match optional_bool(arguments, "autonomous") {
            Ok(autonomous) => autonomous,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'autonomous': {message}; expected a boolean"),
                );
            }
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
            "tran" => {
                let time_step = match required_number(arguments, "timeStep") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let stop_time = match required_number(arguments, "stopTime") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Tran {
                    time_step,
                    stop_time,
                }
            }
            "pss" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let time_step = match required_positive_finite_number(arguments, "timeStep") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Pss { period, time_step }
            }
            "pss-auto" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let time_step = match required_positive_finite_number(arguments, "timeStep") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // `timeStep` is the step divisor: the fixed step count
                // per period is `round(period / timeStep)`, exactly as
                // `SimulationRequest::pss_autonomous` carries it (the
                // schematic branch builds through that builder below).
                // The shared [`pss_autonomous_steps_per_period`] owns
                // the raw-ratio and `u32`-fit discipline for this arm
                // and the `experiment.*` autonomous pair alike.
                let steps = match pss_autonomous_steps_per_period(
                    period, time_step, "period", "timeStep",
                ) {
                    Ok(steps) => steps,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::PssAutonomous {
                    initial_period: period,
                    steps_per_period: steps,
                }
            }
            "hb" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let harmonics = match required_hb_harmonics(arguments) {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Hb { period, harmonics }
            }
            "pac" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let harmonics = match required_hb_harmonics(arguments) {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // Optional, mirroring the landed core `resolve`
                // contract: an absent or empty `input_source`
                // selects the first independent source, so the
                // empty string passes through to the core; a
                // wrong-typed value is refused naming the field.
                let input_source = match optional_string(arguments, "inputSource") {
                    Ok(source) => source.unwrap_or_default(),
                    Err(message) => {
                        return error_response(
                            id,
                            -32602,
                            &format!("invalid 'inputSource': {message}; expected a string"),
                        );
                    }
                };
                let start_frequency =
                    match required_positive_finite_number(arguments, "startFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let stop_frequency =
                    match required_positive_finite_number(arguments, "stopFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let points = match required_usize(arguments, "points") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // After `points`, mirroring the validation order:
                // absent/`0` is the HB legacy trajectory, positive
                // is the PSS trajectory step count (core range
                // enforced at run time).
                let trajectory_steps = match optional_trajectory_steps(arguments, "pacSteps") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Pac {
                    period,
                    harmonics,
                    input_source,
                    start_frequency,
                    stop_frequency,
                    points,
                    trajectory_steps,
                    // Parsed beside `adaptive` above; `false` is
                    // the legacy trajectory byte-identically, and
                    // `true` with steps absent/`0` reaches the core
                    // steps floor as a named runtime refusal.
                    autonomous,
                }
            }
            "pxf" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let harmonics = match required_hb_harmonics(arguments) {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // Required with no default, unlike `pac`'s optional
                // `inputSource`: shape only here (non-empty array of
                // non-blank strings); duplicate / over-cap / unknown
                // probes are core runtime refusals (see the doc
                // above).
                let input_sources = match required_pxf_input_sources(arguments) {
                    Ok(sources) => sources,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let start_frequency =
                    match required_positive_finite_number(arguments, "startFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let stop_frequency =
                    match required_positive_finite_number(arguments, "stopFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let points = match required_usize(arguments, "points") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // After `points`, exactly as for `pac` (see above).
                let trajectory_steps = match optional_trajectory_steps(arguments, "pxfSteps") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Pxf {
                    period,
                    harmonics,
                    input_sources,
                    start_frequency,
                    stop_frequency,
                    points,
                    trajectory_steps,
                    // As for `pac` (see above): parsed beside
                    // `adaptive`; core floors/guards at run time.
                    autonomous,
                }
            }
            "pnoise" => {
                let period = match required_positive_finite_number(arguments, "period") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let harmonics = match required_hb_harmonics(arguments) {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // Optional, mirroring the landed core `resolve`
                // contract in its `String` form (the `pac`
                // `inputSource` precedent): an absent, empty, or
                // blank `output_node` selects the first
                // non-ground node, so the empty string passes
                // through to the core; a wrong-typed value is
                // refused naming the field.
                let output_node = match optional_string(arguments, "outputNode") {
                    Ok(node) => node.unwrap_or_default(),
                    Err(message) => {
                        return error_response(
                            id,
                            -32602,
                            &format!("invalid 'outputNode': {message}; expected a string"),
                        );
                    }
                };
                let start_frequency =
                    match required_positive_finite_number(arguments, "startFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let stop_frequency =
                    match required_positive_finite_number(arguments, "stopFrequency") {
                        Ok(value) => value,
                        Err(message) => return error_response(id, -32602, &message),
                    };
                let points = match required_usize(arguments, "points") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // After `points`, exactly as for `pac`/`pxf` (see
                // above): absent/`0` is the HB legacy trajectory,
                // positive is the PSS trajectory step count (core
                // range enforced at run time).
                let trajectory_steps = match optional_trajectory_steps(arguments, "pnoiseSteps") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                // After `pnoiseSteps`, the referral pair (see the
                // tool docs): `conversionSideband` is a signed
                // integer (absent = the `0` carrier default when a
                // probe is named); its presence is remembered
                // because a present sideband (any value, including
                // an explicit `0`) without a probe is refused
                // below, mirroring the core pair rule shape-only.
                // `|κ| > harmonics` is deliberately NOT checked
                // here: it is a named core runtime refusal.
                let conversion_sideband_present = arguments.get("conversionSideband").is_some();
                let conversion_sideband = match optional_i32(arguments, "conversionSideband") {
                    Ok(value) => value.unwrap_or(0),
                    Err(message) => {
                        return error_response(
                            id,
                            -32602,
                            &format!(
                                "invalid 'conversionSideband': {message}; expected a \
                                 signed integer"
                            ),
                        );
                    }
                };
                // Then `inputSource` resolution: unlike `pac`,
                // where an absent/empty (including
                // whitespace-only, per the core `trim().is_empty()`
                // check) value passes through to the core
                // first-source default, pnoise has no default
                // referral probe — absent, empty, and
                // whitespace-only all map to `None` (referral off)
                // explicitly here, so the core never sees
                // `Some("")` (its blank-probe refusal). A
                // wrong-typed value is refused naming the field,
                // exactly as for `pac`.
                let input_source = match optional_string(arguments, "inputSource") {
                    Ok(source) => source.filter(|source| !source.trim().is_empty()),
                    Err(message) => {
                        return error_response(
                            id,
                            -32602,
                            &format!("invalid 'inputSource': {message}; expected a string"),
                        );
                    }
                };
                if conversion_sideband_present && input_source.is_none() {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "invalid 'conversionSideband': 'conversionSideband' requires \
                             inputSource; conversionSideband = {conversion_sideband} is \
                             present while inputSource is absent or blank; name the \
                             independent source element to drive with a unit phasor for \
                             the referral (inputSource), or omit conversionSideband for \
                             referral off"
                        ),
                    );
                }
                Analysis::Pnoise {
                    period,
                    harmonics,
                    output_node,
                    start_frequency,
                    stop_frequency,
                    points,
                    trajectory_steps,
                    input_source,
                    conversion_sideband,
                    // As for `pac` (see above), trailing after the
                    // referral pair: referral composes with
                    // `autonomous` (the derived-axis rho guard is
                    // applied at the solved `f0` in the core).
                    autonomous,
                }
            }
            "ac" => {
                let start_frequency = match required_number(arguments, "startFrequency") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let stop_frequency = match required_number(arguments, "stopFrequency") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let points = match required_usize(arguments, "points") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Ac {
                    start_frequency,
                    stop_frequency,
                    points,
                }
            }
            "noise" => {
                let start_frequency = match required_number(arguments, "startFrequency") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let stop_frequency = match required_number(arguments, "stopFrequency") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let points = match required_usize(arguments, "points") {
                    Ok(value) => value,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let output_node = match optional_string(arguments, "outputNode") {
                    Ok(node) => node,
                    Err(message) => return error_response(id, -32602, &message),
                };
                let input_source = match optional_string(arguments, "inputSource") {
                    Ok(source) => source,
                    Err(message) => return error_response(id, -32602, &message),
                };
                Analysis::Noise {
                    start_frequency,
                    stop_frequency,
                    points,
                    output_node,
                    input_source,
                }
            }
            other => {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "unsupported analysis '{other}'; expected 'op', 'dc', 'tran', 'ac', 'noise', 'pss', 'pss-auto', 'hb', 'pac', 'pxf', or 'pnoise'"
                    ),
                );
            }
        };
        let adaptive = match adaptive_arg {
            Some(true) if analysis.name() != "tran" => {
                return error_response(id, -32602, "adaptive is only supported for tran analysis");
            }
            Some(explicit) => explicit,
            None => analysis.name() == "tran",
        };
        let temperature_k = match optional_temperature_k(arguments) {
            Ok(temperature_k) => temperature_k,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The final structural package (see the selection docs above):
        // the scaffold resolved before the active-project check, or --
        // in the deferred registry case -- the named pack under the
        // project-relative registry directory, converted through
        // `to_device_package`. Registry failures are `-32001` with the
        // pack crate's wording verbatim, raised before any simulation
        // (and before the companion files below are read), so nothing
        // is persisted on failure.
        let structural_package = if let Some(package) = scaffold_structural_package {
            package
        } else if let (Some(path), Some(name)) = (&pdk_registry_arg, &device_package_arg) {
            let registry_root = active.join(Path::new(path));
            let registry = match icstudio_pdk::PdkPackRegistry::discover(&registry_root) {
                Ok(registry) => registry,
                Err(error) => return error_response(id, -32001, &error.to_string()),
            };
            let pack = match registry.open(name) {
                Ok(pack) => pack,
                Err(error) => return error_response(id, -32001, &error.to_string()),
            };
            match pack.to_device_package() {
                Ok(package) => package,
                Err(error) => return error_response(id, -32001, &error.to_string()),
            }
        } else {
            // Unreachable by construction: the scaffold selections
            // above are all validated `Some`, and the only `None` case
            // is the registry pair, which the branch above handles.
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown device package '{package_name}'; expected 'sky130_style' or 'gf180_style'"
                ),
            );
        };
        // Companion files are read, parsed, and duplicate-checked before
        // any simulation (and before either netlist branch reads its
        // target), so a bad `verilogA` file never starts a run and
        // persists nothing. Empty when `verilogA` is absent or empty:
        // both branches below then thread the empty registry (which
        // folds nothing into the run identity) through the
        // package-aware entry.
        let verilog_a_registry = match load_verilog_a_registry(active, &verilog_a_paths) {
            Ok(registry) => registry,
            Err(message) => return error_response(id, -32001, &message),
        };
        if let Some(path) = &netlist_arg {
            let file = active.join(Path::new(path));
            let text = match std::fs::read_to_string(&file) {
                Ok(text) => text,
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("cannot read netlist '{path}': {error}"),
                    );
                }
            };
            let base_dir = file
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty());
            let expanded = match icstudio_spice::expand_lib_directives(&text, base_dir) {
                Ok(expanded) => expanded,
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("invalid netlist '{path}': {error}"),
                    );
                }
            };
            let extracted = match icstudio_spice::extract_deck_models(&expanded) {
                Ok(extracted) => extracted,
                Err(message) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("invalid netlist '{path}': {message}"),
                    );
                }
            };
            let netlist = match parse_netlist_text(&extracted.cleaned_text) {
                Ok(netlist) => netlist,
                Err(message) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("invalid netlist '{path}': {message}"),
                    );
                }
            };
            let Some(models) = device_model_package(&model_package_name) else {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                    ),
                );
            };
            let models = match icstudio_spice::merge_extracted_models(models, &extracted) {
                Ok(models) => models,
                Err(message) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("invalid netlist '{path}': {message}"),
                    );
                }
            };
            let top = netlist.top().to_string();
            return match icstudio_spice::simulate::run_netlist_simulation_with_supply_verilog_a_and_device_package_and_diode_models(
                active,
                &netlist,
                &top,
                &models,
                &analysis,
                accuracy,
                persist,
                solver,
                adaptive,
                temperature_k,
                None,
                0.0,
                &verilog_a_registry,
                Some(&structural_package),
                &extracted.diodes,
            ) {
                Ok(summary) => tool_result(id, &summary.to_json()),
                Err(error) => error_response(
                    id,
                    match error.kind() {
                        SimulationErrorKind::Request => -32602,
                        SimulationErrorKind::Runtime => -32001,
                    },
                    error.message(),
                ),
            };
        }
        let Some(name) = name else {
            return error_response(
                id,
                -32602,
                "simulate requires either 'name' (stored schematic) or 'netlist' \
                 (SPICE netlist path relative to the active project)",
            );
        };
        if !parameters.is_empty() {
            // Stored schematic with run-only `parameters` overrides: load
            // it, apply the overrides to an in-memory copy (the stored
            // schematic is never modified), flatten over the project
            // library with the overridden schematic replacing the stored
            // one, and run the shared netlist entry point. Unlike the CLI
            // overridden path, which hard-codes moderate accuracy, this
            // honours the tool's explicit `accuracy` (and `solver`,
            // `adaptive`, and `persist`) arguments exactly as the
            // schematic-mode path below does.
            let stored = match SchematicStore::open(active, &name) {
                Ok(stored) => stored,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let overridden = match stored.with_overridden_parameters(&parameters) {
                Ok(overridden) => overridden,
                Err(error) => {
                    return error_response(
                        id,
                        -32602,
                        &format!("invalid 'parameters' for schematic '{name}': {}", error.0),
                    );
                }
            };
            let mut library = match schematic_library(active) {
                Ok(library) => library,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            library.insert(overridden.name().to_string(), overridden.clone());
            let flattened =
                match netlist_with_package(&overridden, &library, Some(&structural_package)) {
                    Ok(flattened) => flattened,
                    Err(error) => return error_response(id, -32001, &error.0),
                };
            // The netlist entry point binds only against the model
            // package, so check the flattened MOSFET models against the
            // resolved structural package too (a scaffold or the
            // registry pack), with the same messages the schematic-mode
            // binding reports.
            let Some(models) = device_model_package(&model_package_name) else {
                return error_response(
                    id,
                    -32602,
                    "unknown model or device package for overridden simulation",
                );
            };
            let devices = &structural_package;
            let Some(top_circuit) = flattened.circuits().get(flattened.top()) else {
                return error_response(id, -32001, "netlist top circuit is missing");
            };
            // Typed-name resolution, exactly as on the plain
            // schematic branch below: every caller-named source
            // field of the analysis (DC `source`, PAC/PXF probes,
            // a PNoise referral probe, Noise `inputSource`)
            // resolves against the flattened circuit's
            // independent-source instance names through the shared
            // helper, so a typed schematic instance name and its
            // flattened bound name build the identical analysis
            // (and run id) on either branch. An ambiguous name is
            // the named `-32001` pre-refusal; an unmatched name
            // passes through verbatim to the core refusal below.
            let mut analysis = analysis;
            if analysis_has_typed_source(&analysis) {
                let bound_names: Vec<String> = top_circuit
                    .instances()
                    .iter()
                    .filter(|(_, instance)| {
                        matches!(
                            instance.kind,
                            DeviceKind::VoltageSource | DeviceKind::CurrentSource
                        )
                    })
                    .map(|(instance_name, _)| instance_name.clone())
                    .collect();
                if let Err(message) = resolve_analysis_source_names(&mut analysis, &bound_names) {
                    return error_response(id, -32001, &message);
                }
            }
            for instance in top_circuit.instances().values() {
                if instance.kind != DeviceKind::Mosfet {
                    continue;
                }
                if mosfet_model(devices, &instance.model_or_value).is_none() {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "unknown MOSFET model '{}' in package '{}'",
                            instance.model_or_value,
                            devices.name()
                        ),
                    );
                }
                if models.device(&instance.model_or_value).is_none() {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "unknown MOSFET model '{}' in model package '{}'",
                            instance.model_or_value, models.name
                        ),
                    );
                }
            }
            return match run_netlist_simulation_with_supply_verilog_a_and_device_package(
                active,
                &flattened,
                &name,
                &models,
                &analysis,
                accuracy,
                persist,
                solver,
                adaptive,
                temperature_k,
                None,
                0.0,
                &verilog_a_registry,
                Some(&structural_package),
            ) {
                Ok(summary) => tool_result(id, &summary.to_json()),
                Err(error) => error_response(
                    id,
                    match error.kind() {
                        SimulationErrorKind::Request => -32602,
                        SimulationErrorKind::Runtime => -32001,
                    },
                    error.message(),
                ),
            };
        }
        // Schematic branch: `pss-auto` builds through the
        // `SimulationRequest::pss_autonomous` builder, `hb` through
        // `SimulationRequest::hb`, `pac` through
        // `SimulationRequest::pac`, `pxf` through
        // `SimulationRequest::pxf`, and `pnoise` through
        // `SimulationRequest::pnoise` (then the same
        // package/model/persist/solver/adaptive/temperature plumbing
        // as every other analysis); the netlist and parameters
        // branches above already consumed the same `analysis` value
        // through the shared wrapper, as for `pss`.
        //
        // Only this schematic branch (and the `parameters` branch
        // above) resolves caller-named sources against the bound
        // circuit before building (see the tool docs above): a DC
        // sweep's `source`, `pac`/`pxf` input sources, a pnoise
        // referral probe, and a noise `inputSource`. The bound
        // names are the loaded circuit's independent-source
        // element names -- the same set the core comparisons
        // match against -- loaded with this call's
        // binding/model packages and validation package, exactly
        // as the shared entry loads it. A load failure leaves the
        // names verbatim (`None`) so the shared entry below
        // surfaces its original named error; an ambiguous match
        // is the one new pre-refusal (`-32001`).
        let bound_source_names = if analysis_has_typed_source(&analysis) {
            load_circuit_with_device_package(
                active,
                &name,
                &binding_package_name,
                &model_package_name,
                Some(&structural_package),
            )
            .ok()
            .map(|circuit| bound_independent_source_names(&circuit))
        } else {
            None
        };
        let mut analysis = analysis;
        if let Some(bound_names) = &bound_source_names
            && let Err(message) = resolve_analysis_source_names(&mut analysis, bound_names)
        {
            return error_response(id, -32001, &message);
        }
        let request = match analysis {
            Analysis::PssAutonomous {
                initial_period,
                steps_per_period,
            } => SimulationRequest::pss_autonomous(name, initial_period, steps_per_period)
                .with_device_package(binding_package_name)
                .with_model_package(model_package_name)
                .with_persist(persist)
                .with_solver(solver)
                .with_adaptive(adaptive)
                .with_temperature_k(temperature_k),
            Analysis::Hb { period, harmonics } => SimulationRequest::hb(name, period, harmonics)
                .with_device_package(binding_package_name)
                .with_model_package(model_package_name)
                .with_persist(persist)
                .with_solver(solver)
                .with_adaptive(adaptive)
                .with_temperature_k(temperature_k),
            Analysis::Pac {
                period,
                harmonics,
                input_source,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => SimulationRequest::pac(
                name,
                period,
                harmonics,
                input_source,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            )
            .with_device_package(binding_package_name)
            .with_model_package(model_package_name)
            .with_persist(persist)
            .with_solver(solver)
            .with_adaptive(adaptive)
            .with_temperature_k(temperature_k),
            Analysis::Pxf {
                period,
                harmonics,
                input_sources,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => SimulationRequest::pxf(
                name,
                period,
                harmonics,
                input_sources,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            )
            .with_device_package(binding_package_name)
            .with_model_package(model_package_name)
            .with_persist(persist)
            .with_solver(solver)
            .with_adaptive(adaptive)
            .with_temperature_k(temperature_k),
            Analysis::Pnoise {
                period,
                harmonics,
                output_node,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source,
                conversion_sideband,
                autonomous,
            } => SimulationRequest::pnoise(
                name,
                period,
                harmonics,
                output_node,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source,
                conversion_sideband,
                autonomous,
            )
            .with_device_package(binding_package_name)
            .with_model_package(model_package_name)
            .with_persist(persist)
            .with_solver(solver)
            .with_adaptive(adaptive)
            .with_temperature_k(temperature_k),
            analysis => SimulationRequest {
                schematic_name: name,
                analysis,
                device_package: binding_package_name,
                model_package: model_package_name,
                persist,
                solver,
                adaptive,
                temperature_k,
            },
        };
        match run_simulation_with_accuracy_and_device_package(
            active,
            &request,
            accuracy,
            Some(&structural_package),
        ) {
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

    /// `experiment.corners`: sweep one declared schematic parameter over
    /// literal values and summarise the measured node voltage, mirroring
    /// the CLI `experiment corners` command.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in `simulate` and its neighbours): `schematic`, `param`,
    /// and `measure` are required non-empty strings, `values` is a
    /// required array of 1 to [`MAX_EXPERIMENT_CORNER_VALUES`] non-empty
    /// strings, `persist` is an optional boolean (default `false`; a
    /// wrong-typed value is a `-32602`), and `temperatureCelsius` is an
    /// optional number in degrees Celsius, converted to kelvin (+273.15)
    /// exactly as `simulate` converts it ([`optional_temperature_celsius_k`]):
    /// a present value (including `null`) must be finite and convert to a
    /// positive kelvin temperature, otherwise `-32602` naming
    /// `temperatureCelsius`, before the active-project check.
    /// `modelPackage` is an optional string naming `open_demo_level1`
    /// (the default) or `open_demo_bsim4`, validated exactly like
    /// `simulate`'s `modelPackage` ([`optional_model_package`]): a
    /// wrong-typed or unknown value is `-32602` naming `modelPackage`
    /// (unknown echoing the expected set), before the active-project
    /// check. `supplySource`/`supplyVolts` are a paired optional
    /// explicit named-voltage-source DC override
    /// ([`optional_supply`]): exactly one present is `-32602` naming
    /// the missing partner (checked before the active-project check,
    /// and before either value is inspected, mirroring the project
    /// validator), `supplySource` must be a non-empty string, and
    /// `supplyVolts` must be a finite number of any sign (including
    /// 0 and negatives); a wrong-typed, empty, or non-finite value
    /// is `-32602` naming the offending argument.
    /// `pssPeriod`/`pssTimeStep` (driven) and
    /// `pssAutoPeriod`/`pssAutoTimeStep` (autonomous) and
    /// `hbPeriod`/`hbHarmonics` (harmonic balance) are paired
    /// optional periodic specifications ([`optional_experiment_pss`]):
    /// exactly one present in a pair is `-32602` naming the missing
    /// partner (checked before the active-project check, and before
    /// either value is inspected, mirroring the supply pair), each
    /// value must be a finite positive number of seconds (a
    /// wrong-typed, non-finite, or non-positive value is `-32602`
    /// naming the field, mirroring `simulate`'s PSS validation), the
    /// autonomous pair's derived `round(period/timeStep)` step count
    /// must come from a raw ratio of at least 2 and fit in `u32`
    /// (`-32602` naming both fields and echoing both values), and
    /// both PSS pairs together are `-32602` mutually exclusive naming
    /// both pairs, either PSS pair together with any HB key is
    /// `-32602` mutually exclusive naming the PSS and HB pairs, and
    /// the HB pair's `hbHarmonics` must be an integer in 1..=10
    /// (`-32602` naming `hbHarmonics`), any PSS/HB key together with
    /// any DC key is `-32602` mutually exclusive naming both pairs
    /// (driven wording first), the DC quad is all-or-none naming the
    /// first present and first missing key, `dcStart`/`dcStop` are
    /// finite signed numbers, and `dcStep` is finite and positive
    /// with `dcStop >= dcStart` and at most 10000 sweep points, any
    /// PSS/HB/DC key together with any Tran key is `-32602` mutually
    /// exclusive naming both modes (driven wording first), the Tran
    /// pair is paired (exactly one present refused naming the missing
    /// partner), `tranStop`/`tranStep` are finite positive numbers of
    /// seconds, and the step count `round(tranStop/tranStep)` is in
    /// the core transient range 1 to 10000000, any PSS/HB/DC/Tran
    /// key together with `acFreq` is `-32602` mutually exclusive
    /// naming both modes (driven wording first), and `acFreq` is a
    /// finite positive number of hertz. Any
    /// PSS/HB/DC/Tran/AC key together with `noiseFreq` is likewise
    /// `-32602` mutually exclusive naming both modes (driven wording
    /// first), and `noiseFreq` is a finite positive number of hertz.
    /// Any PSS/HB/DC/Tran/AC/Noise key together with any PAC key
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// or `pacInputSource` alone) is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the five
    /// required PAC keys are all-or-none (any one present without all
    /// five -- `pacInputSource` alone counts as present -- is refused
    /// naming the first present and first missing key),
    /// `pacPeriod`/`pacStartFrequency`/`pacStopFrequency` are finite
    /// positive numbers, `pacHarmonics` is an integer in 1..=10,
    /// `pacPoints` is an integer in 1..=64, the optional
    /// `pacInputSource` must be a string (absent, empty, or
    /// whitespace-only selects the core default first independent
    /// source), and `pacStopFrequency` must be at least
    /// `pacStartFrequency`. Any PSS/HB/DC/Tran/AC/Noise/PAC key
    /// together with any PXF key is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the six
    /// PXF keys are all-or-none (any one present without all six is
    /// refused naming the first present and first missing key),
    /// `pxfPeriod`/`pxfStartFrequency`/`pxfStopFrequency` are finite
    /// positive numbers, `pxfHarmonics` is an integer in 1..=10,
    /// `pxfInputSources` is an array of 1 to 8 distinct non-blank
    /// source-name strings (duplicates and over-cap lists refused
    /// by name, mirroring the project validator), `pxfPoints` is an
    /// integer in 1..=64, `pxfStopFrequency` must be at least
    /// `pxfStartFrequency`, and no swept input frequency may cross
    /// DC at a sideband (the validator's pure-value DC-crossing
    /// mirror); the graded work cap and probe existence remain
    /// core-at-run refusals. Any PSS/HB/DC/Tran/AC/Noise/PAC/PXF
    /// key together with any PNoise key is likewise `-32602`
    /// mutually exclusive naming both modes (driven wording
    /// first, PXF wording last); the three PNoise keys are
    /// all-or-none (any one present without all three is refused
    /// naming the first present and first missing key),
    /// `pnoisePeriod`/`pnoiseFreq` are finite positive numbers,
    /// `pnoiseHarmonics` is an integer in 1..=10, and the single
    /// output frequency may not cross DC at a sideband (the
    /// validator's pure-value DC-crossing mirror); the optional
    /// referral pair (`pnoiseInputSource` a non-blank string --
    /// blank refused, no default probe -- and
    /// `pnoiseConversionSideband` a signed integer in -10..=10
    /// with `|κ| <= pnoiseHarmonics`, a nonzero sideband without a
    /// probe refused naming both while an explicit `0` without a
    /// probe stays valid referral-off, and with a probe the
    /// derived `f_in` positive and clear of DC crossings on the
    /// derived axis, all validator pure-value mirrors); the graded
    /// work cap, probe existence, and zero gain remain core-at-run
    /// refusals.
    /// Present, every measure/persist evaluation runs the
    /// selected periodic analysis ([`experiment_analysis`]) with
    /// temperature, supply, Verilog-A, and package composition
    /// unchanged, and the measure is the endpoint (tau = T; the solved
    /// period for autonomous PSS) node voltage via
    /// [`pss_endpoint_node_voltage`], for HB
    /// [`hb_endpoint_node_voltage`], for DC
    /// [`dc_endpoint_node_voltage`] (the final sweep sample), or for
    /// Tran [`tran_endpoint_node_voltage`] (the final time sample), or
    /// for AC [`ac_node_magnitude`] (the node voltage magnitude at
    /// `acFreq`), for Noise [`noise_node_density`] (the
    /// output-referred noise density in V/sqrt(Hz) at `noiseFreq`), or
    /// for PAC [`pac_k0_node_magnitude`] (the `k = 0` sideband
    /// magnitude at `pacStartFrequency`, the first input frequency),
    /// or for PXF [`pxf_first_k0_node_magnitude`] (the first probe's
    /// `k = 0` sideband magnitude at `pxfStartFrequency`, the first
    /// input frequency), or for PNoise [`pnoise_node_density`]
    /// (the periodic noise density in V/sqrt(Hz) at `pnoiseFreq`),
    /// or for PNoise with referral [`pnoise_referred_density`]
    /// (the pair-referred density in probe-referred units --
    /// V/sqrt(Hz) for a voltage probe, A/sqrt(Hz) for a current
    /// probe -- at `pnoiseFreq`)
    /// ([`experiment_measure_voltage`]),
    /// with failures routed through this arm's existing failure shapes.
    /// Absent (all three pairs, the DC quad, the Tran pair,
    /// `acFreq`, `noiseFreq`, the PAC group, the PXF group, and
    /// the PNoise group),
    /// every run is the
    /// legacy operating
    /// point byte-identically.
    /// `devicePackage`/`pdkRegistry` are the optional structural
    /// selection, validated exactly like `simulate`'s (see
    /// [`optional_structural_device_package`]): a scaffold name
    /// alone, or a pack name with a project-relative `pdkRegistry`
    /// (`pdkRegistry` without `devicePackage` is `-32602` naming the
    /// missing partner; a missing/unreadable registry or unknown
    /// pack is `-32001` after the active-project check, with the
    /// pack wording verbatim). The selected package validates every
    /// measure/persist evaluation and is validation-only (no run
    /// identity or history-descriptor change), so absent and an
    /// explicit default scaffold are byte-identical legacy. With no
    /// active project the tool reports `-32003`. An unknown schematic is a
    /// named `-32001` (`unknown schematic '<name>'; available: ...`, the
    /// CLI `open_stored_schematic` wording) before any simulation, and an
    /// undeclared `param` is a `-32602` naming the parameter, the schematic,
    /// and the declared parameters, as the CLI does.
    ///
    /// Each corner is an [`icstudio_experiment::Corner`] named
    /// `format!("{param}={value}")`, in input order. Its
    /// `temperature_celsius` is the caller's `temperatureCelsius` when
    /// present and the documented carried default 27.0 when absent;
    /// its `supply_source`/`supply_volts` are the caller's paired
    /// `supplySource`/`supplyVolts` when present and `None`/0.0 when
    /// absent (the legacy corner), and `model_overrides` is empty.
    /// A present pair overrides the named voltage source's DC value
    /// in every measure and persisted re-run through the spice supply
    /// entry point; the supplied name addresses a schematic instance
    /// and is resolved to its flattened bound name before the call
    /// ([`resolve_bound_supply_source`]), with unmatched names
    /// passed through so the spice refusal surfaces as-is and an
    /// ambiguous name refused by name at the tool level (`-32001`,
    /// the shared resolution error). Absent,
    /// every run is byte-identical legacy. Per value, the
    /// measure closure mirrors the CLI exactly: overridden copy via
    /// [`Schematic::with_overridden_parameters`], flattened over the
    /// project library with the named schematic replaced by its overridden
    /// copy, MOSFET model checks against the selected structural device package and the
    /// selected model package, operating point via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package` at
    /// [`AccuracyMode::Moderate`] with the dense solver and this call's
    /// temperature (`Some(kelvin)` when `temperatureCelsius` is present,
    /// `None` when absent -- `None` is exactly the legacy
    /// `run_netlist_simulation_with_solver` behaviour and run identity,
    /// byte-identical output included), and node-voltage extraction with
    /// per-corner errors naming the measure node and the available nodes.
    /// A present temperature is electrically real only for models that
    /// consume one (BSIM4-subset cards, Verilog-A); with the default
    /// `open_demo_level1` model package, whose card has no temperature
    /// coefficient, a present temperature changes the corner's carried
    /// value, the history descriptor (below), and the persisted run
    /// identity, but not Level-1 measured values, while the optional
    /// `modelPackage` argument selects `open_demo_bsim4`, for which
    /// both the package and the temperature are electrically real
    /// (absent/explicit level1 is byte-identical legacy).
    /// Corners are measured with
    /// [`icstudio_experiment::run_corners_checked`], so a failing corner is
    /// reported in its own slot and does not abort the sweep. The measure
    /// is taken from a first non-persisted run; only when `persist` is
    /// true and the measure succeeded is the identical operating point
    /// re-run through the same entry point with `persist=true` (the
    /// `simulate --persist` path, no separate store writer here), so a
    /// failing corner stores no run and nothing is stored without the
    /// flag. The stored schematic is never modified. Run identity is the
    /// `icstudio-spice` one (`run_bound` hashes the canonical text of the
    /// flattened netlist plus model package, accuracy, solver, adaptive
    /// flag, analysis parameters, and the temperature when `Some`), so
    /// distinct referenced corner values store distinct runs while
    /// duplicates or an unreferenced parameter share one id and one
    /// identical result set, exactly as `simulate --param` and the CLI
    /// do. A persistence failure on an otherwise measured corner fails
    /// that corner (its `error` carries the persistence error and its
    /// `persistedRuns` entry is `null`) rather than reporting an unstored
    /// value.
    ///
    /// On success (including total per-corner failure, the CLI's exit-0
    /// choice) the structured result has the CLI-identical keys
    /// `{schematic,parameter,measure,corners,summary,failed}`: each corner
    /// is `{name,value,error}` with exactly one of `value`/`error` null,
    /// `summary` is the [`icstudio_experiment::Summary`] over the
    /// successful values only and `null` when none succeed, and `failed`
    /// counts the failed corners. Only when `persist` is true the result
    /// gains `persistedRuns:[runId|null,...]` after `failed`, one entry
    /// per corner in input order (`null` where the corner failed);
    /// absent or false, the key is absent and the output is byte-identical
    /// to the legacy shape. Exactly one run-history line is then appended
    /// through the shared store (including the all-failed result), with
    /// `setup` null for a direct call; history recording is unchanged by
    /// `persist` (it still records only the experiment summary, never the
    /// persisted run ids — the persisted runs are ordinary result-store
    /// runs under `.icstudio/results`, readable like any other run). The
    /// history `inputHash` descriptor is the shared store's legacy
    /// corners descriptor byte-for-byte when `temperatureCelsius` is
    /// absent; when present, the descriptor is extended with one trailing
    /// field after `measure`,
    /// `,"temperatureCelsius":<value>` with the value in the shared
    /// [`experiment_history_number`] spelling, so exactly the
    /// temperature-bearing inputs hash differently and legacy hashes are
    /// untouched. A non-default `modelPackage` appends
    /// `,"modelPackage":"<name>"` after the temperature field
    /// when present (see [`with_optional_model_package`]);
    /// absent/explicit `open_demo_level1` leaves the descriptor
    /// byte-identical. A present supply pair appends
    /// `,"supplySource":"<name>","supplyVolts":<value>` after
    /// the model-package field when present (see
    /// [`with_optional_supply_descriptor`]); absent leaves the
    /// descriptor byte-identical. A present driven PSS pair appends
    /// `,"pssPeriod":<value>,"pssTimeStep":<value>` last, after the
    /// supply fields when present (see [`with_optional_pss_descriptor`]);
    /// a present autonomous pair appends
    /// `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` last
    /// instead (the pairs are mutually exclusive); absent leaves the
    /// descriptor byte-identical. A recording failure is silent best-effort and never
    /// fails the call (this gateway has no stderr-warning convention, so
    /// — unlike the CLI — nothing is surfaced and the output shape is
    /// unchanged).
    pub(crate) fn experiment_corners_tool(&self, id: &str, arguments: &JsonValue) -> String {
        self.experiment_corners_tool_with_setup(id, arguments, None)
    }

    pub(crate) fn experiment_corners_tool_with_setup(
        &self,
        id: &str,
        arguments: &JsonValue,
        setup: Option<&str>,
    ) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let parameter = match required_string(arguments, "param") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let measure = match required_string(arguments, "measure") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let values = match string_array(arguments, "values") {
            Ok(values) => values,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional corner temperature: degrees Celsius converted to
        // kelvin, validated exactly like `simulate`'s `temperatureCelsius`
        // (`-32602` naming the argument, before the active-project check).
        // Absent keeps both the carried 27.0 C default and a `None` measure
        // temperature, so the legacy output, run identity, and history
        // descriptor are byte-identical.
        let temperature = match optional_temperature_celsius_k(arguments) {
            Ok(temperature) => temperature,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (temperature_celsius_argument, temperature_k) = match temperature {
            Some((celsius, kelvin)) => (Some(celsius), Some(kelvin)),
            None => (None, None),
        };
        // Optional model package, validated exactly like `simulate`'s
        // `modelPackage` (`-32602` naming the argument, before the
        // active-project check). Absent/explicit `open_demo_level1`
        // resolves the same models as the legacy pinned default, so
        // output, run identity, and history descriptor stay
        // byte-identical; a non-default package composes with the
        // temperature threaded above.
        let model_package_name = match optional_model_package(arguments) {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired supply override, validated before the
        // active-project check: exactly one present names the missing
        // partner, and a present pair must be a non-empty source name
        // plus a finite voltage of any sign (see `optional_supply`).
        let supply = match optional_supply(arguments) {
            Ok(supply) => supply,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired PSS parameters, validated before the
        // active-project check: the driven `pssPeriod`/`pssTimeStep`
        // pair and the mutually exclusive autonomous
        // `pssAutoPeriod`/`pssAutoTimeStep` pair; exactly one present
        // in a pair names the missing partner, both pairs present is
        // the mutual-exclusion refusal, and present values must be
        // finite positive numbers of seconds (the autonomous pair's
        // derived step count too; see `optional_experiment_pss`).
        // Absent keeps the legacy operating-point measure
        // byte-identically; present, every measure/persist evaluation
        // runs the selected periodic/DC analysis and the measure is
        // the endpoint (tau = T, or the final DC sweep sample) node
        // voltage (see
        // `experiment_analysis`/`experiment_measure_voltage`).
        let pss = match optional_experiment_pss(arguments) {
            Ok(pss) => pss,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = experiment_analysis(pss.clone(), &measure);
        // Optional structural DevicePackage selection, validated
        // exactly like `simulate`'s `devicePackage`/`pdkRegistry`
        // (`-32602` naming the argument, before the active-project
        // check; see `optional_structural_device_package`). Absent
        // keeps the shared default scaffold byte-identically; the
        // selected package is resolved once below, before measuring.
        let (device_package_arg, pdk_registry_arg) =
            match optional_structural_device_package(arguments) {
                Ok(selection) => selection,
                Err(message) => return error_response(id, -32602, &message),
            };
        if schematic_name.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.corners requires a non-empty 'schematic' value",
            );
        }
        if parameter.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.corners requires a non-empty 'param' value",
            );
        }
        if measure.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.corners requires a non-empty 'measure' value",
            );
        }
        if values.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.corners 'values' requires at least one value",
            );
        }
        if values.iter().any(|value| value.is_empty()) {
            return error_response(
                id,
                -32602,
                "invalid 'values'; every value must be a non-empty string",
            );
        }
        if values.len() > MAX_EXPERIMENT_CORNER_VALUES {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.corners 'values' accepts at most {MAX_EXPERIMENT_CORNER_VALUES} values; got {}",
                    values.len()
                ),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The existing named error for a missing schematic, before the
        // declared-parameter check and any simulation.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&schematic_name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{schematic_name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let stored = match SchematicStore::open(active, &schematic_name) {
            Ok(stored) => stored,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !stored.parameters().contains_key(&parameter) {
            let declared: Vec<String> = stored.parameters().keys().cloned().collect();
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.corners 'param' '{parameter}' is not declared on schematic \
                     '{schematic_name}'; declared parameters: {}",
                    bounded_names(&declared)
                ),
            );
        }
        // One corner per value, in input order. A present
        // `temperatureCelsius` is the corner's carried
        // `temperature_celsius`; absent carries the documented 27.0 C
        // default. A present supply pair is the corner's
        // `supply_source`/`supply_volts`; absent carries `None`/0.0,
        // the legacy corner with no supply override. The swept
        // variable is the named schematic parameter, so there are no
        // model overrides either.
        let corners: Vec<icstudio_experiment::Corner> = values
            .iter()
            .map(|value| icstudio_experiment::Corner {
                name: format!("{parameter}={value}"),
                temperature_celsius: temperature_celsius_argument.unwrap_or(27.0),
                supply_source: supply.as_ref().map(|(source, _)| source.clone()),
                supply_volts: supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                model_overrides: BTreeMap::new(),
            })
            .collect();
        let Some(models) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        // The selected structural package, resolved once per call
        // (see `resolve_selected_structural_device_package`): the
        // default scaffold absent both arguments, the named scaffold
        // for `devicePackage` alone, or the registry pack for the
        // pair. Registry failures are `-32001` with the pack crate's
        // wording, before any measure run.
        let devices = match resolve_selected_structural_device_package(
            active,
            &device_package_arg,
            &pdk_registry_arg,
        ) {
            Ok(devices) => devices,
            Err(message) => return error_response(id, -32001, &message),
        };
        let base_library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // Persisted run id per corner, in corner order (`None` for a failed
        // corner), collected beside the checked results `run_corners_checked`
        // returns. The closure pushes exactly one entry per corner, including
        // on early failures, so the two lists stay aligned position by
        // position. Only read (and only printed) when `persist` is true.
        let persisted_runs = std::cell::RefCell::new(Vec::with_capacity(corners.len()));
        let results = icstudio_experiment::run_corners_checked(&corners, |corner| {
            let outcome: Result<(f64, Option<String>), String> = (|| {
                let prefix = format!("{parameter}=");
                let value = corner
                    .name
                    .strip_prefix(&prefix)
                    .ok_or_else(|| format!("malformed corner name '{}'", corner.name))?;
                // The overridden copy, flattened over the project library with
                // the named schematic replaced by its overridden copy (only the
                // swept parameter changes), mirroring the CLI measure closure.
                let overrides = BTreeMap::from([(parameter.clone(), value.to_string())]);
                let top = stored
                    .with_overridden_parameters(&overrides)
                    .map_err(|error| error.to_string())?;
                let mut library = base_library.clone();
                library.insert(top.name().to_string(), top.clone());
                let flattened = netlist_with_package(&top, &library, Some(&devices))
                    .map_err(|error| error.to_string())?;
                let top_circuit = flattened
                    .circuits()
                    .get(flattened.top())
                    .ok_or_else(|| "netlist top circuit is missing".to_string())?;
                // The caller's supply name addresses a schematic
                // instance; resolve it to the flattened bound element
                // name the spice entry point matches on (see
                // `resolve_bound_supply_source`). Unmatched names pass
                // through verbatim so spice's named refusal surfaces;
                // an ambiguous name is the shared named resolution
                // error, promoted to the tool-level `-32001` below.
                let bound_supply_source: Option<String> = match corner.supply_source.as_ref() {
                    Some(source) => Some(resolve_bound_supply_source(
                        top_circuit.instances().keys(),
                        source,
                    )?),
                    None => None,
                };
                // A DC quad's caller-named source resolves to the
                // flattened bound element name per evaluation (see
                // `bound_experiment_analysis`); any other analysis is
                // unchanged.
                let analysis =
                    bound_experiment_analysis(&analysis, top_circuit.instances().keys())?;
                for instance in top_circuit.instances().values() {
                    if instance.kind != DeviceKind::Mosfet {
                        continue;
                    }
                    if mosfet_model(&devices, &instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in package '{}'",
                            instance.model_or_value,
                            devices.name()
                        ));
                    }
                    if models.device(&instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in model package '{}'",
                            instance.model_or_value, models.name
                        ));
                    }
                }
                // The same netlist entry point as `simulate` with parameters,
                // at Moderate accuracy with the dense solver, threaded with
                // this call's temperature: `Some(kelvin)` when
                // `temperatureCelsius` was present, `None` (the legacy
                // `run_netlist_simulation_with_solver` behaviour and run
                // identity, byte-identical) when absent; and threaded with
                // this corner's supply pair through the spice supply entry
                // point (`None`/0.0 when absent -- exactly the legacy
                // behaviour and run identity). A named-source refusal from
                // spice (unknown, non-voltage-source, or waveform source)
                // surfaces as-is in this corner's error slot, before any
                // persist re-run, so a failing corner stores no run. This
                // first run never persists: it reproduces the legacy measure
                // exactly in the absent case, and only a successful measure
                // is persisted below, so a failing corner stores no run.
                let measured = (|| {
                    let run_summary =
                        run_netlist_simulation_with_supply_verilog_a_and_device_package(
                            active,
                            &flattened,
                            &schematic_name,
                            &models,
                            &analysis,
                            AccuracyMode::Moderate,
                            false,
                            SolverKind::Dense,
                            false,
                            temperature_k,
                            bound_supply_source.as_deref(),
                            corner.supply_volts,
                            &BTreeMap::new(),
                            Some(&devices),
                        )
                        .map_err(|error| error.message().to_string())?;
                    experiment_measure_voltage(
                        &run_summary,
                        &measure,
                        &schematic_name,
                        pss.as_ref(),
                    )
                })();
                match measured {
                    Ok(voltage) if persist => {
                        // The same entry point with `persist=true` — the path
                        // `simulate --persist` uses, including this corner's
                        // supply pair. The run id is derived
                        // inside `icstudio-spice` from the canonical text of
                        // this overridden flattened netlist (see the method
                        // docs), so distinct referenced overrides store
                        // distinct runs. A persistence failure fails this
                        // corner rather than reporting an unstored value.
                        let persisted =
                            run_netlist_simulation_with_supply_verilog_a_and_device_package(
                                active,
                                &flattened,
                                &schematic_name,
                                &models,
                                &analysis,
                                AccuracyMode::Moderate,
                                true,
                                SolverKind::Dense,
                                false,
                                temperature_k,
                                bound_supply_source.as_deref(),
                                corner.supply_volts,
                                &BTreeMap::new(),
                                Some(&devices),
                            )
                            .map_err(|error| error.message().to_string())?;
                        let run_id = persisted
                            .persisted_run()
                            .ok_or_else(|| "simulation produced no persisted run".to_string())?
                            .to_string();
                        Ok((voltage, Some(run_id)))
                    }
                    Ok(voltage) => Ok((voltage, None)),
                    Err(error) => Err(error),
                }
            })();
            persisted_runs.borrow_mut().push(match &outcome {
                Ok((_, run_id)) => run_id.clone(),
                Err(_) => None,
            });
            outcome.map(|(voltage, _)| voltage)
        });
        // An ambiguous typed source name is a request-level
        // resolution refusal, not a per-corner failure: promote it
        // to the tool-level `-32001` the `simulate` arms return
        // (before any history line is recorded), exactly as the
        // shared helper names it. Every other per-corner error
        // keeps its slot below.
        if let Some(message) = results
            .iter()
            .filter_map(|(_, result)| result.as_ref().err())
            .find(|error| is_ambiguous_source_error(error))
        {
            return error_response(id, -32001, message);
        }
        let successful: Vec<f64> = results
            .iter()
            .filter_map(|(_, result)| result.as_ref().ok().copied())
            .collect();
        let failed = results.iter().filter(|(_, result)| result.is_err()).count();
        // Summary over the successful corners only; null when none succeed.
        // The tool still succeeds (see the method docs): the per-corner
        // errors in the JSON carry what failed.
        let summary = if successful.is_empty() {
            None
        } else {
            match icstudio_experiment::Summary::from_measurements(&successful) {
                Ok(summary) => Some(summary),
                Err(error) => return error_response(id, -32001, &error),
            }
        };
        let persisted_runs = persisted_runs.borrow();
        let body = experiment_corners_json(
            &schematic_name,
            &parameter,
            &measure,
            &results,
            summary.as_ref(),
            failed,
            persist.then_some(persisted_runs.as_slice()),
        );
        // Record exactly one history line after the structured result
        // (including the all-failed one), mirroring the CLI; recording
        // is silent best-effort here (see `record_experiment_history`).
        // Descriptor format extension: the shared legacy corners
        // descriptor is byte-identical when `temperatureCelsius` is
        // absent; when present, one trailing field is appended after
        // `measure`, `,"temperatureCelsius":<value>` in the shared
        // history number spelling, before the closing brace.
        let corners_descriptor = with_optional_pss_descriptor(
            with_optional_supply_descriptor(
                with_optional_model_package(
                    with_optional_temperature_celsius(
                        experiment_history_corners_descriptor(
                            &schematic_name,
                            &parameter,
                            &values,
                            &measure,
                        ),
                        temperature_celsius_argument,
                    ),
                    &model_package_name,
                ),
                supply.as_ref(),
            ),
            pss.as_ref(),
        );
        record_experiment_history(
            active,
            ExperimentHistoryRecord {
                kind: "corners".to_string(),
                schematic: schematic_name.clone(),
                measure: measure.clone(),
                setup: setup.map(str::to_string),
                summary: history_summary(&format!(
                    "{{\"failed\":{failed},\"summary\":{}}}",
                    experiment_summary_json(summary.as_ref())
                )),
                input_hash: experiment_history_input_hash(&corners_descriptor),
            },
        );
        tool_result(id, &body)
    }

    /// `experiment.montecarlo`: draw deterministic Monte Carlo samples for
    /// one stored schematic and summarise the measured node voltage,
    /// mirroring the CLI `experiment montecarlo` command.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in `experiment.corners` and `simulate`): `schematic` and
    /// `measure` are required non-empty strings, `seed` is a required
    /// unsigned 64-bit integer, `samples` is a required integer between 1
    /// and [`MAX_EXPERIMENT_MONTECARLO_SAMPLES`], `variations` is a
    /// required non-empty array of variation objects, `persist` is an
    /// optional boolean (default `false`; a wrong-typed value is a
    /// `-32602`), and `temperatureCelsius` is an optional number in
    /// degrees Celsius converted to kelvin (+273.15) exactly as
    /// `simulate`/`experiment.corners` convert it
    /// ([`optional_temperature_celsius_k`]): a present value (including
    /// `null`) must be finite and convert to a positive kelvin
    /// temperature, otherwise `-32602` naming `temperatureCelsius`,
    /// before the active-project check. `modelPackage` is an optional
    /// string naming `open_demo_level1` (the default) or
    /// `open_demo_bsim4`, validated exactly like `simulate`'s
    /// `modelPackage` ([`optional_model_package`]): a wrong-typed or
    /// unknown value is `-32602` naming `modelPackage` (unknown
    /// echoing the expected set), before the active-project check.
    /// `supplySource`/`supplyVolts` are a paired optional
    /// explicit named-voltage-source DC override
    /// ([`optional_supply`]): exactly one present is `-32602` naming
    /// the missing partner (checked before the active-project check,
    /// and before either value is inspected, mirroring the project
    /// validator), `supplySource` must be a non-empty string, and
    /// `supplyVolts` must be a finite number of any sign (including
    /// 0 and negatives); a wrong-typed, empty, or non-finite value
    /// is `-32602` naming the offending argument.
    /// `pssPeriod`/`pssTimeStep` (driven) and
    /// `pssAutoPeriod`/`pssAutoTimeStep` (autonomous) and
    /// `hbPeriod`/`hbHarmonics` (harmonic balance) are paired
    /// optional periodic specifications ([`optional_experiment_pss`]):
    /// exactly one present in a pair is `-32602` naming the missing
    /// partner (checked before the active-project check, and before
    /// either value is inspected, mirroring the supply pair), each
    /// value must be a finite positive number of seconds (a
    /// wrong-typed, non-finite, or non-positive value is `-32602`
    /// naming the field, mirroring `simulate`'s PSS validation), the
    /// autonomous pair's derived `round(period/timeStep)` step count
    /// must come from a raw ratio of at least 2 and fit in `u32`
    /// (`-32602` naming both fields and echoing both values), and
    /// both PSS pairs together are `-32602` mutually exclusive naming
    /// both pairs, either PSS pair together with any HB key is
    /// `-32602` mutually exclusive naming the PSS and HB pairs, and
    /// the HB pair's `hbHarmonics` must be an integer in 1..=10
    /// (`-32602` naming `hbHarmonics`), any PSS/HB key together with
    /// any DC key is `-32602` mutually exclusive naming both pairs
    /// (driven wording first), the DC quad is all-or-none naming the
    /// first present and first missing key, `dcStart`/`dcStop` are
    /// finite signed numbers, and `dcStep` is finite and positive
    /// with `dcStop >= dcStart` and at most 10000 sweep points, any
    /// PSS/HB/DC key together with any Tran key is `-32602` mutually
    /// exclusive naming both modes (driven wording first), the Tran
    /// pair is paired (exactly one present refused naming the missing
    /// partner), `tranStop`/`tranStep` are finite positive numbers of
    /// seconds, and the step count `round(tranStop/tranStep)` is in
    /// the core transient range 1 to 10000000, any PSS/HB/DC/Tran
    /// key together with `acFreq` is `-32602` mutually exclusive
    /// naming both modes (driven wording first), and `acFreq` is a
    /// finite positive number of hertz. Any
    /// PSS/HB/DC/Tran/AC key together with `noiseFreq` is likewise
    /// `-32602` mutually exclusive naming both modes (driven wording
    /// first), and `noiseFreq` is a finite positive number of hertz.
    /// Any PSS/HB/DC/Tran/AC/Noise key together with any PAC key
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// or `pacInputSource` alone) is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the five
    /// required PAC keys are all-or-none (any one present without all
    /// five -- `pacInputSource` alone counts as present -- is refused
    /// naming the first present and first missing key),
    /// `pacPeriod`/`pacStartFrequency`/`pacStopFrequency` are finite
    /// positive numbers, `pacHarmonics` is an integer in 1..=10,
    /// `pacPoints` is an integer in 1..=64, the optional
    /// `pacInputSource` must be a string (absent, empty, or
    /// whitespace-only selects the core default first independent
    /// source), and `pacStopFrequency` must be at least
    /// `pacStartFrequency`. Any PSS/HB/DC/Tran/AC/Noise/PAC key
    /// together with any PXF key is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the six
    /// PXF keys are all-or-none (any one present without all six is
    /// refused naming the first present and first missing key),
    /// `pxfPeriod`/`pxfStartFrequency`/`pxfStopFrequency` are finite
    /// positive numbers, `pxfHarmonics` is an integer in 1..=10,
    /// `pxfInputSources` is an array of 1 to 8 distinct non-blank
    /// source-name strings (duplicates and over-cap lists refused
    /// by name, mirroring the project validator), `pxfPoints` is an
    /// integer in 1..=64, `pxfStopFrequency` must be at least
    /// `pxfStartFrequency`, and no swept input frequency may cross
    /// DC at a sideband (the validator's pure-value DC-crossing
    /// mirror); the graded work cap and probe existence remain
    /// core-at-run refusals. Any PSS/HB/DC/Tran/AC/Noise/PAC/PXF
    /// key together with any PNoise key is likewise `-32602`
    /// mutually exclusive naming both modes (driven wording
    /// first, PXF wording last); the three PNoise keys are
    /// all-or-none (any one present without all three is refused
    /// naming the first present and first missing key),
    /// `pnoisePeriod`/`pnoiseFreq` are finite positive numbers,
    /// `pnoiseHarmonics` is an integer in 1..=10, and the single
    /// output frequency may not cross DC at a sideband (the
    /// validator's pure-value DC-crossing mirror); the optional
    /// referral pair (`pnoiseInputSource` a non-blank string --
    /// blank refused, no default probe -- and
    /// `pnoiseConversionSideband` a signed integer in -10..=10
    /// with `|κ| <= pnoiseHarmonics`, a nonzero sideband without a
    /// probe refused naming both while an explicit `0` without a
    /// probe stays valid referral-off, and with a probe the
    /// derived `f_in` positive and clear of DC crossings on the
    /// derived axis, all validator pure-value mirrors); the graded
    /// work cap, probe existence, and zero gain remain core-at-run
    /// refusals.
    /// Present, every measure/persist evaluation runs the
    /// selected periodic analysis ([`experiment_analysis`]) with
    /// temperature, supply, Verilog-A, and package composition
    /// unchanged, and the measure is the endpoint (tau = T; the solved
    /// period for autonomous PSS) node voltage via
    /// [`pss_endpoint_node_voltage`], for HB
    /// [`hb_endpoint_node_voltage`], for DC
    /// [`dc_endpoint_node_voltage`] (the final sweep sample), or for
    /// Tran [`tran_endpoint_node_voltage`] (the final time sample), or
    /// for AC [`ac_node_magnitude`] (the node voltage magnitude at
    /// `acFreq`), for Noise [`noise_node_density`] (the
    /// output-referred noise density in V/sqrt(Hz) at `noiseFreq`), or
    /// for PAC [`pac_k0_node_magnitude`] (the `k = 0` sideband
    /// magnitude at `pacStartFrequency`, the first input frequency),
    /// or for PXF [`pxf_first_k0_node_magnitude`] (the first probe's
    /// `k = 0` sideband magnitude at `pxfStartFrequency`, the first
    /// input frequency), or for PNoise [`pnoise_node_density`]
    /// (the periodic noise density in V/sqrt(Hz) at `pnoiseFreq`),
    /// or for PNoise with referral [`pnoise_referred_density`]
    /// (the pair-referred density in probe-referred units --
    /// V/sqrt(Hz) for a voltage probe, A/sqrt(Hz) for a current
    /// probe -- at `pnoiseFreq`)
    /// ([`experiment_measure_voltage`]),
    /// with failures routed through this arm's existing failure shapes.
    /// Absent (all three pairs, the DC quad, the Tran pair,
    /// `acFreq`, `noiseFreq`, the PAC group, the PXF group, and
    /// the PNoise group),
    /// every run is the
    /// legacy operating
    /// point byte-identically.
    /// `devicePackage`/`pdkRegistry` are the optional structural
    /// selection, validated exactly like `simulate`'s (see
    /// [`optional_structural_device_package`]): a scaffold name
    /// alone, or a pack name with a project-relative `pdkRegistry`
    /// (`pdkRegistry` without `devicePackage` is `-32602` naming the
    /// missing partner; a missing/unreadable registry or unknown
    /// pack is `-32001` after the active-project check, with the
    /// pack wording verbatim). The selected package validates every
    /// measure/persist evaluation and is validation-only (no run
    /// identity or history-descriptor change), so absent and an
    /// explicit default scaffold are byte-identical legacy.
    /// Each variation is exactly
    /// `{parameter, uniform:{low,high}}`
    /// or `{parameter, normal:{mean,stddev}}` — one distribution object
    /// with finite numbers and no other fields — and a parameter may be
    /// varied only once (see [`montecarlo_variations`]). With no active
    /// project the tool reports `-32003`. An unknown schematic is a named
    /// `-32001` (`unknown schematic '<name>'; available: ...`, the CLI
    /// `open_stored_schematic` wording) before any simulation, and an
    /// undeclared varied parameter is a `-32602` naming the parameter, the
    /// schematic, and the declared parameters, as the CLI does.
    ///
    /// Draws come from [`icstudio_experiment::MonteCarlo::samples`] (seed,
    /// count, and variations in order). Per sample, the measure closure
    /// mirrors the CLI exactly: overridden copy via
    /// [`Schematic::with_overridden_parameters`] with each drawn `f64`
    /// formatted by `Display` in ABSOLUTE base units (no suffix scaling,
    /// so `uniform` 1000..3000 for a resistor draws ohms), flattened over
    /// the project library with the named schematic replaced by its
    /// overridden copy, MOSFET model checks against the selected structural device package and the
    /// selected model package, operating point via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package` at
    /// [`AccuracyMode::Moderate`] with the dense solver and this call's
    /// temperature (`Some(kelvin)` when `temperatureCelsius` is present,
    /// `None` when absent -- `None` is exactly the legacy
    /// `run_netlist_simulation_with_solver` behaviour and run identity,
    /// byte-identical output included) and this call's supply pair
    /// (the supplied name addresses a schematic instance and is resolved
    /// to its flattened bound name before the call, see
    /// [`resolve_bound_supply_source`], with unmatched names passed
    /// through so the spice refusal surfaces as-is and an ambiguous
    /// name refused by name at the tool level (`-32001`, the shared
    /// resolution error); `None`/0.0 when
    /// absent -- exactly the legacy behaviour and run identity), and
    /// node-voltage extraction with
    /// per-sample errors naming the measure node and the available
    /// nodes. A present temperature is electrically real only for models
    /// that consume one (BSIM4-subset cards, Verilog-A); with the
    /// default `open_demo_level1` model package, whose card has no
    /// temperature coefficient, a present temperature changes the
    /// history descriptor (below) and the persisted run identity, but
    /// not Level-1 measured values, while the optional `modelPackage`
    /// argument selects `open_demo_bsim4`, for which both the package
    /// and the temperature are electrically real (absent/explicit
    /// level1 is byte-identical legacy). A present supply pair overrides
    /// the named voltage source's DC value in every measure and
    /// persisted re-run; an unknown, non-voltage-source, or waveform
    /// source surfaces the spice refusal as-is in each sample's error
    /// slot before any persist re-run for that sample, so a failing
    /// sample stores no run. The measure
    /// is taken from a first non-persisted run; only when `persist` is
    /// true and the measure succeeded is the identical operating point
    /// re-run through the same entry point with `persist=true` (the
    /// `simulate --persist` path, no separate store writer here), so a
    /// failing sample stores no run and nothing is stored without the
    /// flag. The stored schematic is never modified. Run identity is the
    /// `icstudio-spice` one (the canonical text of the flattened netlist
    /// with this sample's drawn overrides, plus the temperature when
    /// `Some`, is hashed), so distinct draws
    /// of a referenced parameter store distinct runs while repeated draws
    /// or an unreferenced varied parameter share one id and one identical
    /// result set, exactly as `simulate --param` and the CLI do. A
    /// persistence failure on an otherwise measured sample fails that
    /// sample (its `error` carries the persistence error and its
    /// `persistedRuns` entry is `null`) rather than reporting an unstored
    /// value. Samples are iterated manually over the draws rather than
    /// through synthesized corners: a Monte Carlo sample carries no
    /// temperature/supply corner state, and iterating the draws directly
    /// keeps each draw beside its `Result` for the output. Every sample
    /// is attempted, in order; a failing sample is reported in its own
    /// slot and does not abort the run.
    ///
    /// On success (including total per-sample failure, the CLI's exit-0
    /// choice) the structured result has the CLI-identical keys
    /// `{schematic,measure,seed,algorithm,samples,summary,failed}`: each
    /// sample is `{index,parameters,value,error}` with exactly one of
    /// `value`/`error` null and `parameters` its drawn values as numbers,
    /// `algorithm` is
    /// [`icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION`], `summary`
    /// is the [`icstudio_experiment::Summary`] over the successful values
    /// only and `null` when none succeed, and `failed` counts the failed
    /// samples. Only when `persist` is true the result gains
    /// `persistedRuns:[runId|null,...]` after `failed`, one entry per
    /// sample in draw order (`null` where the sample failed); absent or
    /// false, the key is absent and the output is byte-identical to the
    /// legacy shape. History recording is likewise unchanged by `persist`
    /// (it still records only the experiment summary, never the persisted
    /// run ids — the persisted runs are ordinary result-store runs under
    /// `.icstudio/results`, readable like any other run). The history
    /// `inputHash` descriptor is the shared store's legacy montecarlo
    /// descriptor byte-for-byte when `temperatureCelsius` is absent;
    /// when present, `,"temperatureCelsius":<value>` is appended last
    /// (see [`with_optional_temperature_celsius`]). A non-default
    /// `modelPackage` appends `,"modelPackage":"<name>"` last, after
    /// the temperature field when present (see
    /// [`with_optional_model_package`]); absent/explicit
    /// `open_demo_level1` leaves the descriptor byte-identical. A
    /// present supply pair appends
    /// `,"supplySource":"<name>","supplyVolts":<value>` after
    /// the model-package field when present (see
    /// [`with_optional_supply_descriptor`]); absent leaves the
    /// descriptor byte-identical. A present driven PSS pair appends
    /// `,"pssPeriod":<value>,"pssTimeStep":<value>` last, after the
    /// supply fields when present (see [`with_optional_pss_descriptor`]);
    /// a present autonomous pair appends
    /// `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` last
    /// instead (the pairs are mutually exclusive); absent leaves the
    /// descriptor byte-identical.
    pub(crate) fn experiment_montecarlo_tool(&self, id: &str, arguments: &JsonValue) -> String {
        self.experiment_montecarlo_tool_with_setup(id, arguments, None)
    }

    pub(crate) fn experiment_montecarlo_tool_with_setup(
        &self,
        id: &str,
        arguments: &JsonValue,
        setup: Option<&str>,
    ) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let measure = match required_string(arguments, "measure") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let seed = match required_seed(arguments, "seed") {
            Ok(seed) => seed,
            Err(message) => return error_response(id, -32602, &message),
        };
        let samples_count = match required_usize(arguments, "samples") {
            Ok(samples) => samples,
            Err(message) => return error_response(id, -32602, &message),
        };
        let variations = match montecarlo_variations(arguments) {
            Ok(variations) => variations,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional temperature: degrees Celsius converted to kelvin,
        // validated exactly like `simulate`'s `temperatureCelsius`
        // (`-32602` naming the argument, before the active-project check).
        // Absent keeps a `None` measure temperature, so the legacy output,
        // run identity, and history descriptor are byte-identical.
        let temperature = match optional_temperature_celsius_k(arguments) {
            Ok(temperature) => temperature,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (temperature_celsius_argument, temperature_k) = match temperature {
            Some((celsius, kelvin)) => (Some(celsius), Some(kelvin)),
            None => (None, None),
        };
        // Optional model package, validated exactly like `simulate`'s
        // `modelPackage` (`-32602` naming the argument, before the
        // active-project check). Absent/explicit `open_demo_level1`
        // resolves the same models as the legacy pinned default, so
        // output, run identity, and history descriptor stay
        // byte-identical; a non-default package composes with the
        // temperature threaded above.
        let model_package_name = match optional_model_package(arguments) {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired supply override, validated before the
        // active-project check: exactly one present names the missing
        // partner, and a present pair must be a non-empty source name
        // plus a finite voltage of any sign (see `optional_supply`).
        let supply = match optional_supply(arguments) {
            Ok(supply) => supply,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired PSS parameters, validated before the
        // active-project check: the driven `pssPeriod`/`pssTimeStep`
        // pair and the mutually exclusive autonomous
        // `pssAutoPeriod`/`pssAutoTimeStep` pair; exactly one present
        // in a pair names the missing partner, both pairs present is
        // the mutual-exclusion refusal, and present values must be
        // finite positive numbers of seconds (the autonomous pair's
        // derived step count too; see `optional_experiment_pss`).
        // Absent keeps the legacy operating-point measure
        // byte-identically; present, every measure/persist evaluation
        // runs the selected periodic/DC analysis and the measure is
        // the endpoint (tau = T, or the final DC sweep sample) node
        // voltage (see
        // `experiment_analysis`/`experiment_measure_voltage`).
        let pss = match optional_experiment_pss(arguments) {
            Ok(pss) => pss,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = experiment_analysis(pss.clone(), &measure);
        // Optional structural DevicePackage selection, validated
        // exactly like `simulate`'s `devicePackage`/`pdkRegistry`
        // (`-32602` naming the argument, before the active-project
        // check; see `optional_structural_device_package`). Absent
        // keeps the shared default scaffold byte-identically; the
        // selected package is resolved once below, before measuring.
        let (device_package_arg, pdk_registry_arg) =
            match optional_structural_device_package(arguments) {
                Ok(selection) => selection,
                Err(message) => return error_response(id, -32602, &message),
            };
        if schematic_name.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.montecarlo requires a non-empty 'schematic' value",
            );
        }
        if measure.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.montecarlo requires a non-empty 'measure' value",
            );
        }
        if !(1..=MAX_EXPERIMENT_MONTECARLO_SAMPLES).contains(&samples_count) {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.montecarlo 'samples' must be between 1 and \
                     {MAX_EXPERIMENT_MONTECARLO_SAMPLES}; got {samples_count}"
                ),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The existing named error for a missing schematic, before the
        // declared-parameter check and any simulation.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&schematic_name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{schematic_name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let stored = match SchematicStore::open(active, &schematic_name) {
            Ok(stored) => stored,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let declared: Vec<String> = stored.parameters().keys().cloned().collect();
        for variation in &variations {
            if !stored.parameters().contains_key(&variation.parameter) {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "experiment.montecarlo variation '{}' is not declared on schematic \
                         '{schematic_name}'; declared parameters: {}",
                        variation.parameter,
                        bounded_names(&declared)
                    ),
                );
            }
        }
        // Canonical descriptor for the history `inputHash`, built
        // before the variations move into the Monte Carlo run.
        let descriptor = with_optional_pss_descriptor(
            with_optional_supply_descriptor(
                with_optional_model_package(
                    with_optional_temperature_celsius(
                        experiment_history_montecarlo_descriptor(
                            &schematic_name,
                            &measure,
                            seed,
                            samples_count,
                            &experiment_history_variations(&variations),
                        ),
                        temperature_celsius_argument,
                    ),
                    &model_package_name,
                ),
                supply.as_ref(),
            ),
            pss.as_ref(),
        );
        let experiment = icstudio_experiment::MonteCarlo {
            seed,
            samples: samples_count,
            variations,
        };
        let draws = experiment.samples();
        let Some(models) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        // The selected structural package, resolved once per call
        // (see `resolve_selected_structural_device_package`): the
        // default scaffold absent both arguments, the named scaffold
        // for `devicePackage` alone, or the registry pack for the
        // pair. Registry failures are `-32001` with the pack crate's
        // wording, before any measure run.
        let devices = match resolve_selected_structural_device_package(
            active,
            &device_package_arg,
            &pdk_registry_arg,
        ) {
            Ok(devices) => devices,
            Err(message) => return error_response(id, -32001, &message),
        };
        let base_library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // Measure one sample, mirroring the per-corner closure of
        // `experiment_corners_tool` exactly (see the CLI
        // `experiment_montecarlo_command`): the overridden copy, flattened
        // over the project library with the named schematic replaced by
        // its overridden copy, at an operating point (Moderate accuracy,
        // dense solver), with the measure node's voltage read from the
        // summary. Alongside the voltage it returns the persisted run id
        // when `persist` stored this sample (`None` without the flag).
        let measure_sample =
            |overrides: &BTreeMap<String, String>| -> Result<(f64, Option<String>), String> {
                let top = stored
                    .with_overridden_parameters(overrides)
                    .map_err(|error| error.to_string())?;
                let mut library = base_library.clone();
                library.insert(top.name().to_string(), top.clone());
                let flattened = netlist_with_package(&top, &library, Some(&devices))
                    .map_err(|error| error.to_string())?;
                let top_circuit = flattened
                    .circuits()
                    .get(flattened.top())
                    .ok_or_else(|| "netlist top circuit is missing".to_string())?;
                // The caller's supply name addresses a schematic
                // instance; resolve it to the flattened bound element
                // name the spice entry point matches on (see
                // `resolve_bound_supply_source`). Unmatched names pass
                // through verbatim so spice's named refusal surfaces;
                // an ambiguous name is the shared named resolution
                // error (promoted to `-32001` by this arm).
                let bound_supply_source: Option<String> = match supply.as_ref() {
                    Some((source, _)) => Some(resolve_bound_supply_source(
                        top_circuit.instances().keys(),
                        source,
                    )?),
                    None => None,
                };
                // A DC quad's caller-named source resolves to the
                // flattened bound element name per evaluation (see
                // `bound_experiment_analysis`); any other analysis is
                // unchanged.
                let analysis =
                    bound_experiment_analysis(&analysis, top_circuit.instances().keys())?;
                for instance in top_circuit.instances().values() {
                    if instance.kind != DeviceKind::Mosfet {
                        continue;
                    }
                    if mosfet_model(&devices, &instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in package '{}'",
                            instance.model_or_value,
                            devices.name()
                        ));
                    }
                    if models.device(&instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in model package '{}'",
                            instance.model_or_value, models.name
                        ));
                    }
                }
                // First run never persists: it reproduces the legacy measure
                // exactly in the absent-temperature/absent-supply case, and
                // only a successful measure is persisted below, so a failing
                // sample stores no run (see the method docs).
                let measured = (|| {
                    let run_summary =
                        run_netlist_simulation_with_supply_verilog_a_and_device_package(
                            active,
                            &flattened,
                            &schematic_name,
                            &models,
                            &analysis,
                            AccuracyMode::Moderate,
                            false,
                            SolverKind::Dense,
                            false,
                            temperature_k,
                            bound_supply_source.as_deref(),
                            supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                            &BTreeMap::new(),
                            Some(&devices),
                        )
                        .map_err(|error| error.message().to_string())?;
                    experiment_measure_voltage(
                        &run_summary,
                        &measure,
                        &schematic_name,
                        pss.as_ref(),
                    )
                })();
                match measured {
                    Ok(voltage) if persist => {
                        // The same entry point with `persist=true` — the path
                        // `simulate --persist` uses, including this call's
                        // supply pair. A persistence failure
                        // fails this sample rather than reporting an unstored
                        // value.
                        let persisted =
                            run_netlist_simulation_with_supply_verilog_a_and_device_package(
                                active,
                                &flattened,
                                &schematic_name,
                                &models,
                                &analysis,
                                AccuracyMode::Moderate,
                                true,
                                SolverKind::Dense,
                                false,
                                temperature_k,
                                bound_supply_source.as_deref(),
                                supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                                &BTreeMap::new(),
                                Some(&devices),
                            )
                            .map_err(|error| error.message().to_string())?;
                        let run_id = persisted
                            .persisted_run()
                            .ok_or_else(|| "simulation produced no persisted run".to_string())?
                            .to_string();
                        Ok((voltage, Some(run_id)))
                    }
                    Ok(voltage) => Ok((voltage, None)),
                    Err(error) => Err(error),
                }
            };
        // Manual checked iteration (see the method docs): every sample is
        // attempted in draw order; a per-sample failure is kept in its
        // slot and does not abort the run.
        let mut results: Vec<MonteCarloSampleOutcome> = Vec::with_capacity(draws.len());
        for draw in &draws {
            // Drawn values are absolute base units: the `{}` Display text
            // is the override string (no suffix scaling).
            let overrides: BTreeMap<String, String> = draw
                .iter()
                .map(|(name, value)| (name.clone(), format!("{value}")))
                .collect();
            let (result, persisted_run) = match measure_sample(&overrides) {
                Ok((value, run_id)) => (Ok(value), run_id),
                Err(error) => (Err(error), None),
            };
            results.push(MonteCarloSampleOutcome {
                parameters: draw.clone(),
                result,
                persisted_run,
            });
        }
        // An ambiguous typed source name is a request-level
        // resolution refusal, not a per-sample failure: promote it
        // to the tool-level `-32001` (see `experiment.corners`).
        if let Some(message) = results
            .iter()
            .filter_map(|sample| sample.result.as_ref().err())
            .find(|error| is_ambiguous_source_error(error))
        {
            return error_response(id, -32001, message);
        }
        let successful: Vec<f64> = results
            .iter()
            .filter_map(|sample| sample.result.as_ref().ok().copied())
            .collect();
        let failed = results
            .iter()
            .filter(|sample| sample.result.is_err())
            .count();
        // Summary over the successful samples only; null when none succeed.
        // The tool still succeeds (see the method docs): the per-sample
        // errors in the JSON carry what failed.
        let summary = if successful.is_empty() {
            None
        } else {
            match icstudio_experiment::Summary::from_measurements(&successful) {
                Ok(summary) => Some(summary),
                Err(error) => return error_response(id, -32001, &error),
            }
        };
        let persisted_runs: Vec<Option<String>> = results
            .iter()
            .map(|sample| sample.persisted_run.clone())
            .collect();
        let body = experiment_montecarlo_json(
            &schematic_name,
            &measure,
            seed,
            &results,
            summary.as_ref(),
            failed,
            persist.then_some(persisted_runs.as_slice()),
        );
        // Record exactly one history line after the structured result
        // (including the all-failed one), mirroring the CLI; silent
        // best-effort on failure (see `record_experiment_history`).
        record_experiment_history(
            active,
            ExperimentHistoryRecord {
                kind: "montecarlo".to_string(),
                schematic: schematic_name.clone(),
                measure: measure.clone(),
                setup: setup.map(str::to_string),
                summary: history_summary(&format!(
                    "{{\"failed\":{failed},\"summary\":{}}}",
                    experiment_summary_json(summary.as_ref())
                )),
                input_hash: experiment_history_input_hash(&descriptor),
            },
        );
        tool_result(id, &body)
    }

    /// `experiment.yield`: estimate the yield of one stored schematic
    /// over deterministic Monte Carlo samples against an inclusive
    /// measured-voltage spec, mirroring the CLI `experiment yield`
    /// command.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in `experiment.corners`/`experiment.montecarlo` and
    /// `simulate`): `schematic` and `measure` are required non-empty
    /// strings, `seed` is a required unsigned 64-bit integer (parsed from
    /// the raw JSON number, as in `experiment.montecarlo`), `samples` is
    /// a required integer between 1 and
    /// [`MAX_EXPERIMENT_MONTECARLO_SAMPLES`], `variations` is a required
    /// non-empty array of variation objects (exactly
    /// `{parameter, uniform:{low,high}}` or
    /// `{parameter, normal:{mean,stddev}}`, parsed by the same
    /// [`montecarlo_variations_for`] as `experiment.montecarlo`), `spec`
    /// is a required `{low, high}` object of finite numbers with
    /// `low <= high` (see [`experiment_yield_spec`]), `persist` is an
    /// optional boolean (default `false`; a wrong-typed value is a
    /// `-32602`), and `temperatureCelsius` is an optional number in
    /// degrees Celsius converted to kelvin (+273.15) exactly as
    /// `simulate`/`experiment.corners` convert it
    /// ([`optional_temperature_celsius_k`]): a present value (including
    /// `null`) must be finite and convert to a positive kelvin
    /// temperature, otherwise `-32602` naming `temperatureCelsius`,
    /// before the active-project check. `modelPackage` is an optional
    /// string naming `open_demo_level1` (the default) or
    /// `open_demo_bsim4`, validated exactly like `simulate`'s
    /// `modelPackage` ([`optional_model_package`]): a wrong-typed or
    /// unknown value is `-32602` naming `modelPackage` (unknown
    /// echoing the expected set), before the active-project check.
    /// `supplySource`/`supplyVolts` are a paired optional
    /// explicit named-voltage-source DC override
    /// ([`optional_supply`]): exactly one present is `-32602` naming
    /// the missing partner (checked before the active-project check,
    /// and before either value is inspected, mirroring the project
    /// validator), `supplySource` must be a non-empty string, and
    /// `supplyVolts` must be a finite number of any sign (including
    /// 0 and negatives); a wrong-typed, empty, or non-finite value
    /// is `-32602` naming the offending argument.
    /// `pssPeriod`/`pssTimeStep` (driven) and
    /// `pssAutoPeriod`/`pssAutoTimeStep` (autonomous) and
    /// `hbPeriod`/`hbHarmonics` (harmonic balance) are paired
    /// optional periodic specifications ([`optional_experiment_pss`]):
    /// exactly one present in a pair is `-32602` naming the missing
    /// partner (checked before the active-project check, and before
    /// either value is inspected, mirroring the supply pair), each
    /// value must be a finite positive number of seconds (a
    /// wrong-typed, non-finite, or non-positive value is `-32602`
    /// naming the field, mirroring `simulate`'s PSS validation), the
    /// autonomous pair's derived `round(period/timeStep)` step count
    /// must come from a raw ratio of at least 2 and fit in `u32`
    /// (`-32602` naming both fields and echoing both values), and
    /// both PSS pairs together are `-32602` mutually exclusive naming
    /// both pairs, either PSS pair together with any HB key is
    /// `-32602` mutually exclusive naming the PSS and HB pairs, and
    /// the HB pair's `hbHarmonics` must be an integer in 1..=10
    /// (`-32602` naming `hbHarmonics`), any PSS/HB key together with
    /// any DC key is `-32602` mutually exclusive naming both pairs
    /// (driven wording first), the DC quad is all-or-none naming the
    /// first present and first missing key, `dcStart`/`dcStop` are
    /// finite signed numbers, and `dcStep` is finite and positive
    /// with `dcStop >= dcStart` and at most 10000 sweep points, any
    /// PSS/HB/DC key together with any Tran key is `-32602` mutually
    /// exclusive naming both modes (driven wording first), the Tran
    /// pair is paired (exactly one present refused naming the missing
    /// partner), `tranStop`/`tranStep` are finite positive numbers of
    /// seconds, and the step count `round(tranStop/tranStep)` is in
    /// the core transient range 1 to 10000000, any PSS/HB/DC/Tran
    /// key together with `acFreq` is `-32602` mutually exclusive
    /// naming both modes (driven wording first), and `acFreq` is a
    /// finite positive number of hertz. Any
    /// PSS/HB/DC/Tran/AC key together with `noiseFreq` is likewise
    /// `-32602` mutually exclusive naming both modes (driven wording
    /// first), and `noiseFreq` is a finite positive number of hertz.
    /// Any PSS/HB/DC/Tran/AC/Noise key together with any PAC key
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// or `pacInputSource` alone) is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the five
    /// required PAC keys are all-or-none (any one present without all
    /// five -- `pacInputSource` alone counts as present -- is refused
    /// naming the first present and first missing key),
    /// `pacPeriod`/`pacStartFrequency`/`pacStopFrequency` are finite
    /// positive numbers, `pacHarmonics` is an integer in 1..=10,
    /// `pacPoints` is an integer in 1..=64, the optional
    /// `pacInputSource` must be a string (absent, empty, or
    /// whitespace-only selects the core default first independent
    /// source), and `pacStopFrequency` must be at least
    /// `pacStartFrequency`. Any PSS/HB/DC/Tran/AC/Noise/PAC key
    /// together with any PXF key is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the six
    /// PXF keys are all-or-none (any one present without all six is
    /// refused naming the first present and first missing key),
    /// `pxfPeriod`/`pxfStartFrequency`/`pxfStopFrequency` are finite
    /// positive numbers, `pxfHarmonics` is an integer in 1..=10,
    /// `pxfInputSources` is an array of 1 to 8 distinct non-blank
    /// source-name strings (duplicates and over-cap lists refused
    /// by name, mirroring the project validator), `pxfPoints` is an
    /// integer in 1..=64, `pxfStopFrequency` must be at least
    /// `pxfStartFrequency`, and no swept input frequency may cross
    /// DC at a sideband (the validator's pure-value DC-crossing
    /// mirror); the graded work cap and probe existence remain
    /// core-at-run refusals. Any PSS/HB/DC/Tran/AC/Noise/PAC/PXF
    /// key together with any PNoise key is likewise `-32602`
    /// mutually exclusive naming both modes (driven wording
    /// first, PXF wording last); the three PNoise keys are
    /// all-or-none (any one present without all three is refused
    /// naming the first present and first missing key),
    /// `pnoisePeriod`/`pnoiseFreq` are finite positive numbers,
    /// `pnoiseHarmonics` is an integer in 1..=10, and the single
    /// output frequency may not cross DC at a sideband (the
    /// validator's pure-value DC-crossing mirror); the optional
    /// referral pair (`pnoiseInputSource` a non-blank string --
    /// blank refused, no default probe -- and
    /// `pnoiseConversionSideband` a signed integer in -10..=10
    /// with `|κ| <= pnoiseHarmonics`, a nonzero sideband without a
    /// probe refused naming both while an explicit `0` without a
    /// probe stays valid referral-off, and with a probe the
    /// derived `f_in` positive and clear of DC crossings on the
    /// derived axis, all validator pure-value mirrors); the graded
    /// work cap, probe existence, and zero gain remain core-at-run
    /// refusals.
    /// Present, every measure/persist evaluation runs the
    /// selected periodic analysis ([`experiment_analysis`]) with
    /// temperature, supply, Verilog-A, and package composition
    /// unchanged, and the measure is the endpoint (tau = T; the solved
    /// period for autonomous PSS) node voltage via
    /// [`pss_endpoint_node_voltage`], for HB
    /// [`hb_endpoint_node_voltage`], for DC
    /// [`dc_endpoint_node_voltage`] (the final sweep sample), or for
    /// Tran [`tran_endpoint_node_voltage`] (the final time sample), or
    /// for AC [`ac_node_magnitude`] (the node voltage magnitude at
    /// `acFreq`), for Noise [`noise_node_density`] (the
    /// output-referred noise density in V/sqrt(Hz) at `noiseFreq`), or
    /// for PAC [`pac_k0_node_magnitude`] (the `k = 0` sideband
    /// magnitude at `pacStartFrequency`, the first input frequency),
    /// or for PXF [`pxf_first_k0_node_magnitude`] (the first probe's
    /// `k = 0` sideband magnitude at `pxfStartFrequency`, the first
    /// input frequency), or for PNoise [`pnoise_node_density`]
    /// (the periodic noise density in V/sqrt(Hz) at `pnoiseFreq`),
    /// or for PNoise with referral [`pnoise_referred_density`]
    /// (the pair-referred density in probe-referred units --
    /// V/sqrt(Hz) for a voltage probe, A/sqrt(Hz) for a current
    /// probe -- at `pnoiseFreq`)
    /// ([`experiment_measure_voltage`]),
    /// with failures routed through this arm's existing failure shapes.
    /// Absent (all three pairs, the DC quad, the Tran pair,
    /// `acFreq`, `noiseFreq`, the PAC group, the PXF group, and
    /// the PNoise group),
    /// every run is the
    /// legacy operating
    /// point byte-identically.
    /// `devicePackage`/`pdkRegistry` are the optional structural
    /// selection, validated exactly like `simulate`'s (see
    /// [`optional_structural_device_package`]): a scaffold name
    /// alone, or a pack name with a project-relative `pdkRegistry`
    /// (`pdkRegistry` without `devicePackage` is `-32602` naming the
    /// missing partner; a missing/unreadable registry or unknown
    /// pack is `-32001` after the active-project check, with the
    /// pack wording verbatim). The selected package validates every
    /// measure/persist evaluation and is validation-only (no run
    /// identity or history-descriptor change), so absent and an
    /// explicit default scaffold are byte-identical legacy.
    /// `low == high` is allowed and
    /// means an exact-value pass.
    /// With no active project the
    /// tool reports `-32003`. An unknown schematic is a named `-32001`
    /// (`unknown schematic '<name>'; available: ...`, the CLI
    /// `open_stored_schematic` wording) before any simulation, and an
    /// undeclared varied parameter is a `-32602` naming the parameter,
    /// the schematic, and the declared parameters, as the CLI does.
    ///
    /// # Spec and adaptation of the library yield estimate
    ///
    /// Draws come from [`icstudio_experiment::MonteCarlo::samples`]
    /// (seed, count, and variations in order). Per draw, the measure
    /// closure mirrors the CLI/`experiment.montecarlo` exactly: the
    /// overridden copy via [`Schematic::with_overridden_parameters`] with
    /// each drawn `f64` formatted by `Display` in ABSOLUTE base units (no
    /// suffix scaling, so `uniform` 1000..3000 for a resistor draws ohms),
    /// flattened over the project library with the named schematic
    /// replaced by its overridden copy, MOSFET model checks against the
    /// selected structural device package and the selected model package,
    /// operating point via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package` at
    /// [`AccuracyMode::Moderate`] with the dense solver and this call's
    /// temperature (`Some(kelvin)` when `temperatureCelsius` is present,
    /// `None` when absent -- `None` is exactly the legacy
    /// `run_netlist_simulation_with_solver` behaviour and run identity,
    /// byte-identical output included) and this call's supply pair
    /// (the supplied name addresses a schematic instance and is resolved
    /// to its flattened bound name before the call, see
    /// [`resolve_bound_supply_source`], with unmatched names passed
    /// through so the spice refusal surfaces as-is and an ambiguous
    /// name refused by name at the tool level (`-32001`, the shared
    /// resolution error); `None`/0.0 when
    /// absent -- exactly the legacy behaviour and run identity), and
    /// node-voltage extraction with
    /// per-draw errors naming the measure node and the available nodes.
    /// A present supply pair overrides the named voltage source's DC
    /// value in every measure and persisted re-run; an unknown,
    /// non-voltage-source, or waveform source surfaces the spice
    /// refusal as-is as that draw's failed measure (counted in
    /// `failedMeasures`, not passing, `persistedRuns` entry `null`)
    /// before any persist re-run for that draw, so it stores no run.
    /// A present temperature is electrically real only for models that
    /// consume one (BSIM4-subset cards, Verilog-A); with the default
    /// `open_demo_level1` model package, whose card has no temperature
    /// coefficient, a present temperature changes the history
    /// descriptor (below) and the persisted run identity, but not
    /// Level-1 measured values, while the optional `modelPackage`
    /// argument selects `open_demo_bsim4`, for which both the package
    /// and the temperature are electrically real (absent/explicit
    /// level1 is byte-identical legacy). The
    /// measure is taken from a first non-persisted run; only when
    /// `persist` is true and the measure succeeded is the identical
    /// operating point re-run through the same entry point with
    /// `persist=true` (the `simulate --persist` path, no separate store
    /// writer here), capturing its persisted run id, so a failing
    /// measure stores no run and nothing is stored without the flag.
    /// The stored schematic is never modified. Run identity is the
    /// `icstudio-spice` one (the canonical text of the flattened netlist
    /// with this draw's overrides, plus the temperature when `Some`, is
    /// hashed), so distinct draws of a
    /// referenced parameter store distinct runs while repeated draws
    /// share one id and one identical result set, exactly as
    /// `simulate --param` and the CLI do. A persistence failure on an
    /// otherwise measured sample fails that measure (it counts in
    /// `failedMeasures`, is not passing, and its `persistedRuns` entry
    /// is `null`) rather than reporting an unstored value — the
    /// `experiment.montecarlo` choice.
    ///
    /// In the library, [`icstudio_experiment::yield_estimate`] applies its
    /// spec predicate to the parameter DRAWS of a Monte Carlo run. This
    /// tool adapts that draw-predicate to a measured-output predicate:
    /// the spec bounds are on the simulated `measure` voltage, which is
    /// an outcome of a draw rather than a draw itself, so counting is
    /// computed over the measured outcomes (mirroring the CLI
    /// `experiment yield` and the manual per-sample iteration of
    /// `experiment.montecarlo`), not by calling `yield_estimate` with a
    /// predicate over the draws. The Wilson 95% interval and the yield
    /// fraction are nevertheless computed exactly as the library's
    /// [`icstudio_experiment::YieldResult`] computes them over
    /// `(passing, samples)`: [`experiment_yield_outcome`] mirrors the
    /// library formula (including the `samples == 0` degenerate `NaN`
    /// fraction with a `(0, 1)` interval, which the `1..=256` `samples`
    /// range makes unreachable here, and the exact pinning of the lower
    /// bound to `0.0` when nothing passes and the upper bound to `1.0`
    /// when everything passes). The tests cross-check this mirror against
    /// `yield_estimate` itself on a synthetic analytic predicate.
    ///
    /// A failed measure (an unknown or non-finite `measure` node, or any
    /// other per-draw operating-point failure) counts as NOT passing and
    /// is counted in `failedMeasures`; the denominator is always the
    /// total number of draws (`samples`), never the number of successful
    /// measures. Passing is inclusive: a measured value in
    /// `[low, high]` passes.
    ///
    /// On success (including no sample passing or every measure failing,
    /// the CLI's exit-0 structured-partial choice) the structured result
    /// has the CLI-identical keys
    /// `{schematic,measure,spec,seed,samples,passing,failedMeasures,yield,confidenceInterval95}`:
    /// `spec` echoes `{low, high}`, `yield` is `passing / samples`, and
    /// `confidenceInterval95` is the Wilson interval above. Only when
    /// `persist` is true the result gains `persistedRuns:[runId|null,...]`
    /// after `confidenceInterval95` — the last legacy key, mirroring
    /// `experiment.corners`/`experiment.montecarlo`, where
    /// `persistedRuns` follows `failed`, the last legacy key there — one
    /// entry per sample in draw order (`null` where the measure failed);
    /// absent or false, the key is absent and the output is
    /// byte-identical to the legacy shape. History recording is
    /// unchanged by `persist` (it still records only the experiment
    /// summary, never the persisted run ids — the persisted runs are
    /// ordinary result-store runs under `.icstudio/results`, readable
    /// like any other run). The history `inputHash` descriptor is the
    /// shared store's legacy yield descriptor byte-for-byte when
    /// `temperatureCelsius` is absent; when present,
    /// `,"temperatureCelsius":<value>` is appended last (after `spec`;
    /// see [`with_optional_temperature_celsius`]). A non-default
    /// `modelPackage` appends `,"modelPackage":"<name>"` last, after
    /// the temperature field when present (see
    /// [`with_optional_model_package`]); absent/explicit
    /// `open_demo_level1` leaves the descriptor byte-identical. A
    /// present supply pair appends
    /// `,"supplySource":"<name>","supplyVolts":<value>` after
    /// the model-package field when present (see
    /// [`with_optional_supply_descriptor`]); absent leaves the
    /// descriptor byte-identical. A present driven PSS pair appends
    /// `,"pssPeriod":<value>,"pssTimeStep":<value>` last, after the
    /// supply fields when present (see [`with_optional_pss_descriptor`]);
    /// a present autonomous pair appends
    /// `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` last
    /// instead (the pairs are mutually exclusive); absent leaves the
    /// descriptor byte-identical.
    /// Numbers are rendered
    /// exactly as `experiment.corners` renders them
    /// ([`experiment_corner_number`]: `0` for zero, otherwise the full
    /// `Display` text; a non-finite value becomes `null`).
    pub(crate) fn experiment_yield_tool(&self, id: &str, arguments: &JsonValue) -> String {
        self.experiment_yield_tool_with_setup(id, arguments, None)
    }

    pub(crate) fn experiment_yield_tool_with_setup(
        &self,
        id: &str,
        arguments: &JsonValue,
        setup: Option<&str>,
    ) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let measure = match required_string(arguments, "measure") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let seed = match required_seed(arguments, "seed") {
            Ok(seed) => seed,
            Err(message) => return error_response(id, -32602, &message),
        };
        let samples_count = match required_usize(arguments, "samples") {
            Ok(samples) => samples,
            Err(message) => return error_response(id, -32602, &message),
        };
        let variations = match montecarlo_variations_for(arguments, "experiment.yield") {
            Ok(variations) => variations,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (spec_low, spec_high) = match experiment_yield_spec(arguments) {
            Ok(spec) => spec,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional temperature: degrees Celsius converted to kelvin,
        // validated exactly like `simulate`'s `temperatureCelsius`
        // (`-32602` naming the argument, before the active-project check).
        // Absent keeps a `None` measure temperature, so the legacy output,
        // run identity, and history descriptor are byte-identical.
        let temperature = match optional_temperature_celsius_k(arguments) {
            Ok(temperature) => temperature,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (temperature_celsius_argument, temperature_k) = match temperature {
            Some((celsius, kelvin)) => (Some(celsius), Some(kelvin)),
            None => (None, None),
        };
        // Optional model package, validated exactly like `simulate`'s
        // `modelPackage` (`-32602` naming the argument, before the
        // active-project check). Absent/explicit `open_demo_level1`
        // resolves the same models as the legacy pinned default, so
        // output, run identity, and history descriptor stay
        // byte-identical; a non-default package composes with the
        // temperature threaded above.
        let model_package_name = match optional_model_package(arguments) {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired supply override, validated before the
        // active-project check: exactly one present names the missing
        // partner, and a present pair must be a non-empty source name
        // plus a finite voltage of any sign (see `optional_supply`).
        let supply = match optional_supply(arguments) {
            Ok(supply) => supply,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired PSS parameters, validated before the
        // active-project check: the driven `pssPeriod`/`pssTimeStep`
        // pair and the mutually exclusive autonomous
        // `pssAutoPeriod`/`pssAutoTimeStep` pair; exactly one present
        // in a pair names the missing partner, both pairs present is
        // the mutual-exclusion refusal, and present values must be
        // finite positive numbers of seconds (the autonomous pair's
        // derived step count too; see `optional_experiment_pss`).
        // Absent keeps the legacy operating-point measure
        // byte-identically; present, every measure/persist evaluation
        // runs the selected periodic/DC analysis and the measure is
        // the endpoint (tau = T, or the final DC sweep sample) node
        // voltage (see
        // `experiment_analysis`/`experiment_measure_voltage`).
        let pss = match optional_experiment_pss(arguments) {
            Ok(pss) => pss,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = experiment_analysis(pss.clone(), &measure);
        // Optional structural DevicePackage selection, validated
        // exactly like `simulate`'s `devicePackage`/`pdkRegistry`
        // (`-32602` naming the argument, before the active-project
        // check; see `optional_structural_device_package`). Absent
        // keeps the shared default scaffold byte-identically; the
        // selected package is resolved once below, before measuring.
        let (device_package_arg, pdk_registry_arg) =
            match optional_structural_device_package(arguments) {
                Ok(selection) => selection,
                Err(message) => return error_response(id, -32602, &message),
            };
        if schematic_name.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.yield requires a non-empty 'schematic' value",
            );
        }
        if measure.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.yield requires a non-empty 'measure' value",
            );
        }
        if !(1..=MAX_EXPERIMENT_MONTECARLO_SAMPLES).contains(&samples_count) {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.yield 'samples' must be between 1 and \
                     {MAX_EXPERIMENT_MONTECARLO_SAMPLES}; got {samples_count}"
                ),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The existing named error for a missing schematic, before the
        // declared-parameter check and any simulation.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&schematic_name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{schematic_name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let stored = match SchematicStore::open(active, &schematic_name) {
            Ok(stored) => stored,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let declared: Vec<String> = stored.parameters().keys().cloned().collect();
        for variation in &variations {
            if !stored.parameters().contains_key(&variation.parameter) {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "experiment.yield variation '{}' is not declared on schematic \
                         '{schematic_name}'; declared parameters: {}",
                        variation.parameter,
                        bounded_names(&declared)
                    ),
                );
            }
        }
        // Canonical descriptor for the history `inputHash`, built
        // before the variations move into the Monte Carlo run.
        let descriptor = with_optional_pss_descriptor(
            with_optional_supply_descriptor(
                with_optional_model_package(
                    with_optional_temperature_celsius(
                        experiment_history_yield_descriptor(
                            &schematic_name,
                            &measure,
                            seed,
                            samples_count,
                            &experiment_history_variations(&variations),
                            spec_low,
                            spec_high,
                        ),
                        temperature_celsius_argument,
                    ),
                    &model_package_name,
                ),
                supply.as_ref(),
            ),
            pss.as_ref(),
        );
        let experiment = icstudio_experiment::MonteCarlo {
            seed,
            samples: samples_count,
            variations,
        };
        let draws = experiment.samples();
        let Some(models) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        // The selected structural package, resolved once per call
        // (see `resolve_selected_structural_device_package`): the
        // default scaffold absent both arguments, the named scaffold
        // for `devicePackage` alone, or the registry pack for the
        // pair. Registry failures are `-32001` with the pack crate's
        // wording, before any measure run.
        let devices = match resolve_selected_structural_device_package(
            active,
            &device_package_arg,
            &pdk_registry_arg,
        ) {
            Ok(devices) => devices,
            Err(message) => return error_response(id, -32001, &message),
        };
        let base_library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // Measure one sample, mirroring the per-sample closure of
        // `experiment_montecarlo_tool` exactly (see the CLI
        // `experiment_yield_command`): the overridden copy, flattened
        // over the project library with the named schematic replaced by
        // its overridden copy, at an operating point (Moderate accuracy,
        // dense solver), with the measure node's voltage read from the
        // summary. Alongside the voltage it returns the persisted run id
        // when `persist` stored this sample (`None` without the flag).
        let measure_sample =
            |overrides: &BTreeMap<String, String>| -> Result<(f64, Option<String>), String> {
                let top = stored
                    .with_overridden_parameters(overrides)
                    .map_err(|error| error.to_string())?;
                let mut library = base_library.clone();
                library.insert(top.name().to_string(), top.clone());
                let flattened = netlist_with_package(&top, &library, Some(&devices))
                    .map_err(|error| error.to_string())?;
                let top_circuit = flattened
                    .circuits()
                    .get(flattened.top())
                    .ok_or_else(|| "netlist top circuit is missing".to_string())?;
                // The caller's supply name addresses a schematic
                // instance; resolve it to the flattened bound element
                // name the spice entry point matches on (see
                // `resolve_bound_supply_source`). Unmatched names pass
                // through verbatim so spice's named refusal surfaces;
                // an ambiguous name is the shared named resolution
                // error (promoted to `-32001` by this arm).
                let bound_supply_source: Option<String> = match supply.as_ref() {
                    Some((source, _)) => Some(resolve_bound_supply_source(
                        top_circuit.instances().keys(),
                        source,
                    )?),
                    None => None,
                };
                // A DC quad's caller-named source resolves to the
                // flattened bound element name per evaluation (see
                // `bound_experiment_analysis`); any other analysis is
                // unchanged.
                let analysis =
                    bound_experiment_analysis(&analysis, top_circuit.instances().keys())?;
                for instance in top_circuit.instances().values() {
                    if instance.kind != DeviceKind::Mosfet {
                        continue;
                    }
                    if mosfet_model(&devices, &instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in package '{}'",
                            instance.model_or_value,
                            devices.name()
                        ));
                    }
                    if models.device(&instance.model_or_value).is_none() {
                        return Err(format!(
                            "unknown MOSFET model '{}' in model package '{}'",
                            instance.model_or_value, models.name
                        ));
                    }
                }
                // First run never persists: it reproduces the legacy measure
                // exactly in the absent-temperature/absent-supply case, and
                // only a successful measure is persisted below, so a failing
                // measure stores no run (see the method docs).
                let measured = (|| {
                    let run_summary =
                        run_netlist_simulation_with_supply_verilog_a_and_device_package(
                            active,
                            &flattened,
                            &schematic_name,
                            &models,
                            &analysis,
                            AccuracyMode::Moderate,
                            false,
                            SolverKind::Dense,
                            false,
                            temperature_k,
                            bound_supply_source.as_deref(),
                            supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                            &BTreeMap::new(),
                            Some(&devices),
                        )
                        .map_err(|error| error.message().to_string())?;
                    experiment_measure_voltage(
                        &run_summary,
                        &measure,
                        &schematic_name,
                        pss.as_ref(),
                    )
                })();
                match measured {
                    Ok(voltage) if persist => {
                        // The same entry point with `persist=true` — the path
                        // `simulate --persist` uses, including this call's
                        // supply pair. A persistence failure
                        // fails this measure rather than reporting an unstored
                        // value.
                        let persisted =
                            run_netlist_simulation_with_supply_verilog_a_and_device_package(
                                active,
                                &flattened,
                                &schematic_name,
                                &models,
                                &analysis,
                                AccuracyMode::Moderate,
                                true,
                                SolverKind::Dense,
                                false,
                                temperature_k,
                                bound_supply_source.as_deref(),
                                supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                                &BTreeMap::new(),
                                Some(&devices),
                            )
                            .map_err(|error| error.message().to_string())?;
                        let run_id = persisted
                            .persisted_run()
                            .ok_or_else(|| "simulation produced no persisted run".to_string())?
                            .to_string();
                        Ok((voltage, Some(run_id)))
                    }
                    Ok(voltage) => Ok((voltage, None)),
                    Err(error) => Err(error),
                }
            };
        // Count over measured outcomes (see the method docs): a finite
        // measured voltage inside the inclusive spec passes; a finite
        // voltage outside it does not; every failed measure counts as
        // not passing and is tallied in `failedMeasures`, with the total
        // number of draws as the denominator. The persisted run id per
        // sample (one entry per draw, in draw order) is collected beside
        // the counts and only printed when `persist` is true.
        let mut passing = 0usize;
        let mut failed_measures = 0usize;
        // The first ambiguous-source resolution error, if any sample
        // hits one: promoted to the tool-level `-32001` after the
        // loop (see `experiment.corners`), since this arm otherwise
        // discards per-sample error strings.
        let mut ambiguous_source: Option<String> = None;
        let mut persisted_runs: Vec<Option<String>> = Vec::with_capacity(draws.len());
        for draw in &draws {
            // Drawn values are absolute base units: the `{}` Display text
            // is the override string (no suffix scaling).
            let overrides: BTreeMap<String, String> = draw
                .iter()
                .map(|(name, value)| (name.clone(), format!("{value}")))
                .collect();
            match measure_sample(&overrides) {
                Ok((value, run_id)) => {
                    persisted_runs.push(run_id);
                    if value.is_finite() && (spec_low..=spec_high).contains(&value) {
                        passing += 1;
                    } else if !value.is_finite() {
                        failed_measures += 1;
                    }
                }
                Err(error) => {
                    persisted_runs.push(None);
                    failed_measures += 1;
                    if ambiguous_source.is_none() && is_ambiguous_source_error(&error) {
                        ambiguous_source = Some(error);
                    }
                }
            }
        }
        if let Some(message) = ambiguous_source {
            return error_response(id, -32001, &message);
        }
        let outcome = experiment_yield_outcome(passing, draws.len());
        let body = experiment_yield_json(
            &schematic_name,
            &measure,
            (spec_low, spec_high),
            seed,
            &outcome,
            failed_measures,
            persist.then_some(persisted_runs.as_slice()),
        );
        // Record exactly one history line after the structured result
        // (including zero passing), mirroring the CLI; silent
        // best-effort on failure (see `record_experiment_history`).
        record_experiment_history(
            active,
            ExperimentHistoryRecord {
                kind: "yield".to_string(),
                schematic: schematic_name.clone(),
                measure: measure.clone(),
                setup: setup.map(str::to_string),
                summary: history_summary(&format!(
                    "{{\"passing\":{},\"samples\":{},\"yield\":{},\"failedMeasures\":{failed_measures}}}",
                    outcome.passing,
                    outcome.samples,
                    experiment_corner_number(outcome.yield_fraction)
                )),
                input_hash: experiment_history_input_hash(&descriptor),
            },
        );
        tool_result(id, &body)
    }

    /// `experiment.optimize`: minimize the squared error between the
    /// operating-point voltage of a measure node and a target over
    /// bounded schematic parameters, mirroring the CLI
    /// `experiment optimize` command.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in `experiment.corners`/`experiment.montecarlo` and
    /// `simulate`): `schematic` and `measure` are required non-empty
    /// strings, `target` is a required finite number, `parameters` is a
    /// required non-empty array of `{name, low, high, start?}` objects
    /// (see [`experiment_optimize_parameters`]), `maxIterations` is an
    /// optional positive integer, `tolerance` is an optional positive
    /// finite number, `persist` is an optional boolean (default
    /// `false`; a wrong-typed value is a `-32602`), and
    /// `temperatureCelsius` is an optional number in degrees Celsius
    /// converted to kelvin (+273.15) exactly as
    /// `simulate`/`experiment.corners` convert it
    /// ([`optional_temperature_celsius_k`]): a present value (including
    /// `null`) must be finite and convert to a positive kelvin
    /// temperature, otherwise `-32602` naming `temperatureCelsius`,
    /// before the active-project check. `modelPackage` is an optional
    /// string naming `open_demo_level1` (the default) or
    /// `open_demo_bsim4`, validated exactly like `simulate`'s
    /// `modelPackage` ([`optional_model_package`]): a wrong-typed or
    /// unknown value is `-32602` naming `modelPackage` (unknown
    /// echoing the expected set), before the active-project check.
    /// `supplySource`/`supplyVolts` are a paired optional
    /// explicit named-voltage-source DC override
    /// ([`optional_supply`]): exactly one present is `-32602` naming
    /// the missing partner (checked before the active-project check,
    /// and before either value is inspected, mirroring the project
    /// validator), `supplySource` must be a non-empty string, and
    /// `supplyVolts` must be a finite number of any sign (including
    /// 0 and negatives); a wrong-typed, empty, or non-finite value
    /// is `-32602` naming the offending argument.
    /// `pssPeriod`/`pssTimeStep` (driven) and
    /// `pssAutoPeriod`/`pssAutoTimeStep` (autonomous) and
    /// `hbPeriod`/`hbHarmonics` (harmonic balance) are paired
    /// optional periodic specifications ([`optional_experiment_pss`]):
    /// exactly one present in a pair is `-32602` naming the missing
    /// partner (checked before the active-project check, and before
    /// either value is inspected, mirroring the supply pair), each
    /// value must be a finite positive number of seconds (a
    /// wrong-typed, non-finite, or non-positive value is `-32602`
    /// naming the field, mirroring `simulate`'s PSS validation), the
    /// autonomous pair's derived `round(period/timeStep)` step count
    /// must come from a raw ratio of at least 2 and fit in `u32`
    /// (`-32602` naming both fields and echoing both values), and
    /// both PSS pairs together are `-32602` mutually exclusive naming
    /// both pairs, either PSS pair together with any HB key is
    /// `-32602` mutually exclusive naming the PSS and HB pairs, and
    /// the HB pair's `hbHarmonics` must be an integer in 1..=10
    /// (`-32602` naming `hbHarmonics`), any PSS/HB key together with
    /// any DC key is `-32602` mutually exclusive naming both pairs
    /// (driven wording first), the DC quad is all-or-none naming the
    /// first present and first missing key, `dcStart`/`dcStop` are
    /// finite signed numbers, and `dcStep` is finite and positive
    /// with `dcStop >= dcStart` and at most 10000 sweep points, any
    /// PSS/HB/DC key together with any Tran key is `-32602` mutually
    /// exclusive naming both modes (driven wording first), the Tran
    /// pair is paired (exactly one present refused naming the missing
    /// partner), `tranStop`/`tranStep` are finite positive numbers of
    /// seconds, and the step count `round(tranStop/tranStep)` is in
    /// the core transient range 1 to 10000000, any PSS/HB/DC/Tran
    /// key together with `acFreq` is `-32602` mutually exclusive
    /// naming both modes (driven wording first), and `acFreq` is a
    /// finite positive number of hertz. Any
    /// PSS/HB/DC/Tran/AC key together with `noiseFreq` is likewise
    /// `-32602` mutually exclusive naming both modes (driven wording
    /// first), and `noiseFreq` is a finite positive number of hertz.
    /// Any PSS/HB/DC/Tran/AC/Noise key together with any PAC key
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// or `pacInputSource` alone) is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the five
    /// required PAC keys are all-or-none (any one present without all
    /// five -- `pacInputSource` alone counts as present -- is refused
    /// naming the first present and first missing key),
    /// `pacPeriod`/`pacStartFrequency`/`pacStopFrequency` are finite
    /// positive numbers, `pacHarmonics` is an integer in 1..=10,
    /// `pacPoints` is an integer in 1..=64, the optional
    /// `pacInputSource` must be a string (absent, empty, or
    /// whitespace-only selects the core default first independent
    /// source), and `pacStopFrequency` must be at least
    /// `pacStartFrequency`. Any PSS/HB/DC/Tran/AC/Noise/PAC key
    /// together with any PXF key is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the six
    /// PXF keys are all-or-none (any one present without all six is
    /// refused naming the first present and first missing key),
    /// `pxfPeriod`/`pxfStartFrequency`/`pxfStopFrequency` are finite
    /// positive numbers, `pxfHarmonics` is an integer in 1..=10,
    /// `pxfInputSources` is an array of 1 to 8 distinct non-blank
    /// source-name strings (duplicates and over-cap lists refused
    /// by name, mirroring the project validator), `pxfPoints` is an
    /// integer in 1..=64, `pxfStopFrequency` must be at least
    /// `pxfStartFrequency`, and no swept input frequency may cross
    /// DC at a sideband (the validator's pure-value DC-crossing
    /// mirror); the graded work cap and probe existence remain
    /// core-at-run refusals. Any PSS/HB/DC/Tran/AC/Noise/PAC/PXF
    /// key together with any PNoise key is likewise `-32602`
    /// mutually exclusive naming both modes (driven wording
    /// first, PXF wording last); the three PNoise keys are
    /// all-or-none (any one present without all three is refused
    /// naming the first present and first missing key),
    /// `pnoisePeriod`/`pnoiseFreq` are finite positive numbers,
    /// `pnoiseHarmonics` is an integer in 1..=10, and the single
    /// output frequency may not cross DC at a sideband (the
    /// validator's pure-value DC-crossing mirror); the optional
    /// referral pair (`pnoiseInputSource` a non-blank string --
    /// blank refused, no default probe -- and
    /// `pnoiseConversionSideband` a signed integer in -10..=10
    /// with `|κ| <= pnoiseHarmonics`, a nonzero sideband without a
    /// probe refused naming both while an explicit `0` without a
    /// probe stays valid referral-off, and with a probe the
    /// derived `f_in` positive and clear of DC crossings on the
    /// derived axis, all validator pure-value mirrors); the graded
    /// work cap, probe existence, and zero gain remain core-at-run
    /// refusals.
    /// Present, every measure/persist evaluation runs the
    /// selected periodic analysis ([`experiment_analysis`]) with
    /// temperature, supply, Verilog-A, and package composition
    /// unchanged, and the measure is the endpoint (tau = T; the solved
    /// period for autonomous PSS) node voltage via
    /// [`pss_endpoint_node_voltage`], for HB
    /// [`hb_endpoint_node_voltage`], for DC
    /// [`dc_endpoint_node_voltage`] (the final sweep sample), or for
    /// Tran [`tran_endpoint_node_voltage`] (the final time sample), or
    /// for AC [`ac_node_magnitude`] (the node voltage magnitude at
    /// `acFreq`), for Noise [`noise_node_density`] (the
    /// output-referred noise density in V/sqrt(Hz) at `noiseFreq`), or
    /// for PAC [`pac_k0_node_magnitude`] (the `k = 0` sideband
    /// magnitude at `pacStartFrequency`, the first input frequency),
    /// or for PXF [`pxf_first_k0_node_magnitude`] (the first probe's
    /// `k = 0` sideband magnitude at `pxfStartFrequency`, the first
    /// input frequency), or for PNoise [`pnoise_node_density`]
    /// (the periodic noise density in V/sqrt(Hz) at `pnoiseFreq`),
    /// or for PNoise with referral [`pnoise_referred_density`]
    /// (the pair-referred density in probe-referred units --
    /// V/sqrt(Hz) for a voltage probe, A/sqrt(Hz) for a current
    /// probe -- at `pnoiseFreq`)
    /// ([`experiment_measure_voltage`]),
    /// with failures routed through this arm's existing failure shapes.
    /// Absent (all three pairs, the DC quad, the Tran pair,
    /// `acFreq`, `noiseFreq`, the PAC group, the PXF group, and
    /// the PNoise group),
    /// every run is the
    /// legacy operating
    /// point byte-identically.
    /// `devicePackage`/`pdkRegistry` are the optional structural
    /// selection, validated exactly like `simulate`'s (see
    /// [`optional_structural_device_package`]): a scaffold name
    /// alone, or a pack name with a project-relative `pdkRegistry`
    /// (`pdkRegistry` without `devicePackage` is `-32602` naming the
    /// missing partner; a missing/unreadable registry or unknown
    /// pack is `-32001` after the active-project check, with the
    /// pack wording verbatim). The selected package validates every
    /// measure/persist evaluation and is validation-only (no run
    /// identity or history-descriptor change), so absent and an
    /// explicit default scaffold are byte-identical legacy.
    /// With no active project
    /// the tool reports `-32003`.
    /// An unknown schematic is a named `-32001`
    /// (`unknown schematic '<name>'; available: ...`, the CLI
    /// `open_stored_schematic` wording) before any simulation, and an
    /// undeclared optimized parameter is a `-32602` naming the parameter,
    /// the schematic, and the declared parameters, as the CLI does.
    ///
    /// # Normalized coordinates
    ///
    /// The library minimizer ([`icstudio_experiment::minimize`]) takes raw
    /// `-gradient` descent steps (the Armijo backtracking line search
    /// starts at step 1.0 and only halves), so its steps are in whatever
    /// units the parameters carry. In absolute schematic units that
    /// progress is negligible: for a 1k/1k divider targeting 1/3 at the
    /// 1000-ohm start, the objective gradient with respect to ohms is
    /// only about -8.3e-5, so steps are ~1e-4 ohms and even the default
    /// 1000 iterations move the value by well under an ohm. This tool
    /// therefore runs the minimizer over normalized unit-box coordinates
    /// `u = (actual - low) / (high - low)` with bounds `(0.0, 1.0)`,
    /// converting each candidate back with
    /// `actual = low + u * (high - low)` for the simulation override, and
    /// denormalizing the best values for the output.
    /// [`icstudio_experiment::Parameters::new`] builds the normalized
    /// vector from the validated actual bounds. `tolerance` consequently
    /// applies in normalized coordinates (gradient and step sizes over
    /// the unit box), while the objective, iterations, converged flag,
    /// and history keep their usual meanings. The finite-difference
    /// `step_scale` stays at the library default; there is deliberately
    /// no argument for it in this slice.
    ///
    /// The objective closure mirrors the CLI exactly: an in-memory copy
    /// via [`Schematic::with_overridden_parameters`] with every
    /// optimized parameter overridden by its current denormalized value
    /// (formatted with `Display` in ABSOLUTE base units, no suffix
    /// scaling, so 500 to 3000 for a resistor is ohms), flattened over
    /// the project library with the named schematic replaced by its
    /// overridden copy, MOSFET model checks against the selected structural device package and the
    /// selected model package, operating point via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package` at
    /// [`AccuracyMode::Moderate`] with the dense solver and this call's
    /// temperature (`Some(kelvin)` when `temperatureCelsius` is present,
    /// `None` when absent -- `None` is exactly the legacy
    /// `run_netlist_simulation_with_solver` behaviour and run identity,
    /// byte-identical output included) and this call's supply pair
    /// (the supplied name addresses a schematic instance and is resolved
    /// to its flattened bound name before the call, see
    /// [`resolve_bound_supply_source`], with unmatched names passed
    /// through so the spice refusal surfaces as-is and an ambiguous
    /// name refused by name at the tool level (`-32001`, the shared
    /// resolution error); `None`/0.0 when
    /// absent -- exactly the legacy behaviour and run identity), and
    /// node-voltage extraction. A present supply pair overrides the
    /// named voltage source's DC value in every objective evaluation
    /// and the persisted re-run; an unknown, non-voltage-source, or
    /// waveform source is an objective `Err` surfaced as-is, so
    /// `minimize` stops keeping the accepted state (a `null` objective
    /// when it errors before any value was accepted) and, with no
    /// finite objective, the persisted re-run stores nothing. A
    /// present temperature is electrically real only for models that
    /// consume one (BSIM4-subset cards, Verilog-A); with the default
    /// `open_demo_level1` model package, whose card has no temperature
    /// coefficient, a present temperature changes the history
    /// descriptor (below) and the persisted run identity, but not
    /// Level-1 measured values, while the optional `modelPackage`
    /// argument selects `open_demo_bsim4`, for which both the package
    /// and the temperature are electrically real (absent/explicit
    /// level1 is byte-identical legacy). The objective
    /// is `(voltage - target)^2`. A missing or non-finite measure node is
    /// an `Err` naming the node and the available nodes, so `minimize`
    /// stops the run keeping the accepted state, exactly as the library
    /// documents.
    ///
    /// # Persistence (`persist`)
    ///
    /// Objective evaluations never persist, exactly as in
    /// `experiment.corners`/`experiment.montecarlo` (the CLI measure-first
    /// pattern): the measure is taken from non-persisted runs only. Only
    /// when `persist` is true and minimization completed with a finite
    /// objective is the identical operating point re-run exactly once
    /// with the best (denormalized) parameters through the same entry
    /// point with `persist=true` (the `simulate --persist` path, no
    /// separate store writer here), capturing its persisted run id. The
    /// stored schematic is never modified. Run identity is the
    /// `icstudio-spice` one (the canonical text of the flattened netlist
    /// with the best overrides, plus the temperature when `Some`, is
    /// hashed), so the persisted run is an
    /// ordinary result-store run under `.icstudio/results`, readable
    /// like any other run. A null objective (total objective failure)
    /// stores nothing. A persistence failure on the re-run after a finite
    /// objective does NOT fail the whole call: the minimization already
    /// succeeded and its objective/best parameters remain valid, so
    /// discarding them for a storage failure would lose a good result;
    /// instead the call succeeds with `persistedRun` null and a
    /// `persistError` naming the store error (see below).
    ///
    /// On success (including total objective failure, the CLI's exit-0
    /// structured-partial choice) the structured result has the
    /// CLI-identical keys
    /// `{schematic,measure,target,parameters,objective,iterations,converged,history,historyLength}`:
    /// `parameters` are the best accepted values denormalized back to
    /// absolute base units, `objective` is their squared error or `null`
    /// when the objective errored before any value was accepted (with
    /// `converged` false), `history` shows at most the first
    /// [`MAX_EXPERIMENT_OPTIMIZE_HISTORY`] accepted objective values
    /// (the initial value, then one per accepted step), and
    /// `historyLength` is the exact history length. Only when `persist`
    /// is true the result gains `persistedRun` (the stored run id, or
    /// `null`) immediately after `historyLength` — mirroring
    /// `experiment.corners`, where `persistedRuns` follows `failed`, the
    /// last legacy key; JSON consumers do not depend on key order, but
    /// this gateway's tests pin this placement. `persistError` (a string
    /// naming the persistence error) appears after `persistedRun`, and
    /// only in the one case where the objective was finite but the
    /// persisted re-run failed; a null objective reports
    /// `persistedRun` null with no `persistError` and nothing stored.
    /// Absent or false, both keys are absent and the output is
    /// byte-identical to the legacy shape. History recording is
    /// unchanged by `persist` (it still records only the experiment
    /// summary, never the persisted run id — mirroring the documented
    /// `experiment.corners` choice). The history `inputHash` descriptor
    /// is the shared store's legacy optimize descriptor byte-for-byte
    /// when `temperatureCelsius` is absent; when present,
    /// `,"temperatureCelsius":<value>` is appended last (see
    /// [`with_optional_temperature_celsius`]). A non-default
    /// `modelPackage` appends `,"modelPackage":"<name>"` last, after
    /// the temperature field when present (see
    /// [`with_optional_model_package`]); absent/explicit
    /// `open_demo_level1` leaves the descriptor byte-identical. A
    /// present supply pair appends
    /// `,"supplySource":"<name>","supplyVolts":<value>` after
    /// the model-package field when present (see
    /// [`with_optional_supply_descriptor`]); absent leaves the
    /// descriptor byte-identical. A present driven PSS pair appends
    /// `,"pssPeriod":<value>,"pssTimeStep":<value>` last, after the
    /// supply fields when present (see [`with_optional_pss_descriptor`]);
    /// a present autonomous pair appends
    /// `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` last
    /// instead (the pairs are mutually exclusive); absent leaves the
    /// descriptor byte-identical.
    pub(crate) fn experiment_optimize_tool(&self, id: &str, arguments: &JsonValue) -> String {
        self.experiment_optimize_tool_with_setup(id, arguments, None)
    }

    pub(crate) fn experiment_optimize_tool_with_setup(
        &self,
        id: &str,
        arguments: &JsonValue,
        setup: Option<&str>,
    ) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let measure = match required_string(arguments, "measure") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let target = match required_number(arguments, "target") {
            Ok(target) => target,
            Err(message) => return error_response(id, -32602, &message),
        };
        let parameters = match experiment_optimize_parameters(arguments) {
            Ok(parameters) => parameters,
            Err(message) => return error_response(id, -32602, &message),
        };
        let defaults = icstudio_experiment::OptimizeOptions::default();
        let max_iterations =
            match optional_usize(arguments, "maxIterations", defaults.max_iterations) {
                Ok(value) => value,
                Err(message) => return error_response(id, -32602, &message),
            };
        let tolerance = match optional_number(arguments, "tolerance", defaults.tolerance) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional temperature: degrees Celsius converted to kelvin,
        // validated exactly like `simulate`'s `temperatureCelsius`
        // (`-32602` naming the argument, before the active-project check).
        // Absent keeps a `None` measure temperature, so the legacy output,
        // run identity, and history descriptor are byte-identical.
        let temperature = match optional_temperature_celsius_k(arguments) {
            Ok(temperature) => temperature,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (temperature_celsius_argument, temperature_k) = match temperature {
            Some((celsius, kelvin)) => (Some(celsius), Some(kelvin)),
            None => (None, None),
        };
        // Optional model package, validated exactly like `simulate`'s
        // `modelPackage` (`-32602` naming the argument, before the
        // active-project check). Absent/explicit `open_demo_level1`
        // resolves the same models as the legacy pinned default, so
        // output, run identity, and history descriptor stay
        // byte-identical; a non-default package composes with the
        // temperature threaded above.
        let model_package_name = match optional_model_package(arguments) {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired supply override, validated before the
        // active-project check: exactly one present names the missing
        // partner, and a present pair must be a non-empty source name
        // plus a finite voltage of any sign (see `optional_supply`).
        let supply = match optional_supply(arguments) {
            Ok(supply) => supply,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired PSS parameters, validated before the
        // active-project check: the driven `pssPeriod`/`pssTimeStep`
        // pair and the mutually exclusive autonomous
        // `pssAutoPeriod`/`pssAutoTimeStep` pair; exactly one present
        // in a pair names the missing partner, both pairs present is
        // the mutual-exclusion refusal, and present values must be
        // finite positive numbers of seconds (the autonomous pair's
        // derived step count too; see `optional_experiment_pss`).
        // Absent keeps the legacy operating-point measure
        // byte-identically; present, every measure/persist evaluation
        // runs the selected periodic/DC analysis and the measure is
        // the endpoint (tau = T, or the final DC sweep sample) node
        // voltage (see
        // `experiment_analysis`/`experiment_measure_voltage`).
        let pss = match optional_experiment_pss(arguments) {
            Ok(pss) => pss,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = experiment_analysis(pss.clone(), &measure);
        // Optional structural DevicePackage selection, validated
        // exactly like `simulate`'s `devicePackage`/`pdkRegistry`
        // (`-32602` naming the argument, before the active-project
        // check; see `optional_structural_device_package`). Absent
        // keeps the shared default scaffold byte-identically; the
        // selected package is resolved once below, before measuring.
        let (device_package_arg, pdk_registry_arg) =
            match optional_structural_device_package(arguments) {
                Ok(selection) => selection,
                Err(message) => return error_response(id, -32602, &message),
            };
        if schematic_name.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.optimize requires a non-empty 'schematic' value",
            );
        }
        if measure.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.optimize requires a non-empty 'measure' value",
            );
        }
        if !target.is_finite() {
            return error_response(
                id,
                -32602,
                &format!("experiment.optimize 'target' must be a finite number; got {target}"),
            );
        }
        if max_iterations == 0 {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.optimize 'maxIterations' must be a positive integer; \
                     got {max_iterations}"
                ),
            );
        }
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.optimize 'tolerance' must be a positive finite number; \
                     got {tolerance}"
                ),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The existing named error for a missing schematic, before the
        // declared-parameter check and any simulation.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&schematic_name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{schematic_name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let stored = match SchematicStore::open(active, &schematic_name) {
            Ok(stored) => stored,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let ExperimentOptimizeParameters {
            normalized: initial,
            actual_bounds,
            descriptor_specs,
        } = parameters;
        // Canonical descriptor for the history `inputHash`: the
        // parameter specs (sorted by the shared builder) plus the
        // target and tuning values actually run.
        let descriptor = with_optional_pss_descriptor(
            with_optional_supply_descriptor(
                with_optional_model_package(
                    with_optional_temperature_celsius(
                        experiment_history_optimize_descriptor(
                            &schematic_name,
                            &measure,
                            target,
                            &descriptor_specs,
                            max_iterations,
                            tolerance,
                        ),
                        temperature_celsius_argument,
                    ),
                    &model_package_name,
                ),
                supply.as_ref(),
            ),
            pss.as_ref(),
        );
        let declared: Vec<String> = stored.parameters().keys().cloned().collect();
        for name in actual_bounds.keys() {
            if !stored.parameters().contains_key(name) {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "experiment.optimize parameter '{name}' is not declared on schematic \
                         '{schematic_name}'; declared parameters: {}",
                        bounded_names(&declared)
                    ),
                );
            }
        }
        let Some(models) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        // The selected structural package, resolved once per call
        // (see `resolve_selected_structural_device_package`): the
        // default scaffold absent both arguments, the named scaffold
        // for `devicePackage` alone, or the registry pack for the
        // pair. Registry failures are `-32001` with the pack crate's
        // wording, before any measure run.
        let devices = match resolve_selected_structural_device_package(
            active,
            &device_package_arg,
            &pdk_registry_arg,
        ) {
            Ok(devices) => devices,
            Err(message) => return error_response(id, -32001, &message),
        };
        let base_library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // The measure: override every optimized parameter on an
        // in-memory copy, flatten over the project library with the
        // named schematic replaced by its overridden copy, run one
        // operating point (Moderate accuracy, dense solver), read the
        // measure node's voltage, and square its error against the
        // target. It returns the objective beside the persisted run id
        // when this call persisted (`None` without persistence, exactly
        // the flag the caller passes). Minimization only ever calls it
        // with `persist_run=false` (evaluations never persist, see the
        // method docs); the single persisted re-run of the best
        // parameters after minimization calls it with `true`. A missing
        // or non-finite node is an `Err`, so `minimize` stops the run
        // keeping the accepted state, exactly as the library documents.
        let measure_candidate = |candidate: &icstudio_experiment::Parameters,
                                 persist_run: bool|
         -> Result<(f64, Option<String>), String> {
            // Both the objective evaluations (`persist_run=false`) and
            // the single persisted re-run (`persist_run=true`) thread
            // this call's supply pair below.
            // The minimizer works in normalized unit-box coordinates
            // (see the method docs): denormalize each coordinate
            // back to the parameter's absolute base units, whose `{}`
            // Display text is the override string (no suffix scaling).
            let overrides: BTreeMap<String, String> = candidate
                .values
                .iter()
                .map(|(name, u)| {
                    let (low, high) = actual_bounds[name];
                    let actual = low + u * (high - low);
                    (name.clone(), format!("{actual}"))
                })
                .collect();
            let top = stored
                .with_overridden_parameters(&overrides)
                .map_err(|error| error.to_string())?;
            let mut library = base_library.clone();
            library.insert(top.name().to_string(), top.clone());
            let flattened = netlist_with_package(&top, &library, Some(&devices))
                .map_err(|error| error.to_string())?;
            let top_circuit = flattened
                .circuits()
                .get(flattened.top())
                .ok_or_else(|| "netlist top circuit is missing".to_string())?;
            // The caller's supply name addresses a schematic
            // instance; resolve it to the flattened bound element
            // name the spice entry point matches on (see
            // `resolve_bound_supply_source`). Unmatched names pass
            // through verbatim so spice's named refusal surfaces; an
            // ambiguous name is the shared named resolution error
            // (promoted to `-32001` by this arm).
            let bound_supply_source: Option<String> = match supply.as_ref() {
                Some((source, _)) => Some(resolve_bound_supply_source(
                    top_circuit.instances().keys(),
                    source,
                )?),
                None => None,
            };
            // A DC quad's caller-named source resolves to the
            // flattened bound element name per evaluation (see
            // `bound_experiment_analysis`); any other analysis is
            // unchanged.
            let analysis = bound_experiment_analysis(&analysis, top_circuit.instances().keys())?;
            for instance in top_circuit.instances().values() {
                if instance.kind != DeviceKind::Mosfet {
                    continue;
                }
                if mosfet_model(&devices, &instance.model_or_value).is_none() {
                    return Err(format!(
                        "unknown MOSFET model '{}' in package '{}'",
                        instance.model_or_value,
                        devices.name()
                    ));
                }
                if models.device(&instance.model_or_value).is_none() {
                    return Err(format!(
                        "unknown MOSFET model '{}' in model package '{}'",
                        instance.model_or_value, models.name
                    ));
                }
            }
            let run_summary = run_netlist_simulation_with_supply_verilog_a_and_device_package(
                active,
                &flattened,
                &schematic_name,
                &models,
                &analysis,
                AccuracyMode::Moderate,
                persist_run,
                SolverKind::Dense,
                false,
                temperature_k,
                bound_supply_source.as_deref(),
                supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                &BTreeMap::new(),
                Some(&devices),
            )
            .map_err(|error| error.message().to_string())?;
            let voltage =
                experiment_measure_voltage(&run_summary, &measure, &schematic_name, pss.as_ref())?;
            let error = voltage - target;
            // Only the post-minimization re-run passes `persist_run=true`;
            // minimization evaluations return no run id here. A persisted
            // run that produced no id is a persistence failure, exactly as
            // in `experiment_corners_tool`.
            let persisted_run_id = if persist_run {
                Some(
                    run_summary
                        .persisted_run()
                        .ok_or_else(|| "simulation produced no persisted run".to_string())?
                        .to_string(),
                )
            } else {
                None
            };
            Ok((error * error, persisted_run_id))
        };
        // The objective seen by the minimizer: the identical measure with
        // persistence always off, so no evaluation ever stores a run.
        let objective = |candidate: &icstudio_experiment::Parameters| {
            measure_candidate(candidate, false).map(|(value, _)| value)
        };
        // `initial` is the normalized unit-box vector built by the
        // parser; the library minimizes over it unchanged.
        let result = icstudio_experiment::minimize(
            objective,
            initial,
            icstudio_experiment::OptimizeOptions {
                max_iterations,
                tolerance,
                // `step_scale` stays at the library default; see the
                // method docs above.
                step_scale: defaults.step_scale,
            },
        );
        // An ambiguous typed source name is a request-level
        // resolution refusal, not an optimization outcome: when
        // the run failed (`NaN` objective), re-probe the measure
        // once -- an ambiguous name fails at resolution before any
        // simulation, so the probe costs a flatten only -- and
        // promote that one error to the tool-level `-32001` (see
        // `experiment.corners`). Every other failure keeps the
        // structured `NaN` outcome below.
        if !result.objective.is_finite()
            && let Err(error) = measure_candidate(&result.parameters, false)
            && is_ambiguous_source_error(&error)
        {
            return error_response(id, -32001, &error);
        }
        // A failed run reports a `NaN` objective and still succeeds as a
        // structured result (see the method docs): the JSON carries the
        // outcome.
        //
        // With `persist=true`, re-run the identical operating point once
        // with the best (already normalized, so denormalizing inside the
        // measure reproduces the best absolute parameters) vector and
        // persistence on — the corners/montecarlo measure-first pattern:
        // evaluations above never persisted, and only this successful
        // finite-objective re-run stores a run. A null objective stores
        // nothing and reports `persistedRun` null with no `persistError`.
        // A re-run failure after a finite objective still succeeds (see
        // the method docs for why): `persistedRun` null plus a
        // `persistError` naming the store error, with the objective and
        // best parameters still reported.
        let persisted = if persist {
            if result.objective.is_finite() {
                match measure_candidate(&result.parameters, true) {
                    Ok((_, Some(run_id))) => Some(ExperimentOptimizePersisted {
                        run_id: Some(run_id),
                        persist_error: None,
                    }),
                    Ok((_, None)) => Some(ExperimentOptimizePersisted {
                        run_id: None,
                        persist_error: Some("simulation produced no persisted run".to_string()),
                    }),
                    Err(error) => Some(ExperimentOptimizePersisted {
                        run_id: None,
                        persist_error: Some(error),
                    }),
                }
            } else {
                Some(ExperimentOptimizePersisted {
                    run_id: None,
                    persist_error: None,
                })
            }
        } else {
            None
        };
        let body = experiment_optimize_json(
            &schematic_name,
            &measure,
            target,
            &result,
            &actual_bounds,
            persisted.as_ref(),
        );
        // Record exactly one history line after the structured result
        // (including the null-objective one), mirroring the CLI; silent
        // best-effort on failure (see `record_experiment_history`). The
        // payload is unchanged by `persist` (never the persisted run id,
        // mirroring `experiment_corners_tool`).
        let objective_json = if result.objective.is_finite() {
            experiment_corner_number(result.objective)
        } else {
            "null".to_string()
        };
        record_experiment_history(
            active,
            ExperimentHistoryRecord {
                kind: "optimize".to_string(),
                schematic: schematic_name.clone(),
                measure: measure.clone(),
                setup: setup.map(str::to_string),
                summary: history_summary(&format!(
                    "{{\"objective\":{objective_json},\"iterations\":{},\"converged\":{}}}",
                    result.iterations, result.converged
                )),
                input_hash: experiment_history_input_hash(&descriptor),
            },
        );
        tool_result(id, &body)
    }

    /// `experiment.sensitivity`: relative sensitivities of the
    /// operating-point voltage of a measure node with respect to declared
    /// schematic parameters, at their declared nominal values, mirroring
    /// the CLI `experiment sensitivity` command.
    ///
    /// Argument discipline (all `-32602`, checked before the active-project
    /// check, as in `experiment.corners`): `schematic` and `measure` are
    /// required non-empty strings, `parameters` is a required array of 1 to
    /// [`MAX_EXPERIMENT_SENSITIVITY_PARAMETERS`] non-empty strings with no
    /// duplicates, `stepScale` is an optional positive finite number
    /// (default 1.0), `persist` is an optional boolean (default
    /// `false`; a wrong-typed value is a `-32602`), and
    /// `temperatureCelsius` is an optional number in degrees Celsius
    /// converted to kelvin (+273.15) exactly as
    /// `simulate`/`experiment.corners` convert it
    /// ([`optional_temperature_celsius_k`]): a present value (including
    /// `null`) must be finite and convert to a positive kelvin
    /// temperature, otherwise `-32602` naming `temperatureCelsius`,
    /// before the active-project check. `modelPackage` is an optional
    /// string naming `open_demo_level1` (the default) or
    /// `open_demo_bsim4`, validated exactly like `simulate`'s
    /// `modelPackage` ([`optional_model_package`]): a wrong-typed or
    /// unknown value is `-32602` naming `modelPackage` (unknown
    /// echoing the expected set), before the active-project check.
    /// `supplySource`/`supplyVolts` are a paired optional
    /// explicit named-voltage-source DC override
    /// ([`optional_supply`]): exactly one present is `-32602` naming
    /// the missing partner (checked before the active-project check,
    /// and before either value is inspected, mirroring the project
    /// validator), `supplySource` must be a non-empty string, and
    /// `supplyVolts` must be a finite number of any sign (including
    /// 0 and negatives); a wrong-typed, empty, or non-finite value
    /// is `-32602` naming the offending argument.
    /// `pssPeriod`/`pssTimeStep` (driven) and
    /// `pssAutoPeriod`/`pssAutoTimeStep` (autonomous) and
    /// `hbPeriod`/`hbHarmonics` (harmonic balance) are paired
    /// optional periodic specifications ([`optional_experiment_pss`]):
    /// exactly one present in a pair is `-32602` naming the missing
    /// partner (checked before the active-project check, and before
    /// either value is inspected, mirroring the supply pair), each
    /// value must be a finite positive number of seconds (a
    /// wrong-typed, non-finite, or non-positive value is `-32602`
    /// naming the field, mirroring `simulate`'s PSS validation), the
    /// autonomous pair's derived `round(period/timeStep)` step count
    /// must come from a raw ratio of at least 2 and fit in `u32`
    /// (`-32602` naming both fields and echoing both values), and
    /// both PSS pairs together are `-32602` mutually exclusive naming
    /// both pairs, either PSS pair together with any HB key is
    /// `-32602` mutually exclusive naming the PSS and HB pairs, and
    /// the HB pair's `hbHarmonics` must be an integer in 1..=10
    /// (`-32602` naming `hbHarmonics`), any PSS/HB key together with
    /// any DC key is `-32602` mutually exclusive naming both pairs
    /// (driven wording first), the DC quad is all-or-none naming the
    /// first present and first missing key, `dcStart`/`dcStop` are
    /// finite signed numbers, and `dcStep` is finite and positive
    /// with `dcStop >= dcStart` and at most 10000 sweep points, any
    /// PSS/HB/DC key together with any Tran key is `-32602` mutually
    /// exclusive naming both modes (driven wording first), the Tran
    /// pair is paired (exactly one present refused naming the missing
    /// partner), `tranStop`/`tranStep` are finite positive numbers of
    /// seconds, and the step count `round(tranStop/tranStep)` is in
    /// the core transient range 1 to 10000000, any PSS/HB/DC/Tran
    /// key together with `acFreq` is `-32602` mutually exclusive
    /// naming both modes (driven wording first), and `acFreq` is a
    /// finite positive number of hertz. Any
    /// PSS/HB/DC/Tran/AC key together with `noiseFreq` is likewise
    /// `-32602` mutually exclusive naming both modes (driven wording
    /// first), and `noiseFreq` is a finite positive number of hertz.
    /// Any PSS/HB/DC/Tran/AC/Noise key together with any PAC key
    /// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`,
    /// or `pacInputSource` alone) is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the five
    /// required PAC keys are all-or-none (any one present without all
    /// five -- `pacInputSource` alone counts as present -- is refused
    /// naming the first present and first missing key),
    /// `pacPeriod`/`pacStartFrequency`/`pacStopFrequency` are finite
    /// positive numbers, `pacHarmonics` is an integer in 1..=10,
    /// `pacPoints` is an integer in 1..=64, the optional
    /// `pacInputSource` must be a string (absent, empty, or
    /// whitespace-only selects the core default first independent
    /// source), and `pacStopFrequency` must be at least
    /// `pacStartFrequency`. Any PSS/HB/DC/Tran/AC/Noise/PAC key
    /// together with any PXF key is likewise `-32602` mutually
    /// exclusive naming both modes (driven wording first); the six
    /// PXF keys are all-or-none (any one present without all six is
    /// refused naming the first present and first missing key),
    /// `pxfPeriod`/`pxfStartFrequency`/`pxfStopFrequency` are finite
    /// positive numbers, `pxfHarmonics` is an integer in 1..=10,
    /// `pxfInputSources` is an array of 1 to 8 distinct non-blank
    /// source-name strings (duplicates and over-cap lists refused
    /// by name, mirroring the project validator), `pxfPoints` is an
    /// integer in 1..=64, `pxfStopFrequency` must be at least
    /// `pxfStartFrequency`, and no swept input frequency may cross
    /// DC at a sideband (the validator's pure-value DC-crossing
    /// mirror); the graded work cap and probe existence remain
    /// core-at-run refusals. Any PSS/HB/DC/Tran/AC/Noise/PAC/PXF
    /// key together with any PNoise key is likewise `-32602`
    /// mutually exclusive naming both modes (driven wording
    /// first, PXF wording last); the three PNoise keys are
    /// all-or-none (any one present without all three is refused
    /// naming the first present and first missing key),
    /// `pnoisePeriod`/`pnoiseFreq` are finite positive numbers,
    /// `pnoiseHarmonics` is an integer in 1..=10, and the single
    /// output frequency may not cross DC at a sideband (the
    /// validator's pure-value DC-crossing mirror); the optional
    /// referral pair (`pnoiseInputSource` a non-blank string --
    /// blank refused, no default probe -- and
    /// `pnoiseConversionSideband` a signed integer in -10..=10
    /// with `|κ| <= pnoiseHarmonics`, a nonzero sideband without a
    /// probe refused naming both while an explicit `0` without a
    /// probe stays valid referral-off, and with a probe the
    /// derived `f_in` positive and clear of DC crossings on the
    /// derived axis, all validator pure-value mirrors); the graded
    /// work cap, probe existence, and zero gain remain core-at-run
    /// refusals.
    /// Present, every measure/persist evaluation runs the
    /// selected periodic analysis ([`experiment_analysis`]) with
    /// temperature, supply, Verilog-A, and package composition
    /// unchanged, and the measure is the endpoint (tau = T; the solved
    /// period for autonomous PSS) node voltage via
    /// [`pss_endpoint_node_voltage`], for HB
    /// [`hb_endpoint_node_voltage`], for DC
    /// [`dc_endpoint_node_voltage`] (the final sweep sample), or for
    /// Tran [`tran_endpoint_node_voltage`] (the final time sample), or
    /// for AC [`ac_node_magnitude`] (the node voltage magnitude at
    /// `acFreq`), for Noise [`noise_node_density`] (the
    /// output-referred noise density in V/sqrt(Hz) at `noiseFreq`), or
    /// for PAC [`pac_k0_node_magnitude`] (the `k = 0` sideband
    /// magnitude at `pacStartFrequency`, the first input frequency),
    /// or for PXF [`pxf_first_k0_node_magnitude`] (the first probe's
    /// `k = 0` sideband magnitude at `pxfStartFrequency`, the first
    /// input frequency), or for PNoise [`pnoise_node_density`]
    /// (the periodic noise density in V/sqrt(Hz) at `pnoiseFreq`),
    /// or for PNoise with referral [`pnoise_referred_density`]
    /// (the pair-referred density in probe-referred units --
    /// V/sqrt(Hz) for a voltage probe, A/sqrt(Hz) for a current
    /// probe -- at `pnoiseFreq`)
    /// ([`experiment_measure_voltage`]),
    /// with failures routed through this arm's existing failure shapes.
    /// Absent (all three pairs, the DC quad, the Tran pair,
    /// `acFreq`, `noiseFreq`, the PAC group, the PXF group, and
    /// the PNoise group),
    /// every run is the
    /// legacy operating
    /// point byte-identically.
    /// `devicePackage`/`pdkRegistry` are the optional structural
    /// selection, validated exactly like `simulate`'s (see
    /// [`optional_structural_device_package`]): a scaffold name
    /// alone, or a pack name with a project-relative `pdkRegistry`
    /// (`pdkRegistry` without `devicePackage` is `-32602` naming the
    /// missing partner; a missing/unreadable registry or unknown
    /// pack is `-32001` after the active-project check, with the
    /// pack wording verbatim). The selected package validates every
    /// measure/persist evaluation and is validation-only (no run
    /// identity or history-descriptor change), so absent and an
    /// explicit default scaffold are byte-identical legacy.
    /// With no active project
    /// the tool reports `-32003`. An
    /// unknown schematic is a named `-32001` (`unknown schematic '<name>';
    /// available: ...`, the CLI `open_stored_schematic` wording) before any
    /// simulation, and an undeclared parameter is a `-32602` naming the
    /// parameter, the schematic, and the declared parameters, as the CLI
    /// does. A declared value that does not parse as a SPICE literal is a
    /// named `-32001` naming the parameter and its string, before any
    /// simulation.
    ///
    /// Execution mirrors the CLI exactly: the nominal output is measured
    /// with no overrides, then each parameter's gradient is the central
    /// finite difference `(f(x+h) - f(x-h)) / (2h)` with
    /// `h = stepScale * 1e-6 * (1 + |x|)`, perturbed values formatted with
    /// `Display` in absolute base units and passed verbatim as override
    /// strings. Every evaluation takes an in-memory copy via
    /// [`Schematic::with_overridden_parameters`], flattened over the
    /// project library with the named schematic replaced by its overridden
    /// copy, MOSFET model checks against the selected structural device package and the
    /// selected model package, operating point via
    /// `run_netlist_simulation_with_supply_verilog_a_and_device_package`
    /// at [`AccuracyMode::Moderate`] with the dense solver and this
    /// call's temperature (`Some(kelvin)` when `temperatureCelsius` is
    /// present, `None` when absent -- `None` is exactly the legacy
    /// `run_netlist_simulation_with_solver` behaviour and run identity,
    /// byte-identical output included) and this call's supply pair
    /// (the supplied name addresses a schematic instance and is resolved
    /// to its flattened bound name before the call, see
    /// [`resolve_bound_supply_source`], with unmatched names passed
    /// through so the spice refusal surfaces as-is and an ambiguous
    /// name refused by name at the tool level (`-32001`, the shared
    /// resolution error); `None`/0.0 when
    /// absent -- exactly the legacy behaviour and run identity), and
    /// node-voltage extraction. A present supply pair overrides the
    /// named voltage source's DC value in every evaluation (nominal,
    /// perturbed, and the persisted nominal re-run); an unknown,
    /// non-voltage-source, or waveform source surfaces the spice
    /// refusal as-is in the nominal evaluation, failing the whole call
    /// named `-32001` with nothing persisted. A present temperature is electrically
    /// real only for models that consume one (BSIM4-subset cards,
    /// Verilog-A); with the default `open_demo_level1` model package,
    /// whose card has no temperature coefficient, a present temperature
    /// changes the history descriptor (below) and the persisted run
    /// identity, but not Level-1 measured values, while the optional
    /// `modelPackage` argument selects `open_demo_bsim4`, for which
    /// both the package and the temperature are electrically real
    /// (absent/explicit level1 is byte-identical legacy). The
    /// stored schematic is never modified.
    /// Any evaluation failure (nominal or perturbed), a non-finite
    /// perturbed value or step, or a non-finite gradient fails the WHOLE
    /// call with a named `-32001`: there are deliberately no partial
    /// sensitivities.
    ///
    /// # Persistence (`persist`)
    ///
    /// The nominal and perturbed evaluations never persist, exactly as
    /// in `experiment.corners`/`experiment.montecarlo` (the CLI
    /// measure-first pattern): every gradient is taken from
    /// non-persisted runs only, so the perturbations store nothing.
    /// Only when `persist` is true and every gradient succeeded is the
    /// identical nominal operating point re-run exactly once with no
    /// overrides through the same entry point with `persist=true` (the
    /// `simulate --persist` path, no separate store writer here),
    /// capturing its persisted run id. Run identity is the
    /// `icstudio-spice` one (the canonical text of the flattened netlist
    /// at the nominal parameters, plus the temperature when `Some`, is
    /// hashed), so the persisted run is an
    /// ordinary result-store run under `.icstudio/results`, readable
    /// like any other run. A persisted re-run failure after successful
    /// sensitivities does NOT fail the whole call: the sensitivities
    /// already succeeded and remain valid, so discarding them for a
    /// storage failure would lose a good result; instead the call
    /// succeeds with `persistedRun` null and a `persistError` naming
    /// the store error (see below), mirroring `experiment.optimize`.
    ///
    /// On success the structured result has the CLI-identical keys
    /// `{schematic,measure,nominal,stepScale,sensitivities}`: the
    /// top-level `nominal` is the nominal output, each entry is
    /// `{parameter,value,gradient,nominal,nonFinite}` in the library's
    /// sorted parameter order, `gradient` is the central-difference
    /// `d(output)/d(parameter)`, each entry's `nominal` is that
    /// parameter's nominal value, and `value` is the relative sensitivity
    /// from [`icstudio_experiment::optimize::sensitivity`]. A non-finite
    /// `value` (a zero nominal output divides by zero in the library) is
    /// emitted as `null` with `"nonFinite":true`; a finite one as a number
    /// with `"nonFinite":false`, so no invalid JSON number is ever
    /// produced. Only when `persist` is true the result gains
    /// `persistedRun` (the stored run id, or `null`) immediately after
    /// `sensitivities`, the last legacy key — mirroring
    /// `experiment.corners`, where `persistedRuns` follows `failed`, the
    /// last legacy key; JSON consumers do not depend on key order, but
    /// this gateway's tests pin this placement. `persistError` (a string
    /// naming the persistence error) appears after `persistedRun`, and
    /// only when the persisted nominal re-run failed. Absent or false,
    /// both keys are absent and the output is byte-identical to the
    /// legacy shape. History recording is unchanged by `persist` (it
    /// still records only the nominal output, never the persisted run
    /// id — mirroring the documented `experiment.corners` choice). The
    /// history `inputHash` descriptor is the shared store's legacy
    /// sensitivity descriptor byte-for-byte when `temperatureCelsius`
    /// is absent; when present, `,"temperatureCelsius":<value>` is
    /// appended last (see [`with_optional_temperature_celsius`]). A
    /// non-default `modelPackage` appends `,"modelPackage":"<name>"`
    /// last, after the temperature field when present (see
    /// [`with_optional_model_package`]); absent/explicit
    /// `open_demo_level1` leaves the descriptor byte-identical. A
    /// present supply pair appends
    /// `,"supplySource":"<name>","supplyVolts":<value>` after
    /// the model-package field when present (see
    /// [`with_optional_supply_descriptor`]); absent leaves the
    /// descriptor byte-identical. A present driven PSS pair appends
    /// `,"pssPeriod":<value>,"pssTimeStep":<value>` last, after the
    /// supply fields when present (see [`with_optional_pss_descriptor`]);
    /// a present autonomous pair appends
    /// `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` last
    /// instead (the pairs are mutually exclusive); absent leaves the
    /// descriptor byte-identical.
    /// Numbers are rendered exactly as `experiment.corners` renders
    /// them ([`experiment_corner_number`]).
    pub(crate) fn experiment_sensitivity_tool(&self, id: &str, arguments: &JsonValue) -> String {
        self.experiment_sensitivity_tool_with_setup(id, arguments, None)
    }

    pub(crate) fn experiment_sensitivity_tool_with_setup(
        &self,
        id: &str,
        arguments: &JsonValue,
        setup: Option<&str>,
    ) -> String {
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let measure = match required_string(arguments, "measure") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let parameters = match string_array(arguments, "parameters") {
            Ok(parameters) => parameters,
            Err(message) => return error_response(id, -32602, &message),
        };
        let step_scale = match optional_number(arguments, "stepScale", 1.0) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional temperature: degrees Celsius converted to kelvin,
        // validated exactly like `simulate`'s `temperatureCelsius`
        // (`-32602` naming the argument, before the active-project check).
        // Absent keeps a `None` measure temperature, so the legacy output,
        // run identity, and history descriptor are byte-identical.
        let temperature = match optional_temperature_celsius_k(arguments) {
            Ok(temperature) => temperature,
            Err(message) => return error_response(id, -32602, &message),
        };
        let (temperature_celsius_argument, temperature_k) = match temperature {
            Some((celsius, kelvin)) => (Some(celsius), Some(kelvin)),
            None => (None, None),
        };
        // Optional model package, validated exactly like `simulate`'s
        // `modelPackage` (`-32602` naming the argument, before the
        // active-project check). Absent/explicit `open_demo_level1`
        // resolves the same models as the legacy pinned default, so
        // output, run identity, and history descriptor stay
        // byte-identical; a non-default package composes with the
        // temperature threaded above.
        let model_package_name = match optional_model_package(arguments) {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired supply override, validated before the
        // active-project check: exactly one present names the missing
        // partner, and a present pair must be a non-empty source name
        // plus a finite voltage of any sign (see `optional_supply`).
        let supply = match optional_supply(arguments) {
            Ok(supply) => supply,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Optional paired PSS parameters, validated before the
        // active-project check: the driven `pssPeriod`/`pssTimeStep`
        // pair and the mutually exclusive autonomous
        // `pssAutoPeriod`/`pssAutoTimeStep` pair; exactly one present
        // in a pair names the missing partner, both pairs present is
        // the mutual-exclusion refusal, and present values must be
        // finite positive numbers of seconds (the autonomous pair's
        // derived step count too; see `optional_experiment_pss`).
        // Absent keeps the legacy operating-point measure
        // byte-identically; present, every measure/persist evaluation
        // runs the selected periodic/DC analysis and the measure is
        // the endpoint (tau = T, or the final DC sweep sample) node
        // voltage (see
        // `experiment_analysis`/`experiment_measure_voltage`).
        let pss = match optional_experiment_pss(arguments) {
            Ok(pss) => pss,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analysis = experiment_analysis(pss.clone(), &measure);
        // Optional structural DevicePackage selection, validated
        // exactly like `simulate`'s `devicePackage`/`pdkRegistry`
        // (`-32602` naming the argument, before the active-project
        // check; see `optional_structural_device_package`). Absent
        // keeps the shared default scaffold byte-identically; the
        // selected package is resolved once below, before measuring.
        let (device_package_arg, pdk_registry_arg) =
            match optional_structural_device_package(arguments) {
                Ok(selection) => selection,
                Err(message) => return error_response(id, -32602, &message),
            };
        if schematic_name.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.sensitivity requires a non-empty 'schematic' value",
            );
        }
        if measure.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.sensitivity requires a non-empty 'measure' value",
            );
        }
        if parameters.is_empty() {
            return error_response(
                id,
                -32602,
                "experiment.sensitivity 'parameters' requires at least one parameter",
            );
        }
        if parameters.iter().any(|parameter| parameter.is_empty()) {
            return error_response(
                id,
                -32602,
                "invalid 'parameters'; every parameter must be a non-empty string",
            );
        }
        if parameters.len() > MAX_EXPERIMENT_SENSITIVITY_PARAMETERS {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.sensitivity 'parameters' accepts at most \
                     {MAX_EXPERIMENT_SENSITIVITY_PARAMETERS} parameters; got {}",
                    parameters.len()
                ),
            );
        }
        let mut seen: Vec<&str> = Vec::with_capacity(parameters.len());
        for parameter in &parameters {
            if seen.contains(&parameter.as_str()) {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "duplicate 'parameters' entry '{parameter}'; \
                         each parameter may be measured only once"
                    ),
                );
            }
            seen.push(parameter.as_str());
        }
        if !step_scale.is_finite() || step_scale <= 0.0 {
            return error_response(
                id,
                -32602,
                &format!(
                    "experiment.sensitivity 'stepScale' must be a positive finite \
                     number; got {step_scale}"
                ),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // The existing named error for a missing schematic, before the
        // declared-parameter check and any simulation.
        let available = match SchematicStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        if !available.contains(&schematic_name) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown schematic '{schematic_name}'; available: {}",
                    bounded_names(&available)
                ),
            );
        }
        let stored = match SchematicStore::open(active, &schematic_name) {
            Ok(stored) => stored,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let declared: Vec<String> = stored.parameters().keys().cloned().collect();
        for parameter in &parameters {
            if !stored.parameters().contains_key(parameter) {
                return error_response(
                    id,
                    -32602,
                    &format!(
                        "experiment.sensitivity parameter '{parameter}' is not declared on \
                         schematic '{schematic_name}'; declared parameters: {}",
                        bounded_names(&declared)
                    ),
                );
            }
        }
        // Nominal values: the declared strings, parsed as SPICE literals
        // so suffixes such as `1k` scale correctly. An unparseable declared
        // value is a named error before any simulation, because there is
        // no nominal point to perturb around without silently inventing.
        let mut nominal_parameters: BTreeMap<String, f64> = BTreeMap::new();
        for parameter in &parameters {
            let declared_text = &stored.parameters()[parameter];
            let value = match parse_spice_value(declared_text) {
                Ok(value) => value,
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "experiment.sensitivity: declared parameter '{parameter}' on \
                             schematic '{schematic_name}' has unparseable nominal value \
                             '{declared_text}': {error}"
                        ),
                    );
                }
            };
            nominal_parameters.insert(parameter.clone(), value);
        }
        let Some(models) = device_model_package(&model_package_name) else {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ),
            );
        };
        // The selected structural package, resolved once per call
        // (see `resolve_selected_structural_device_package`): the
        // default scaffold absent both arguments, the named scaffold
        // for `devicePackage` alone, or the registry pack for the
        // pair. Registry failures are `-32001` with the pack crate's
        // wording, before any measure run.
        let devices = match resolve_selected_structural_device_package(
            active,
            &device_package_arg,
            &pdk_registry_arg,
        ) {
            Ok(devices) => devices,
            Err(message) => return error_response(id, -32001, &message),
        };
        let base_library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        // Measure one evaluation, mirroring the per-corner closure of
        // `experiment_corners_tool` exactly (see the CLI
        // `experiment_sensitivity_command`): the overridden copy,
        // flattened over the project library with the named schematic
        // replaced by its overridden copy, at an operating point
        // (Moderate accuracy, dense solver), with the measure node's
        // voltage read from the run summary. It returns the voltage
        // beside the persisted run id when this call persisted
        // (`None` without persistence, exactly the flag the caller
        // passes). The nominal and perturbed evaluations always pass
        // `persist_run=false` (see the method docs); only the single
        // persisted nominal re-run after every gradient succeeded
        // passes `true`.
        let measure_evaluation = |overrides: &BTreeMap<String, String>,
                                  persist_run: bool|
         -> Result<(f64, Option<String>), String> {
            // Both the nominal/perturbed evaluations
            // (`persist_run=false`) and the single persisted nominal
            // re-run (`persist_run=true`) thread this call's supply
            // pair below.
            let top = stored
                .with_overridden_parameters(overrides)
                .map_err(|error| error.to_string())?;
            let mut library = base_library.clone();
            library.insert(top.name().to_string(), top.clone());
            let flattened = netlist_with_package(&top, &library, Some(&devices))
                .map_err(|error| error.to_string())?;
            let top_circuit = flattened
                .circuits()
                .get(flattened.top())
                .ok_or_else(|| "netlist top circuit is missing".to_string())?;
            // The caller's supply name addresses a schematic
            // instance; resolve it to the flattened bound element
            // name the spice entry point matches on (see
            // `resolve_bound_supply_source`). Unmatched names pass
            // through verbatim so spice's named refusal surfaces; an
            // ambiguous name is the shared named resolution error
            // (promoted to `-32001` by this arm).
            let bound_supply_source: Option<String> = match supply.as_ref() {
                Some((source, _)) => Some(resolve_bound_supply_source(
                    top_circuit.instances().keys(),
                    source,
                )?),
                None => None,
            };
            // A DC quad's caller-named source resolves to the
            // flattened bound element name per evaluation (see
            // `bound_experiment_analysis`); any other analysis is
            // unchanged.
            let analysis = bound_experiment_analysis(&analysis, top_circuit.instances().keys())?;
            for instance in top_circuit.instances().values() {
                if instance.kind != DeviceKind::Mosfet {
                    continue;
                }
                if mosfet_model(&devices, &instance.model_or_value).is_none() {
                    return Err(format!(
                        "unknown MOSFET model '{}' in package '{}'",
                        instance.model_or_value,
                        devices.name()
                    ));
                }
                if models.device(&instance.model_or_value).is_none() {
                    return Err(format!(
                        "unknown MOSFET model '{}' in model package '{}'",
                        instance.model_or_value, models.name
                    ));
                }
            }
            let run_summary = run_netlist_simulation_with_supply_verilog_a_and_device_package(
                active,
                &flattened,
                &schematic_name,
                &models,
                &analysis,
                AccuracyMode::Moderate,
                persist_run,
                SolverKind::Dense,
                false,
                temperature_k,
                bound_supply_source.as_deref(),
                supply.as_ref().map(|(_, volts)| *volts).unwrap_or(0.0),
                &BTreeMap::new(),
                Some(&devices),
            )
            .map_err(|error| error.message().to_string())?;
            let voltage =
                experiment_measure_voltage(&run_summary, &measure, &schematic_name, pss.as_ref())?;
            // Only the post-gradient nominal re-run passes
            // `persist_run=true`; the nominal probe and the perturbed
            // evaluations return no run id here. A persisted run that
            // produced no id is a persistence failure, exactly as in
            // `experiment_corners_tool`.
            let persisted_run_id = if persist_run {
                Some(
                    run_summary
                        .persisted_run()
                        .ok_or_else(|| "simulation produced no persisted run".to_string())?
                        .to_string(),
                )
            } else {
                None
            };
            Ok((voltage, persisted_run_id))
        };
        // The nominal output first: if the measure node is missing or
        // non-finite there, the whole call fails named before any
        // perturbed evaluation is attempted.
        let nominal_output = match measure_evaluation(&BTreeMap::new(), false) {
            Ok((output, _)) => output,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "experiment.sensitivity: nominal evaluation failed for schematic \
                         '{schematic_name}' measuring '{measure}': {error}"
                    ),
                );
            }
        };
        // Central-difference gradient per parameter, in the BTreeMap's
        // sorted order. Any perturbed failure aborts the whole call (see
        // the method docs): no partial sensitivities are ever returned.
        let mut gradient: BTreeMap<String, f64> = BTreeMap::new();
        for (parameter, &nominal) in &nominal_parameters {
            let h = step_scale * 1e-6 * (1.0 + nominal.abs());
            if !h.is_finite() || h <= 0.0 {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "experiment.sensitivity: perturbation step for parameter \
                         '{parameter}' at nominal {nominal} with stepScale {step_scale} \
                         is not a positive finite number (h = {h})"
                    ),
                );
            }
            let mut perturbed_values = Vec::with_capacity(2);
            for perturbed in [nominal + h, nominal - h] {
                if !perturbed.is_finite() {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "experiment.sensitivity: perturbed value {perturbed} for \
                             parameter '{parameter}' at nominal {nominal} (h = {h}) is \
                             not finite"
                        ),
                    );
                }
                let overrides = BTreeMap::from([(parameter.clone(), format!("{perturbed}"))]);
                match measure_evaluation(&overrides, false) {
                    Ok((value, _)) => perturbed_values.push(value),
                    Err(error) => {
                        return error_response(
                            id,
                            -32001,
                            &format!(
                                "experiment.sensitivity: perturbed evaluation failed for \
                                 parameter '{parameter}' at {perturbed} (nominal \
                                 {nominal}, h = {h}) measuring '{measure}' in schematic \
                                 '{schematic_name}': {error}"
                            ),
                        );
                    }
                }
            }
            let component = (perturbed_values[0] - perturbed_values[1]) / (2.0 * h);
            if !component.is_finite() {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "experiment.sensitivity: gradient for parameter '{parameter}' at \
                         nominal {nominal} measuring '{measure}' in schematic \
                         '{schematic_name}' is non-finite ({component})"
                    ),
                );
            }
            gradient.insert(parameter.clone(), component);
        }
        let sensitivities = icstudio_experiment::optimize::sensitivity(
            &gradient,
            &nominal_parameters,
            nominal_output,
        );
        // With `persist=true`, re-run the identical nominal operating
        // point once with no overrides and persistence on — the
        // corners/montecarlo measure-first pattern: the nominal probe
        // and every perturbed evaluation above never persisted, and
        // only this post-gradient re-run stores a run (the
        // perturbations never persist). A re-run failure after
        // successful sensitivities still succeeds (see the method docs
        // for why): `persistedRun` null plus a `persistError` naming
        // the store error, with the sensitivities still reported.
        let persisted = if persist {
            match measure_evaluation(&BTreeMap::new(), true) {
                Ok((_, Some(run_id))) => Some(ExperimentSensitivityPersisted {
                    run_id: Some(run_id),
                    persist_error: None,
                }),
                Ok((_, None)) => Some(ExperimentSensitivityPersisted {
                    run_id: None,
                    persist_error: Some("simulation produced no persisted run".to_string()),
                }),
                Err(error) => Some(ExperimentSensitivityPersisted {
                    run_id: None,
                    persist_error: Some(error),
                }),
            }
        } else {
            None
        };
        let body = experiment_sensitivity_json(
            &schematic_name,
            &measure,
            nominal_output,
            step_scale,
            &ExperimentSensitivityValues {
                nominal_parameters: &nominal_parameters,
                gradient: &gradient,
                sensitivities: &sensitivities,
            },
            persisted.as_ref(),
        );
        // Record exactly one history line after the structured result.
        // Unlike the other arms there is no structured-partial success:
        // every failure above returned before this point and records
        // nothing, exactly as in the CLI. Silent best-effort on failure
        // (see `record_experiment_history`).
        record_experiment_history(
            active,
            ExperimentHistoryRecord {
                kind: "sensitivity".to_string(),
                schematic: schematic_name.clone(),
                measure: measure.clone(),
                setup: setup.map(str::to_string),
                summary: history_summary(&format!(
                    "{{\"nominal\":{}}}",
                    experiment_corner_number(nominal_output)
                )),
                input_hash: experiment_history_input_hash(&with_optional_pss_descriptor(
                    with_optional_supply_descriptor(
                        with_optional_model_package(
                            with_optional_temperature_celsius(
                                experiment_history_sensitivity_descriptor(
                                    &schematic_name,
                                    &measure,
                                    &nominal_parameters,
                                    step_scale,
                                ),
                                temperature_celsius_argument,
                            ),
                            &model_package_name,
                        ),
                        supply.as_ref(),
                    ),
                    pss.as_ref(),
                )),
            },
        );
        tool_result(id, &body)
    }

    /// `rf.sparams`: bounded two-port S-parameter summary of a stored
    /// schematic.
    pub(crate) fn rf_sparams_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let schematic = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let port1 = match port_pair(arguments, "port1") {
            Ok(port) => port,
            Err(message) => return error_response(id, -32602, &message),
        };
        let port2 = match port_pair(arguments, "port2") {
            Ok(port) => port,
            Err(message) => return error_response(id, -32602, &message),
        };
        if port1 == port2 {
            return error_response(id, -32602, "port1 and port2 must be different ports");
        }
        let z0 = match optional_number(arguments, "z0", DEFAULT_RF_Z0) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let start = match optional_number(arguments, "start", DEFAULT_RF_START) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let stop = match optional_number(arguments, "stop", DEFAULT_RF_STOP) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let points = match optional_usize(arguments, "points", DEFAULT_RF_POINTS) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !z0.is_finite() || z0 <= 0.0 {
            return error_response(id, -32602, "z0 must be a finite positive number");
        }
        if !start.is_finite() || !stop.is_finite() || start <= 0.0 || stop < start {
            return error_response(
                id,
                -32602,
                "start and stop must be finite frequencies with 0 < start <= stop",
            );
        }
        if points == 0 || points > MAX_RF_POINTS {
            return error_response(
                id,
                -32602,
                &format!("points must be between 1 and {MAX_RF_POINTS}"),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let circuit = match load_circuit(
            active,
            &schematic,
            DEFAULT_DEVICE_PACKAGE,
            DEFAULT_MODEL_PACKAGE,
        ) {
            Ok(circuit) => circuit,
            Err(error) => return error_response(id, -32001, error.message()),
        };
        let port1 = match resolve_port(&circuit, &port1, "port1") {
            Ok(port) => port,
            Err(message) => return error_response(id, -32602, &message),
        };
        let port2 = match resolve_port(&circuit, &port2, "port2") {
            Ok(port) => port,
            Err(message) => return error_response(id, -32602, &message),
        };
        match circuit.sparameters(port1, port2, z0, start, stop, points) {
            Ok(sparams) => tool_result(id, &sparams_json(&schematic, &sparams, z0, start, stop)),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    /// `fastspice.report`: bounded partitioning and accuracy report of a
    /// stored schematic's partitioned operating point.
    pub(crate) fn fastspice_report_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let schematic = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let accuracy = match optional_string(arguments, "accuracy") {
            Ok(Some(name)) => match AccuracyMode::parse(&name) {
                Some(mode) => mode,
                None => {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "unknown accuracy mode '{name}'; expected 'liberal', 'moderate', or 'conservative'"
                        ),
                    );
                }
            },
            Ok(None) => AccuracyMode::Moderate,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let circuit = match load_circuit(
            active,
            &schematic,
            DEFAULT_DEVICE_PACKAGE,
            DEFAULT_MODEL_PACKAGE,
        ) {
            Ok(circuit) => circuit,
            Err(error) => return error_response(id, -32001, error.message()),
        };
        match circuit.fastspice_operating_point_with_accuracy(accuracy) {
            Ok(outcome) => tool_result(id, &outcome.report.to_json()),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    /// `digital.simulate`: bounded four-state event summary of an inline gate
    /// netlist.
    pub(crate) fn digital_simulate_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let text = match required_string(arguments, "circuit") {
            Ok(text) => text,
            Err(message) => return error_response(id, -32602, &message),
        };
        let circuit = match DigitalCircuit::parse(&text) {
            Ok(circuit) => circuit,
            Err(error) => return error_response(id, -32602, &error.0),
        };
        let inputs = match digital_inputs(arguments) {
            Ok(inputs) => inputs,
            Err(message) => return error_response(id, -32602, &message),
        };
        for net in inputs.keys() {
            if !circuit.inputs.contains(net) {
                return error_response(id, -32602, &format!("unknown digital input net '{net}'"));
            }
        }
        let stop_time = match arguments.get("stopTime") {
            Some(_) => match optional_number(arguments, "stopTime", 0.0) {
                Ok(value) => value,
                Err(message) => return error_response(id, -32602, &message),
            },
            None => digital_default_stop(&inputs),
        };
        if !stop_time.is_finite() || stop_time < 0.0 {
            return error_response(id, -32602, "stopTime must be a finite non-negative number");
        }
        let max_events = match optional_usize(arguments, "maxEvents", DEFAULT_MAX_EVENTS) {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if max_events == 0 || max_events > MAX_EVENTS_LIMIT {
            return error_response(
                id,
                -32602,
                &format!("maxEvents must be between 1 and {MAX_EVENTS_LIMIT}"),
            );
        }
        match circuit.simulate(inputs, stop_time, max_events) {
            Ok(trace) => tool_result(id, &digital_trace_json(&circuit, stop_time, &trace)),
            Err(error) => error_response(id, -32001, &error.0),
        }
    }

    /// `waveform.import_vcd`: read and parse a bounded VCD file relative to
    /// the active project and return the same bounded summary shape as a
    /// result read (at most 16 signals, at most 256 preview points each).
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`); a missing or malformed file is an execution failure
    /// (`-32001`). With `persist` the exact result set is stored through
    /// [`ResultStore`] under `<activeProject>/.icstudio/results/<runId>/`
    /// (the bounded reader's manifest run id, currently `vcd-import`) and
    /// the summary gains a `persistedRun` member.
    pub(crate) fn waveform_import_vcd_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_vcd_path(&path) {
            return error_response(id, -32602, &message);
        }
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let file = active.join(Path::new(&path));
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(error) => {
                return error_response(id, -32001, &format!("cannot read VCD '{path}': {error}"));
            }
        };
        let results = match read_vcd(&text) {
            Ok(results) => results,
            Err(error) => {
                return error_response(id, -32001, &format!("invalid VCD '{path}': {error}"));
            }
        };
        let persisted_run = if persist {
            let run_id = results.manifest().run_id.clone();
            if !crate::results::valid_run_id(&run_id) {
                return error_response(
                    id,
                    -32001,
                    &format!("cannot persist VCD '{path}': invalid run id '{run_id}'"),
                );
            }
            let directory = crate::results::results_root(active).join(&run_id);
            match ResultStore::save(&directory, &results) {
                Ok(_) => Some(run_id),
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("cannot persist VCD '{path}': {error}"),
                    );
                }
            }
        } else {
            None
        };
        match crate::results::bounded_result_json_with_persisted(&results, persisted_run.as_deref())
        {
            Ok(body) => tool_result(id, &body),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `waveform.import_fst`: read and parse a bounded FST file relative to
    /// the active project and return the same bounded summary shape as a
    /// result read (at most 16 signals, at most 256 preview points each).
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`); a missing file (`cannot read FST '<path>': ...`) or a
    /// malformed file (`invalid FST '<path>': ...`) is an execution failure
    /// (`-32001`). With no active project the tool reports `-32003`. With
    /// `persist` the exact result set is stored through [`ResultStore`]
    /// under `<activeProject>/.icstudio/results/<runId>/` (the bounded
    /// reader's manifest run id, currently `fst-import`) and the summary
    /// gains a `persistedRun` member.
    ///
    /// The FST subset is the bounded subset documented on [`read_fst`]:
    /// big-endian TLV blocks after a mandatory header block, zlib
    /// hierarchy/geometry tables, blackout blocks framed and skipped, and
    /// `FST_BL_VCDATA` / `FST_BL_VCDATA_DYN_ALIAS2` value-change blocks
    /// (bits arrays, waves/position/time tables; each change stream raw or
    /// zlib). The header timescale exponent defines the time unit but is
    /// not applied: axis values stay in the file's timescale units,
    /// mirroring VCD. Unsupported inputs fail the whole read with a named
    /// error rather than dropping a signal: the LZ4 hierarchy blocks, the
    /// whole-file wrapper, unknown block types, and fastlz/lz4 wave packs
    /// (string variables are the documented skipped-with-metadata
    /// exception below, and sparse-array variables decode as vectors).
    /// The same bounds as VCD apply (at most 256 flattened signals and at
    /// most 1,000,000 changes/samples); values map like VCD (`0`/`1`,
    /// `x`/`z` and the other IEEE-1164 letters to NaN, a vector as its
    /// unsigned value or NaN when any bit is not `0`/`1`), and every
    /// variable is sampled over the union of bits-array begin times and
    /// all change times, holding its last value. This subset has not yet
    /// been validated against real GTKWave files.
    ///
    /// String/sparse-array truth (mirroring [`read_fst`]): string
    /// (`GEN_STRING`, 21) variables are skipped with persisted metadata
    /// (flattened name and type tag, in hierarchy encounter order) named
    /// in the bounded result's `skippedSignals` member -- the one
    /// deliberate exception to "no dropped signal", never a silent drop
    /// and never a whole-read failure. Sparse-array (`VCD_SPARRAY`, 19)
    /// variables decode with vector wire semantics matching GTKWave
    /// `fst2vcd`; type tag not preserved (unit is `logic`) -- NOT
    /// sparse-array semantics. True sparse-array element/index semantics
    /// are not claimed and not decoded. Real-valued variable types decode
    /// as reals (see [`read_fst`]).
    pub(crate) fn waveform_import_fst_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_fst_path(&path) {
            return error_response(id, -32602, &message);
        }
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let file = active.join(Path::new(&path));
        let bytes = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) => {
                return error_response(id, -32001, &format!("cannot read FST '{path}': {error}"));
            }
        };
        let results = match read_fst(&bytes) {
            Ok(results) => results,
            Err(error) => {
                return error_response(id, -32001, &format!("invalid FST '{path}': {error}"));
            }
        };
        let persisted_run = if persist {
            let run_id = results.manifest().run_id.clone();
            if !crate::results::valid_run_id(&run_id) {
                return error_response(
                    id,
                    -32001,
                    &format!("cannot persist FST '{path}': invalid run id '{run_id}'"),
                );
            }
            let directory = crate::results::results_root(active).join(&run_id);
            match ResultStore::save(&directory, &results) {
                Ok(_) => Some(run_id),
                Err(error) => {
                    return error_response(
                        id,
                        -32001,
                        &format!("cannot persist FST '{path}': {error}"),
                    );
                }
            }
        } else {
            None
        };
        match crate::results::bounded_result_json_with_persisted(&results, persisted_run.as_deref())
        {
            Ok(body) => tool_result(id, &body),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `waveform.export_vcd`: digitize one persisted result run to a one-bit
    /// VCD file at a project-relative output path.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `runId`/`output`/`threshold`
    /// fields. A run id that names no stored run, or a stored result that
    /// fails to decode, is an execution failure (`-32001`), as is a failed
    /// write. With no active project the tool reports `-32003`. Samples
    /// digitize through [`float_signals_to_vcd_trace`]: `1` at or above the
    /// threshold (the caller's, or each signal's finite min/max midpoint by
    /// default), `0` below, `x` for NaN, with axis values as VCD timescale
    /// units. The structured result is
    /// `{output, signals, samples, bytes, thresholdUsed}`, where
    /// `thresholdUsed` is the caller's threshold or `null` when the
    /// per-signal default applied. Nothing is persisted to the result store.
    pub(crate) fn waveform_export_vcd_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let run_id = match required_string(arguments, "runId") {
            Ok(run_id) => run_id,
            Err(message) => return error_response(id, -32602, &message),
        };
        let output = match required_string(arguments, "output") {
            Ok(output) => output,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_output_path(&output) {
            return error_response(id, -32602, &message);
        }
        let threshold = match optional_threshold(arguments) {
            Ok(threshold) => threshold,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        if !crate::results::valid_run_id(&run_id) {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let directory = crate::results::results_root(active).join(&run_id);
        if !directory.join(ResultStore::MANIFEST).is_file() {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let results = match ResultStore::open(&directory) {
            Ok(results) => results,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let text = write_vcd(&float_signals_to_vcd_trace(&results, threshold));
        let destination = active.join(Path::new(&output));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(id, -32001, &format!("cannot write VCD '{output}': {error}"));
        }
        if let Err(error) = std::fs::write(&destination, &text) {
            return error_response(id, -32001, &format!("cannot write VCD '{output}': {error}"));
        }
        let samples: usize = results
            .signals()
            .values()
            .map(|signal| signal.values.len())
            .sum();
        let threshold_used = match threshold {
            Some(value) => format!("{value}"),
            None => "null".to_string(),
        };
        tool_result(
            id,
            &format!(
                "{{\"output\":{},\"signals\":{},\"samples\":{},\"bytes\":{},\"thresholdUsed\":{}}}",
                json_string(&output),
                results.signals().len(),
                samples,
                text.len(),
                threshold_used
            ),
        )
    }

    /// `waveform.export_fst`: export one persisted result run to a
    /// bounded-subset FST file at a project-relative output path,
    /// mirroring the CLI `results export --format fst` route, either
    /// threshold-digital (the default) or analog (direct `write_fst`).
    ///
    /// Arguments mirror `waveform.export_vcd` (`runId`, `output`,
    /// optional `threshold`) plus the optional boolean `analog`
    /// (default `false` via [`optional_bool`]): absolute paths and any
    /// `..` component are invalid parameters (`-32602`), as are missing
    /// or mistyped fields, including a wrong-typed `analog`; all of
    /// these `-32602` argument checks, including the
    /// `analog`+`threshold` combination check below, run before the
    /// active-project check (`-32003`) and before any stored-run lookup
    /// (`-32001`). A run id that names no stored run, or a stored result
    /// that fails to decode, is an execution failure (`-32001`). With no
    /// active project the tool reports `-32003`.
    ///
    /// Threshold-digital route (`analog` absent or `false`, byte-identical
    /// to the legacy behaviour): samples digitize through
    /// [`float_signals_to_vcd_trace`] exactly as the VCD export does:
    /// `1` at or above the threshold (the caller's, or each signal's
    /// finite min/max midpoint by default), `0` below, `x` for NaN, with
    /// axis values as VCD timescale units. The digitized trace is then
    /// re-materialized via `write_vcd` + `read_vcd` (so the FST signals
    /// are exactly the signals a VCD export of the same run and
    /// threshold imports as, `top.` prefix and `logic` unit included)
    /// and serialized with `write_fst`, whose bound therefore applies:
    /// at most 256 signals sharing one strictly increasing, finite,
    /// non-negative, integer-valued axis, with scalar 0.0/1.0/NaN values
    /// and non-empty dot-component names; anything outside it (for
    /// example a fractional axis) is refused.
    ///
    /// Analog route (`analog: true`): the stored result set is passed
    /// to `write_fst` DIRECTLY — no digitization, no
    /// `float_signals_to_vcd_trace`/`write_vcd`/`read_vcd` round trip —
    /// so stored values are classified scalar/vector/real per signal by
    /// the writer (fractional and negative values ride as reals) and
    /// signal names are the stored ones. `threshold` is rejected in
    /// combination with `analog: true` (`-32602` naming the combination;
    /// a silent ignore would misreport the export). Writer validation
    /// failures (a fractional/non-integer or otherwise out-of-subset
    /// axis, more than 256 signals, an empty axis, differing axes, bad
    /// signal names) are execution failures (`-32001`,
    /// `cannot export run '<runId>' as fst: ...`, the same prefix as the
    /// digital route).
    ///
    /// On both routes the FST bytes are fully serialized BEFORE parent
    /// directories are created or the output is opened, so a refused
    /// export (`-32001`) writes nothing (no parent directories are
    /// created either) and leaves any existing destination untouched.
    /// On success parent directories are created and an existing
    /// destination is truncated and replaced via `std::fs::write`.
    ///
    /// The structured result is
    /// `{output, format, signals, samples, bytes, thresholdUsed}` on
    /// both routes (same keys, so consumers keep one shape): the CLI
    /// `results export --format fst` summary fields (`{output, format,
    /// signals, samples, bytes}`, with `samples` the total stored
    /// sample count across signals) adapted with
    /// `waveform.export_vcd`'s `thresholdUsed` member. Decision for the
    /// analog route: `format` is `"fst-analog"` (versus `"fst"` for the
    /// threshold-digital route) and `thresholdUsed` is `null` — no
    /// threshold was used, which is the same `null` the digital route
    /// reports for its per-signal default; `format` is what
    /// distinguishes the two. Digital `thresholdUsed` is the caller's
    /// threshold, or `null` when the per-signal default applied.
    /// Nothing is persisted to the result store.
    pub(crate) fn waveform_export_fst_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let run_id = match required_string(arguments, "runId") {
            Ok(run_id) => run_id,
            Err(message) => return error_response(id, -32602, &message),
        };
        let output = match required_string(arguments, "output") {
            Ok(output) => output,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_output_path(&output) {
            return error_response(id, -32602, &message);
        }
        let threshold = match optional_threshold(arguments) {
            Ok(threshold) => threshold,
            Err(message) => return error_response(id, -32602, &message),
        };
        let analog = match optional_bool(arguments, "analog") {
            Ok(analog) => analog,
            Err(message) => return error_response(id, -32602, &message),
        };
        if analog && threshold.is_some() {
            return error_response(
                id,
                -32602,
                "waveform.export_fst 'threshold' cannot be combined with 'analog': true; \
                 analog export writes stored values directly with no threshold digitization",
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        if !crate::results::valid_run_id(&run_id) {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let directory = crate::results::results_root(active).join(&run_id);
        if !directory.join(ResultStore::MANIFEST).is_file() {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let results = match ResultStore::open(&directory) {
            Ok(results) => results,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        // Serialize fully before touching the output path, mirroring
        // the CLI `results_export_fst_bytes` route: a refused export
        // therefore writes nothing, not even a truncated destination
        // or its parent directories.
        let named = |error: icstudio_results::ResultError| {
            error_response(
                id,
                -32001,
                &format!("cannot export run '{run_id}' as fst: {error}"),
            )
        };
        let bytes = if analog {
            // Direct write_fst on the stored result set: no threshold
            // digitization and no VCD round trip, so stored fractional/
            // negative values ride as writer-classified reals and the
            // stored signal names survive verbatim.
            match write_fst(&results) {
                Ok(bytes) => bytes,
                Err(error) => return named(error),
            }
        } else {
            let text = write_vcd(&float_signals_to_vcd_trace(&results, threshold));
            let digital = match read_vcd(&text) {
                Ok(digital) => digital,
                Err(error) => return named(error),
            };
            match write_fst(&digital) {
                Ok(bytes) => bytes,
                Err(error) => return named(error),
            }
        };
        let destination = active.join(Path::new(&output));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(id, -32001, &format!("cannot write FST '{output}': {error}"));
        }
        if let Err(error) = std::fs::write(&destination, &bytes) {
            return error_response(id, -32001, &format!("cannot write FST '{output}': {error}"));
        }
        let samples: usize = results
            .signals()
            .values()
            .map(|signal| signal.values.len())
            .sum();
        // Analog exports always have `threshold == None` here (the
        // combination is rejected above), so `thresholdUsed` is `null`
        // and `format: "fst-analog"` is what distinguishes them from a
        // digital export on its per-signal default threshold.
        let threshold_used = match threshold {
            Some(value) => format!("{value}"),
            None => "null".to_string(),
        };
        tool_result(
            id,
            &format!(
                "{{\"output\":{},\"format\":{},\"signals\":{},\"samples\":{},\"bytes\":{},\"thresholdUsed\":{}}}",
                json_string(&output),
                json_string(if analog { "fst-analog" } else { "fst" }),
                results.signals().len(),
                samples,
                bytes.len(),
                threshold_used
            ),
        )
    }

    /// `waveform.export`: render one persisted result run to a CSV or PNG
    /// file at a project-relative output path.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `runId`/`output`/`format`/
    /// `width`/`height` fields and an unknown format (only `"csv"` and
    /// `"png"` are accepted; `width`/`height` are PNG dimensions, default
    /// 800x600 and capped at [`MAX_EXPORT_PNG_DIMENSION`] pixels each).
    /// A run id that names no stored run, or a stored result that fails to
    /// decode, is an execution failure (`-32001`), as is a failed write.
    /// With no active project the tool reports `-32003`.
    ///
    /// CSV follows [`write_csv`](icstudio_results::write_csv): the first
    /// signal's axis drives the rows and other signals resample onto it by
    /// linear interpolation when their axes differ; NaN is an empty field.
    /// PNG follows [`rasterize_waveform`](icstudio_results::rasterize_waveform)
    /// in the shared [`DEFAULT_TRACE_COLORS`] palette, encoded by
    /// [`write_png`](icstudio_results::write_png). The structured result is
    /// `{output, format, signals, samples, bytes}`, with `samples` the
    /// total stored sample count across signals (the same definition
    /// `waveform.export_vcd` reports) and `bytes` the written file size.
    /// Nothing is persisted to the result store.
    pub(crate) fn waveform_export_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let run_id = match required_string(arguments, "runId") {
            Ok(run_id) => run_id,
            Err(message) => return error_response(id, -32602, &message),
        };
        let output = match required_string(arguments, "output") {
            Ok(output) => output,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_output_path(&output) {
            return error_response(id, -32602, &message);
        }
        let format = match required_string(arguments, "format") {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        if format != "csv" && format != "png" {
            return error_response(
                id,
                -32602,
                &format!("unknown waveform export format '{format}'; expected 'csv' or 'png'"),
            );
        }
        let width = match optional_usize(arguments, "width", DEFAULT_EXPORT_PNG_WIDTH) {
            Ok(width) => width,
            Err(message) => return error_response(id, -32602, &message),
        };
        let height = match optional_usize(arguments, "height", DEFAULT_EXPORT_PNG_HEIGHT) {
            Ok(height) => height,
            Err(message) => return error_response(id, -32602, &message),
        };
        if width == 0 || width > MAX_EXPORT_PNG_DIMENSION {
            return error_response(
                id,
                -32602,
                &format!("width must be between 1 and {MAX_EXPORT_PNG_DIMENSION}"),
            );
        }
        if height == 0 || height > MAX_EXPORT_PNG_DIMENSION {
            return error_response(
                id,
                -32602,
                &format!("height must be between 1 and {MAX_EXPORT_PNG_DIMENSION}"),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        if !crate::results::valid_run_id(&run_id) {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let directory = crate::results::results_root(active).join(&run_id);
        if !directory.join(ResultStore::MANIFEST).is_file() {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let results = match ResultStore::open(&directory) {
            Ok(results) => results,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let bytes: Vec<u8> = if format == "csv" {
            write_csv(&results).into_bytes()
        } else {
            let image =
                rasterize_waveform(&results, width as u32, height as u32, &DEFAULT_TRACE_COLORS);
            write_png(&image)
        };
        let destination = active.join(Path::new(&output));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(
                id,
                -32001,
                &format!("cannot write waveform export '{output}': {error}"),
            );
        }
        if let Err(error) = std::fs::write(&destination, &bytes) {
            return error_response(
                id,
                -32001,
                &format!("cannot write waveform export '{output}': {error}"),
            );
        }
        let samples: usize = results
            .signals()
            .values()
            .map(|signal| signal.values.len())
            .sum();
        tool_result(
            id,
            &format!(
                "{{\"output\":{},\"format\":{},\"signals\":{},\"samples\":{},\"bytes\":{}}}",
                json_string(&output),
                json_string(&format),
                results.signals().len(),
                samples,
                bytes.len()
            ),
        )
    }

    /// `waveform.stats`: per-signal statistics of one persisted result run,
    /// mirroring the CLI `results stats` semantics over the stored values.
    ///
    /// A missing or mistyped `runId` is an invalid parameter (`-32602`).
    /// With no active project the tool reports `-32003`. A run id that
    /// names no stored run, or a stored result that fails to decode, is an
    /// execution failure (`-32001`), as is any signal that cannot be
    /// summarised: every signal is validated before display is bounded
    /// (a non-finite sample names the signal and its first non-finite
    /// index, a non-finite computed statistic names the signal and the
    /// statistic), and nothing is partially returned on failure. On
    /// success the bounded JSON is
    /// `{runId, signals:[{name, count, mean, stddev, min, max, p05, p50,
    /// p95}]}` capped at [`crate::results::MAX_RESULT_SIGNALS`] signals,
    /// exactly as the CLI `results stats` output. Nothing is persisted.
    pub(crate) fn waveform_stats_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let run_id = match required_string(arguments, "runId") {
            Ok(run_id) => run_id,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        if !crate::results::valid_run_id(&run_id) {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let directory = crate::results::results_root(active).join(&run_id);
        if !directory.join(ResultStore::MANIFEST).is_file() {
            return error_response(id, -32001, &format!("unknown result run: {run_id}"));
        }
        let results = match ResultStore::open(&directory) {
            Ok(results) => results,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        match crate::results::bounded_result_stats_json(&results, &run_id) {
            Ok(body) => tool_result(id, &body),
            Err(message) => error_response(id, -32001, &message),
        }
    }
}

/// Netlist interchange format selected by `format` for `schematic.import`
/// (the CDL/Spectre subsets of `icstudio-netlist`), mirroring the CLI
/// `SchematicImportFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchematicImportFormat {
    Cdl,
    Spectre,
}

impl SchematicImportFormat {
    fn as_str(self) -> &'static str {
        match self {
            SchematicImportFormat::Cdl => "cdl",
            SchematicImportFormat::Spectre => "spectre",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "cdl" => Ok(SchematicImportFormat::Cdl),
            "spectre" => Ok(SchematicImportFormat::Spectre),
            other => Err(format!(
                "unknown schematic import format '{other}'; expected 'cdl|spectre'"
            )),
        }
    }

    fn parse_netlist(
        self,
        text: &str,
    ) -> Result<icstudio_netlist::Netlist, icstudio_netlist::NetlistError> {
        match self {
            SchematicImportFormat::Cdl => icstudio_netlist::cdl::parse(text),
            SchematicImportFormat::Spectre => icstudio_netlist::spectre::parse(text),
        }
    }
}

/// Netlist interchange format selected by `format` for
/// `schematic.export` (the CDL/Spectre canonical writers of
/// `icstudio-netlist`), mirroring the CLI `SchematicExportFormat` and
/// [`SchematicImportFormat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SchematicExportFormat {
    Cdl,
    Spectre,
}

impl SchematicExportFormat {
    fn as_str(self) -> &'static str {
        match self {
            SchematicExportFormat::Cdl => "cdl",
            SchematicExportFormat::Spectre => "spectre",
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        match text {
            "cdl" => Ok(SchematicExportFormat::Cdl),
            "spectre" => Ok(SchematicExportFormat::Spectre),
            other => Err(format!(
                "unknown schematic export format '{other}'; expected 'cdl|spectre'"
            )),
        }
    }

    fn write(
        self,
        netlist: &icstudio_netlist::Netlist,
    ) -> Result<String, icstudio_netlist::NetlistError> {
        match self {
            SchematicExportFormat::Cdl => icstudio_netlist::cdl::CdlWriter::canonical_text(netlist),
            SchematicExportFormat::Spectre => {
                icstudio_netlist::spectre::SpectreWriter::canonical_text(netlist)
            }
        }
    }
}

/// Converts one netlist circuit into a structural schematic: the circuit
/// name and ordered ports become the schematic name and ports, circuit
/// parameters become schematic parameters, and every instance keeps its
/// name, terminals, and parameters. A primitive device kind
/// (resistor/capacitor/voltage_source/current_source/mosfet) becomes
/// [`Master::Primitive`] with the netlist model-or-value; a subcircuit
/// instance becomes [`Master::Subcircuit`] named by its model-or-value
/// (the subcircuit name, which is then the master, not a stored
/// model-or-value).
///
/// Bounds: subcircuit masters are referenced by name and may name a
/// schematic that was not itself imported -- resolving them against the
/// schematic library is the netlister's job at netlist time (see
/// `icstudio_schematic::netlist`), so import does not require the master
/// circuit to be present. No graphical data (positions, orientations,
/// wires, labels) is created: imported schematics are structural only,
/// and the editor's auto-layout applies when one is opened. The netlist
/// title and declared globals have no schematic fields and are not
/// carried over (global nets still appear verbatim as terminals).
fn circuit_to_schematic(
    circuit: &icstudio_netlist::Circuit,
) -> Result<Schematic, icstudio_schematic::SchematicError> {
    let mut schematic = Schematic::new(circuit.name())?;
    for port in circuit.ports() {
        schematic = schematic.with_port(port.clone())?;
    }
    for (name, value) in circuit.parameters() {
        schematic = schematic.with_parameter(name.clone(), value.clone())?;
    }
    for instance in circuit.instances().values() {
        let (master, model_or_value) = match instance.kind {
            icstudio_netlist::DeviceKind::Subcircuit => (
                Master::Subcircuit(instance.model_or_value.clone()),
                String::new(),
            ),
            kind => (Master::Primitive(kind), instance.model_or_value.clone()),
        };
        let converted = Instance::from_parts(
            instance.name.clone(),
            master,
            instance.terminals.clone(),
            model_or_value,
            instance.parameters.clone(),
        )?;
        schematic = schematic.with_instance(converted)?;
    }
    schematic.validate()?;
    Ok(schematic)
}

/// Names kept from a list for an error message, bounded at [`MAX_ENTRIES`].
fn bounded_names(names: &[String]) -> String {
    if names.is_empty() {
        return "none".to_string();
    }
    let mut shown: Vec<&str> = names.iter().take(MAX_ENTRIES).map(String::as_str).collect();
    if names.len() > shown.len() {
        shown.push("...");
    }
    shown.join(", ")
}

/// Bounded schematic summary (`schematic.inspect` and
/// `schematic.create`): `name`, `revision`, `ports`, `instances`,
/// `parameters`, and the always-present `parameterDefinitions`
/// array (empty when the schematic declares no definitions; see
/// [`parameter_definitions_json`]), mirroring the CLI
/// `schematic show` shape.
fn schematic_summary(schematic: &Schematic) -> String {
    let instances = schematic
        .instances()
        .values()
        .take(MAX_ENTRIES)
        .map(instance_json)
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"revision\":{},\"ports\":{},\"instances\":[{}],\"parameters\":{},\"parameterDefinitions\":{}}}",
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
        parameters_json(schematic.parameters()),
        parameter_definitions_json(schematic)
    )
}

/// Bounded `parameterDefinitions` array: at most [`MAX_ENTRIES`]
/// definitions in stored order, each `{"name","type","min","max",
/// "visible","values"}` with `min`/`max` rendered `null` when absent
/// and `values` bounded the same way (empty for non-enum
/// definitions, whose stored `values` are always empty). Always
/// present in the summary, even when empty.
fn parameter_definitions_json(schematic: &Schematic) -> String {
    let bound = |value: &Option<String>| -> String {
        value
            .as_deref()
            .map(json_string)
            .unwrap_or_else(|| "null".to_string())
    };
    let definitions = schematic
        .parameter_defs()
        .iter()
        .take(MAX_ENTRIES)
        .map(|def| {
            let values = def
                .values
                .iter()
                .take(MAX_ENTRIES)
                .map(|value| json_string(value))
                .collect::<Vec<_>>();
            format!(
                "{{\"name\":{},\"type\":{},\"min\":{},\"max\":{},\"visible\":{},\"values\":[{}]}}",
                json_string(&def.name),
                json_string(def.param_type.text()),
                bound(&def.min),
                bound(&def.max),
                def.visible,
                values.join(",")
            )
        })
        .collect::<Vec<_>>();
    format!("[{}]", definitions.join(","))
}

/// Validates a patched schematic's instance parameters pre-save:
/// subcircuit instances against the parameter definitions of their
/// masters in `library` (the stored project schematics, via
/// [`schematic_library`]), then primitive instances against the
/// structural devices in `devices` (the shared default package).
///
/// Subcircuit pass: only instances whose master exists in the
/// library are checked; a master absent from the library is skipped,
/// preserving the historical behaviour of a patch worked without
/// library context for that master (documented bound). Parameters
/// with no definition on the master pass through untouched, exactly
/// as [`validate_instance_parameters`] specifies. The library holds
/// the stored (pre-patch) masters: a patch to this schematic cannot
/// change another schematic's definitions, and a patch to a master
/// itself is checked against the stored masters of *its* instances.
///
/// Primitive pass: each primitive instance's `model_or_value` is
/// first resolved (exact-name substitution from the patched
/// schematic's declared parameters, mirroring the netlister's
/// `resolve_parameter` -- see [`resolve_patched_parameter`]) and
/// looked up by device name in `devices`. A lookup miss passes
/// through untouched (documented bound: resistor/capacitor value
/// tokens such as `1k`/`1p`, voltage/current sources, unknown
/// devices), as does a device whose kind is incompatible with the
/// instance's primitive kind (the netlister's device resolution
/// only selects kind-compatible devices; see
/// [`validate_instance_against_device`]). On a hit, a resolved copy
/// of the instance -- parameter values substituted the same way, so
/// the values actually emitted are checked, not a bare reference --
/// is validated with [`validate_instance_against_device`];
/// parameters with no definition on the device pass through
/// untouched. A reference cycle is the netlister's named cycle
/// error; a value naming no declared parameter is left as written
/// and then checked as that literal (so `w=<undefined name>` on an
/// `nmos` is a non-number rejection, not a passthrough).
/// Reachability bound: this tool threads only the hardcoded
/// `sky130_style` scaffold here, whose MOSFET `w`/`l` definitions
/// are unbounded `number`s, so through this surface only the *type*
/// clause can fire; min/max bounds fire in this helper whenever a
/// bounded package is threaded in (pinned by a direct unit test).
/// Mirrors the CLI `schematic patch` helper.
fn validate_patched_instance_parameters(
    patched: &Schematic,
    library: &BTreeMap<String, Schematic>,
    devices: &DevicePackage,
) -> Result<(), String> {
    for instance in patched.instances().values() {
        let Master::Subcircuit(master_name) = instance.master() else {
            continue;
        };
        let Some(master) = library.get(master_name) else {
            continue;
        };
        validate_instance_parameters(instance, master).map_err(|error| error.0)?;
    }
    for instance in patched.instances().values() {
        let Master::Primitive(kind) = instance.master() else {
            continue;
        };
        let model_or_value =
            resolve_patched_parameter(instance.model_or_value(), patched.parameters())?;
        let Some(device) = devices.device(&model_or_value) else {
            continue;
        };
        if schematic_kind_for_primitive_device(device.kind) != Some(*kind) {
            continue;
        }
        let mut resolved_parameters = BTreeMap::new();
        for (key, value) in instance.parameters() {
            resolved_parameters.insert(
                key.clone(),
                resolve_patched_parameter(value, patched.parameters())?,
            );
        }
        let resolved = Instance::from_parts(
            instance.name().to_string(),
            instance.master().clone(),
            instance.terminals().to_vec(),
            model_or_value,
            resolved_parameters,
        )
        .map_err(|error| error.0)?;
        validate_instance_against_device(&resolved, device).map_err(|error| error.0)?;
    }
    Ok(())
}

/// Resolves a value that is exactly a declared schematic parameter
/// name, recursively -- a minimal replica of the netlister's
/// private `resolve_parameter` (not publicly reachable): a value
/// naming no declared parameter is returned unchanged, and a
/// reference cycle is the netlister's
/// `parameter reference cycle: a -> b -> a` error. `parameters` is
/// the patched schematic's declared parameters, so a patch that
/// sets a parameter and references it in the same operations
/// validates against the new value. Mirrors the CLI patch helper.
fn resolve_patched_parameter(
    value: &str,
    parameters: &BTreeMap<String, String>,
) -> Result<String, String> {
    resolve_patched_parameter_inner(value, parameters, &mut Vec::new())
}

fn resolve_patched_parameter_inner(
    value: &str,
    parameters: &BTreeMap<String, String>,
    stack: &mut Vec<String>,
) -> Result<String, String> {
    let Some(next) = parameters.get(value) else {
        return Ok(value.to_string());
    };
    if let Some(position) = stack.iter().position(|name| name == value) {
        let mut chain = stack[position..].to_vec();
        chain.push(value.to_string());
        return Err(format!("parameter reference cycle: {}", chain.join(" -> ")));
    }
    stack.push(value.to_string());
    let resolved = resolve_patched_parameter_inner(next, parameters, stack);
    stack.pop();
    resolved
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

/// Rejects unknown top-level `arguments` keys for the called tool,
/// generically from that tool's advertised `inputSchema` in
/// `tools/list`: the allowed keys are the schema's `properties`
/// (an empty `properties:{}` schema therefore rejects every key),
/// unless the schema allows free-form top-level keys
/// (`additionalProperties:true`, or a schema-valued
/// `additionalProperties`, neither of which any current tool
/// declares). The refusal mirrors [`reject_unknown_fields`]
/// (`{tool}: unsupported field '{key}'`, reported `-32602` by the
/// caller). A tool absent from `tools/list` is left to the
/// dispatch's unknown-tool refusal.
pub(crate) fn reject_unknown_top_level_arguments(
    tool: &str,
    arguments: &JsonValue,
) -> Result<(), String> {
    let Some((allowed, allow_additional)) = top_level_tool_schemas().get(tool) else {
        return Ok(());
    };
    if *allow_additional {
        return Ok(());
    }
    let allowed_refs: Vec<&str> = allowed.iter().map(String::as_str).collect();
    reject_unknown_fields(arguments, &allowed_refs, tool)
}

/// The per-tool top-level argument schemas parsed once from the
/// advertised `tools/list` document: tool name to (its
/// `inputSchema.properties` keys, whether the schema allows
/// additional top-level keys).
fn top_level_tool_schemas() -> &'static BTreeMap<String, (Vec<String>, bool)> {
    static SCHEMAS: std::sync::OnceLock<BTreeMap<String, (Vec<String>, bool)>> =
        std::sync::OnceLock::new();
    SCHEMAS.get_or_init(|| {
        let mut schemas: BTreeMap<String, (Vec<String>, bool)> = BTreeMap::new();
        let Ok(parsed) = parse(crate::TOOLS) else {
            return schemas;
        };
        let Some(tools) = parsed.get("tools").and_then(JsonValue::as_array) else {
            return schemas;
        };
        for entry in tools {
            let Some(name) = entry.get("name").and_then(JsonValue::as_str) else {
                continue;
            };
            let Some(schema) = entry.get("inputSchema") else {
                continue;
            };
            let allowed = match schema.get("properties") {
                Some(JsonValue::Object(properties)) => {
                    properties.iter().map(|(key, _)| key.to_string()).collect()
                }
                _ => Vec::new(),
            };
            let allow_additional = matches!(
                schema.get("additionalProperties"),
                Some(JsonValue::Bool(true) | JsonValue::Object(_))
            );
            schemas.insert(name.to_string(), (allowed, allow_additional));
        }
        schemas
    })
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

/// Validates a `simulate` `netlist` argument: a non-empty path relative to
/// the active project, with no `..` component escaping it.
fn validate_netlist_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("netlist path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "netlist path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "netlist path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "netlist path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "netlist path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates one `simulate` `verilogA` companion path: a non-empty path
/// relative to the active project, with no `..` component escaping it.
/// Mirrors [`validate_netlist_path`].
fn validate_verilog_a_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("verilogA path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "verilogA path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "verilogA path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "verilogA path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "verilogA path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates a `simulate` `pdkRegistry` argument: a non-empty directory
/// path relative to the active project, with no `..` component escaping
/// it. Mirrors [`validate_netlist_path`] (and `validate_pdk_registry_path`
/// in `pdk.rs`, for `pdk.importSymbols`), naming this argument instead.
fn validate_pdk_registry_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("pdkRegistry path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "pdkRegistry path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "pdkRegistry path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "pdkRegistry path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "pdkRegistry path '{value}' must name a directory under the active project"
        ));
    }
    Ok(())
}

/// Reads the optional structural `devicePackage`/`pdkRegistry`
/// arguments of an `experiment.*` tool, mirroring `simulate`'s
/// argument discipline exactly: wrong-typed values (including a
/// present `null`) name the argument, an empty `devicePackage` is
/// refused, `pdkRegistry` must be a project-relative directory path
/// ([`validate_pdk_registry_path`]), `pdkRegistry` without
/// `devicePackage` names the missing partner, and a scaffold name
/// given without a registry must resolve through
/// [`device_package`] (an unknown name echoes the expected set in
/// the `modelPackage` wording). Every refusal is the `-32602`
/// message itself; callers validate before the active-project
/// `-32003`, exactly like `simulate`. With a registry the name is a
/// pack name, checked against the registry only after the
/// active-project check (see
/// [`resolve_selected_structural_device_package`]).
fn optional_structural_device_package(
    arguments: &JsonValue,
) -> Result<(Option<String>, Option<String>), String> {
    let device_package_arg = match optional_string(arguments, "devicePackage") {
        Ok(name) => name,
        Err(message) => {
            return Err(format!(
                "invalid 'devicePackage': {message}; expected a string"
            ));
        }
    };
    if device_package_arg.as_deref() == Some("") {
        return Err("invalid 'devicePackage': 'devicePackage' must not be empty".to_string());
    }
    let pdk_registry_arg = match optional_string(arguments, "pdkRegistry") {
        Ok(path) => path,
        Err(message) => {
            return Err(format!(
                "invalid 'pdkRegistry': {message}; expected a string"
            ));
        }
    };
    if let Some(path) = &pdk_registry_arg {
        validate_pdk_registry_path(path)?;
    }
    match (&pdk_registry_arg, &device_package_arg) {
        (Some(_), None) => {
            Err("invalid 'pdkRegistry': 'pdkRegistry' requires devicePackage".to_string())
        }
        (None, Some(name)) if device_package(name).is_none() => Err(format!(
            "invalid 'devicePackage': unknown device package '{name}'; \
             expected 'sky130_style' or 'gf180_style'"
        )),
        _ => Ok((device_package_arg, pdk_registry_arg)),
    }
}

/// Resolves the structural package of one `experiment.*` call from
/// the pre-validated `devicePackage`/`pdkRegistry` pair (see
/// [`optional_structural_device_package`]): the named pack under
/// the project-relative registry directory for the pair
/// ([`icstudio_pdk::PdkPackRegistry::discover`], `open`, and
/// [`icstudio_pdk::PdkPack::to_device_package`]), the named scaffold
/// for `devicePackage` alone, and the shared default scaffold
/// (`sky130_style`) when neither is given -- byte-identical to the
/// legacy arms. Registry failures are the returned message with the
/// pack crate's wording verbatim (`-32001` at the caller), raised
/// once per call before any simulation, exactly like `simulate`;
/// the package itself is validation-only and folds nothing into run
/// identity or history descriptors.
fn resolve_selected_structural_device_package(
    active: &Path,
    device_package_arg: &Option<String>,
    pdk_registry_arg: &Option<String>,
) -> Result<DevicePackage, String> {
    match (device_package_arg, pdk_registry_arg) {
        (Some(name), Some(path)) => {
            let registry_root = active.join(Path::new(path));
            let registry = icstudio_pdk::PdkPackRegistry::discover(&registry_root)
                .map_err(|error| error.to_string())?;
            let pack = registry.open(name).map_err(|error| error.to_string())?;
            pack.to_device_package()
                .map_err(|error| error.to_string())
        }
        (Some(name), None) => device_package(name).ok_or_else(|| {
            format!(
                "unknown device package '{name}'; expected 'sky130_style' or 'gf180_style'"
            )
        }),
        (None, None) => device_package(DEFAULT_DEVICE_PACKAGE).ok_or_else(|| {
            format!(
                "unknown device package '{DEFAULT_DEVICE_PACKAGE}'; expected 'sky130_style' or 'gf180_style'"
            )
        }),
        (None, Some(_)) => Err(
            "invalid 'pdkRegistry': 'pdkRegistry' requires devicePackage".to_string(),
        ),
    }
}

/// Loads every `verilogA` companion file under `active` into the
/// X-spelling registry the spice binder consumes, keyed by module name.
/// Mirrors the CLI `load_verilog_a_registry`: a missing/unreadable file,
/// a parse error (reported verbatim after the path), or a duplicate
/// module name across files is a named error raised before any
/// simulation. Absent specs give an empty registry.
fn load_verilog_a_registry(
    active: &Path,
    paths: &[String],
) -> Result<BTreeMap<String, VerilogAModule>, String> {
    let mut registry = BTreeMap::new();
    for path in paths {
        let text = std::fs::read_to_string(active.join(path))
            .map_err(|error| format!("cannot read Verilog-A file '{path}': {error}"))?;
        let module = parse_verilog_a(&text)
            .map_err(|error| format!("invalid Verilog-A file '{path}': {error}"))?;
        let name = module.name.clone();
        if registry.contains_key(&name) {
            return Err(format!(
                "duplicate Verilog-A module '{name}' in file '{path}'"
            ));
        }
        registry.insert(name, module);
    }
    Ok(registry)
}

/// Validates a `schematic.import` `path` argument: a non-empty path
/// relative to the active project, with no `..` component escaping it.
/// Mirrors `validate_layout_path` in `layout.rs`.
fn validate_schematic_import_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("schematic import path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "schematic import path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "schematic import path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "schematic import path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "schematic import path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates a `schematic.export` `path` argument: a non-empty path
/// relative to the active project, with no `..` component escaping it.
/// Mirrors `validate_schematic_import_path` above and
/// `validate_layout_path` in `layout.rs`.
fn validate_schematic_export_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("schematic export path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "schematic export path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "schematic export path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "schematic export path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "schematic export path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates a `waveform.import_vcd` `path` argument: a non-empty path
/// relative to the active project, with no `..` component escaping it.
fn validate_vcd_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("VCD path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "VCD path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "VCD path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "VCD path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "VCD path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates a `waveform.import_fst` `path` argument: a non-empty path
/// relative to the active project, with no `..` component escaping it.
fn validate_fst_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("FST path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "FST path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "FST path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "FST path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "FST path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Validates a waveform export `output` argument: a non-empty path
/// relative to the active project, with no `..` component escaping it.
fn validate_output_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("output path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "output path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "output path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "output path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "output path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Reads the optional `waveform.export_vcd`/`waveform.export_fst`
/// `threshold`: absent is `None` (the per-signal midpoint default); a
/// present value must be a finite number.
fn optional_threshold(object: &JsonValue) -> Result<Option<f64>, String> {
    match object.get("threshold") {
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() => Ok(Some(number)),
            _ => Err("threshold must be a finite number".to_string()),
        },
        None => Ok(None),
    }
}

/// Reads the optional `simulate` `temperatureCelsius` in kelvin: see
/// [`optional_temperature_celsius_k`].
fn optional_temperature_k(object: &JsonValue) -> Result<Option<f64>, String> {
    Ok(optional_temperature_celsius_k(object)?.map(|(_, kelvin)| kelvin))
}

/// Reads the optional `temperatureCelsius` argument as a
/// `(celsius, kelvin)` pair, converting degrees Celsius to kelvin
/// (+273.15) for the spice temperature hook: absent is `None` (the hook's
/// historical/nominal behaviour, byte-identical legacy run ids); a present
/// value (including `null`) must be a finite number converting to a
/// positive kelvin temperature. Every refusal names `temperatureCelsius`
/// and, where there is a numeric value, that value. The celsius half is
/// the caller's exact value (not `kelvin - 273.15`), for callers that
/// carry the corner temperature itself, such as `experiment.corners`.
/// Appends `,"temperatureCelsius":<value>` (in the shared
/// [`experiment_history_number`] spelling) as the last field of a
/// history descriptor when a temperature was present; absent leaves the
/// legacy descriptor byte-identical.
fn with_optional_temperature_celsius(descriptor: String, celsius: Option<f64>) -> String {
    match celsius {
        Some(celsius) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"temperatureCelsius\":{}}}",
                experiment_history_number(celsius)
            ));
            extended
        }
        None => descriptor,
    }
}

/// Reads the optional `modelPackage` argument, mirroring `simulate`'s
/// `modelPackage`: absent is the default `open_demo_level1`; a present
/// value must be a string naming exactly `open_demo_level1` or
/// `open_demo_bsim4` (the names [`device_model_package`] accepts). Every
/// refusal is `-32602` naming `modelPackage`; an unknown name echoes the
/// expected set in the spice/simulate wording. Callers validate this
/// before the active-project check, exactly like `simulate`.
fn optional_model_package(object: &JsonValue) -> Result<String, String> {
    match optional_string(object, "modelPackage") {
        Ok(Some(name)) if device_model_package(&name).is_some() => Ok(name),
        Ok(Some(name)) => Err(format!(
            "invalid 'modelPackage': unknown model package '{name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
        )),
        Ok(None) => Ok(DEFAULT_MODEL_PACKAGE.to_string()),
        Err(_) => Err(
            "'modelPackage' must be a string; expected 'open_demo_level1' or 'open_demo_bsim4'"
                .to_string(),
        ),
    }
}

/// Appends `,"modelPackage":"<name>"` as the last field of a history
/// descriptor, but only when `model_package` differs from the default
/// `open_demo_level1`: absent/explicit level1 leaves the legacy
/// descriptor byte-identical (the spice run identity always folds the
/// model package in, so explicit level1 equals absent there too),
/// unlike `temperatureCelsius` presence-keying. Callers apply this
/// after [`with_optional_temperature_celsius`], so the field lands
/// last, after `temperatureCelsius` when present.
fn with_optional_model_package(descriptor: String, model_package: &str) -> String {
    if model_package == DEFAULT_MODEL_PACKAGE {
        return descriptor;
    }
    let mut extended = descriptor;
    debug_assert!(extended.ends_with('}'));
    extended.pop();
    extended.push_str(&format!(
        ",\"modelPackage\":{}}}",
        json_string(model_package)
    ));
    extended
}

/// Reads the paired optional `supplySource`/`supplyVolts` arguments of
/// the `experiment.*` tools: an explicit named-voltage-source DC override.
/// Absent pair is `None` (the legacy corner: `supply_source` `None`,
/// supply volts 0.0, byte-identical behaviour and run identity).
/// Exactly one present is refused naming the missing partner, and
/// that presence pairing is checked before either value -- mirroring
/// the project validator's wording exactly. When both are present,
/// `supplySource` must be a non-empty string (`'supplySource' must be
/// a string` for a wrong-typed value, `'supplySource' must be a
/// non-empty string` for `""`) and `supplyVolts` must be a finite
/// number of any sign including 0 and negatives (`'supplyVolts' must
/// be a finite number` otherwise, including a present `null` or a
/// non-finite `1e999`). Callers validate this before the
/// active-project check, exactly like `temperatureCelsius`.
fn optional_supply(object: &JsonValue) -> Result<Option<(String, f64)>, String> {
    match (object.get("supplySource"), object.get("supplyVolts")) {
        (None, None) => Ok(None),
        (Some(_), None) => Err(
            "'supplySource' requires 'supplyVolts'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "'supplyVolts' requires 'supplySource'; supplySource and supplyVolts must be \
             given together"
                .to_string(),
        ),
        (Some(source), Some(volts)) => {
            let source = source
                .as_str()
                .filter(|source| !source.is_empty())
                .map(str::to_string)
                .ok_or_else(|| {
                    if source.as_str().is_some() {
                        "'supplySource' must be a non-empty string".to_string()
                    } else {
                        "'supplySource' must be a string".to_string()
                    }
                })?;
            let volts = volts
                .as_f64()
                .filter(|volts| volts.is_finite())
                .ok_or_else(|| "'supplyVolts' must be a finite number".to_string())?;
            Ok(Some((source, volts)))
        }
    }
}

/// Resolves a caller-supplied source name to the bound element
/// name the spice entry point matches on. Callers name the
/// schematic instance (for example `VDD`, or a nested path such as
/// `X1/VDD`), while a flattened schematic netlist binds primitive
/// instances as `{designator}_{encoded instance path}` (so that
/// source is `V_VDD`); a caller may also supply the bound name
/// directly. Resolution, against the flattened top circuit's
/// instance names: an exact match wins; otherwise the unique name
/// equal to `V_<source>` or ending in `_<source>`/`/<source>` is the
/// bound name. An ambiguous suffix is a named error
/// (`ambiguous independent source '<source>'; matches: ...`, the
/// CLI wording shared with [`resolve_schematic_input_source`]):
/// call sites surface it as `-32001` before anything runs. A name
/// with no match passes through verbatim, so the spice entry
/// point's own named refusal for the supplied name surfaces as-is.
fn resolve_bound_supply_source<'a>(
    instance_names: impl Iterator<Item = &'a String>,
    source: &str,
) -> Result<String, String> {
    let (exact, candidates) = bound_source_match(instance_names, source);
    if exact {
        return Ok(source.to_string());
    }
    match candidates.as_slice() {
        [only] => Ok((*only).clone()),
        [] => Ok(source.to_string()),
        many => Err(format!(
            "ambiguous independent source '{source}'; matches: {}",
            bounded_names(
                &many
                    .iter()
                    .map(|name| (*name).clone())
                    .collect::<Vec<String>>()
            )
        )),
    }
}

/// The candidate rule shared by [`resolve_bound_supply_source`]
/// (the MCP experiment supply/DC/PAC/Noise resolution) and
/// [`resolve_schematic_input_source`] (the `simulate`
/// schematic-branch resolution): reports whether `source`
/// itself is among `names` (an exact bound name), plus every name
/// equal to `V_<source>` or ending in `_<source>`/`/<source>`.
/// This helper only collects the candidate list; the shared
/// exact/unique/unmatched/ambiguous decision lives in
/// [`resolve_bound_supply_source`].
fn bare_source_matches(name: &str, source: &str, case_insensitive: bool) -> bool {
    let eq = |a: &str, b: &str| {
        if case_insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let ends_with = |s: &str, suffix: &str| {
        if case_insensitive {
            s.len() >= suffix.len()
                && s.is_char_boundary(s.len() - suffix.len())
                && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        } else {
            s.ends_with(suffix)
        }
    };
    let v_prefixed = format!("V_{source}");
    let i_prefixed = format!("I_{source}");
    let suffix_underscore = format!("_{source}");
    let suffix_slash = format!("/{source}");
    let stripped = name.split_once('_').map_or(name, |(_, rest)| rest);
    eq(name, &v_prefixed)
        || eq(name, &i_prefixed)
        || eq(stripped, source)
        || ends_with(name, &suffix_underscore)
        || ends_with(name, &suffix_slash)
}

fn bound_source_match<'a>(
    instance_names: impl Iterator<Item = &'a String>,
    source: &str,
) -> (bool, Vec<&'a String>) {
    let all: Vec<&'a String> = instance_names.collect();
    let exact = all.iter().any(|name| name.as_str() == source);
    let exact_bare: Vec<&'a String> = all
        .iter()
        .copied()
        .filter(|name| bare_source_matches(name, source, false))
        .collect();
    if exact || !exact_bare.is_empty() {
        return (exact, exact_bare);
    }
    let ci_exact: Vec<&'a String> = all
        .iter()
        .copied()
        .filter(|name| name.eq_ignore_ascii_case(source))
        .collect();
    if !ci_exact.is_empty() {
        return (false, ci_exact);
    }
    let ci_bare: Vec<&'a String> = all
        .iter()
        .copied()
        .filter(|name| bare_source_matches(name, source, true))
        .collect();
    (false, ci_bare)
}

/// The bound independent-source element names of a loaded
/// circuit, in element order: the voltage- and current-source
/// names the core source resolution compares against.
fn bound_independent_source_names(circuit: &Circuit) -> Vec<String> {
    circuit
        .elements()
        .iter()
        .filter_map(|element| match element {
            Element::VoltageSource { name, .. } | Element::CurrentSource { name, .. } => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// Resolves one caller-typed `simulate` source name against the
/// bound circuit's independent-source names (see the `simulate`
/// tool docs). This is the same decision
/// [`resolve_bound_supply_source`] makes for the experiment arms
/// -- exact wins verbatim, the unique candidate resolves, an
/// ambiguous candidate list is the named `-32001` error in the
/// CLI wording, and an unmatched name passes through verbatim to
/// the core's named `unknown independent source '<source>'`
/// runtime refusal -- shared verbatim so the `simulate` and
/// `experiment.*` surfaces cannot drift apart again.
fn resolve_schematic_input_source(bound_names: &[String], source: &str) -> Result<String, String> {
    resolve_bound_supply_source(bound_names.iter(), source)
}

/// Whether `message` is the ambiguous-source resolution error
/// minted by [`resolve_bound_supply_source`] above (the one
/// wording both resolution helpers share). The experiment arms
/// whose evaluations keep per-evaluation error slots use this to
/// promote that one resolution refusal to the tool-level
/// `-32001` the `simulate` arms already return, while every
/// other per-evaluation error keeps its existing slot.
fn is_ambiguous_source_error(message: &str) -> bool {
    message.starts_with("ambiguous independent source '")
}

/// Whether `analysis` carries a caller-named source field that
/// typed-name resolution applies to (see
/// [`resolve_analysis_source_names`]): a DC sweep's `source`, a
/// PAC probe, every PXF probe, a PNoise referral probe, and a
/// Noise input source. Blank PAC/PNoise/Noise names select the
/// core defaults (or referral off) and need no bound circuit.
fn analysis_has_typed_source(analysis: &Analysis) -> bool {
    match analysis {
        Analysis::Dc { source, .. } => !source.trim().is_empty(),
        Analysis::Pac { input_source, .. } => !input_source.trim().is_empty(),
        Analysis::Pxf { .. } => true,
        Analysis::Pnoise {
            input_source: Some(source),
            ..
        } => !source.trim().is_empty(),
        Analysis::Noise {
            input_source: Some(source),
            ..
        } => !source.trim().is_empty(),
        _ => false,
    }
}

/// Resolves every caller-named source field of `analysis`
/// against `bound_names` in place, through the shared
/// [`resolve_schematic_input_source`] helper: a DC sweep's
/// `source`, a non-blank PAC `input_source`, each PXF probe in
/// list order (duplicates preserved, exactly as typed), a
/// non-blank PNoise referral probe, and a non-blank Noise
/// `input_source`. Blank PAC/PNoise/Noise names are left
/// untouched (core defaults / referral off); an ambiguous name
/// is the shared named error, which call sites surface as
/// `-32001` before anything runs.
fn resolve_analysis_source_names(
    analysis: &mut Analysis,
    bound_names: &[String],
) -> Result<(), String> {
    match analysis {
        Analysis::Dc { source, .. } => {
            *source = resolve_schematic_input_source(bound_names, source)?;
        }
        Analysis::Pac { input_source, .. } if !input_source.trim().is_empty() => {
            *input_source = resolve_schematic_input_source(bound_names, input_source)?;
        }
        Analysis::Pxf { input_sources, .. } => {
            let mut resolved_sources = Vec::with_capacity(input_sources.len());
            for requested in input_sources.iter() {
                resolved_sources.push(resolve_schematic_input_source(bound_names, requested)?);
            }
            *input_sources = resolved_sources;
        }
        Analysis::Pnoise {
            input_source: Some(source),
            ..
        } if !source.trim().is_empty() => {
            *source = resolve_schematic_input_source(bound_names, source)?;
        }
        Analysis::Noise {
            input_source: Some(source),
            ..
        } if !source.trim().is_empty() => {
            *source = resolve_schematic_input_source(bound_names, source)?;
        }
        _ => {}
    }
    Ok(())
}

/// Appends `,"supplySource":"<name>","supplyVolts":<value>` as the
/// last fields of a history descriptor, but only when the supply pair
/// was present: absent leaves the legacy descriptor byte-identical.
/// The voltage uses the shared [`experiment_history_number`] spelling.
/// Callers apply this after [`with_optional_model_package`], so the
/// pair lands last, after `modelPackage` when present.
fn with_optional_supply_descriptor(descriptor: String, supply: Option<&(String, f64)>) -> String {
    match supply {
        Some((source, volts)) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"supplySource\":{},\"supplyVolts\":{}}}",
                json_string(source),
                experiment_history_number(*volts)
            ));
            extended
        }
        None => descriptor,
    }
}

/// The both-pairs refusal shared by the direct `experiment.*`
/// handlers and the saved-experiment synthesis, verbatim from the
/// project validator's autonomous-pair check
/// (`experiment_validate_optional_pss_auto_pair` in
/// `icstudio-project`): the driven pair and the autonomous pair are
/// mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_PSS_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'pssAutoPeriod' are \
    mutually exclusive; pssPeriod/pssTimeStep and pssAutoPeriod/pssAutoTimeStep must not be \
    given together";

/// The driven-PSS/HB both-pairs refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's HB-pair check
/// (`experiment_validate_optional_hb_pair` in `icstudio-project`):
/// the driven pair and the HB pair are mutually exclusive, naming
/// both pairs.
pub(crate) const EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'hbPeriod' are \
    mutually exclusive; pssPeriod/pssTimeStep and hbPeriod/hbHarmonics must not be \
    given together";

/// The autonomous-PSS/HB both-pairs refusal, verbatim from the
/// project validator's HB-pair check (the autonomous analog of
/// [`EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION`]): the autonomous pair and
/// the HB pair are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION: &str = "'pssAutoPeriod'/'hbPeriod' are \
    mutually exclusive; pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics must not be \
    given together";

/// The driven-PSS/DC-quad both-pairs refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's DC-quad check
/// (`experiment_validate_optional_dc_quad` in `icstudio-project`):
/// the driven pair and the DC quad are mutually exclusive, naming
/// both pairs (driven wording first).
pub(crate) const EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'dcSource' are \
    mutually exclusive; pssPeriod/pssTimeStep and dcSource/dcStart/dcStop/dcStep must not be \
    given together";

/// The autonomous-PSS/DC-quad both-pairs refusal, verbatim from the
/// project validator's DC-quad check (the autonomous analog of
/// [`EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION`]): the autonomous pair and
/// the DC quad are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_PSS_AUTO_DC_MUTUAL_EXCLUSION: &str = "'pssAutoPeriod'/'dcSource' are \
    mutually exclusive; pssAutoPeriod/pssAutoTimeStep and dcSource/dcStart/dcStop/dcStep must \
    not be given together";

/// The HB/DC-quad both-pairs refusal, verbatim from the project
/// validator's DC-quad check (the HB analog of
/// [`EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION`]): the HB pair and the DC
/// quad are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_HB_DC_MUTUAL_EXCLUSION: &str = "'hbPeriod'/'dcSource' are \
    mutually exclusive; hbPeriod/hbHarmonics and dcSource/dcStart/dcStop/dcStep must not be \
    given together";

/// The driven-PSS/Tran-pair both-pairs refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's Tran-pair check
/// (`experiment_validate_optional_tran_pair` in `icstudio-project`):
/// the driven pair and the Tran pair are mutually exclusive, naming
/// both pairs (driven wording first).
pub(crate) const EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'tranStop' are \
    mutually exclusive; pssPeriod/pssTimeStep and tranStop/tranStep must not be \
    given together";

/// The autonomous-PSS/Tran-pair both-pairs refusal, verbatim from the
/// project validator's Tran-pair check (the autonomous analog of
/// [`EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION`]): the autonomous pair and
/// the Tran pair are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_PSS_AUTO_TRAN_MUTUAL_EXCLUSION: &str = "'pssAutoPeriod'/'tranStop' \
    are mutually exclusive; pssAutoPeriod/pssAutoTimeStep and tranStop/tranStep must not be \
    given together";

/// The HB/Tran-pair both-pairs refusal, verbatim from the project
/// validator's Tran-pair check (the HB analog of
/// [`EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION`]): the HB pair and the
/// Tran pair are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_HB_TRAN_MUTUAL_EXCLUSION: &str = "'hbPeriod'/'tranStop' are \
    mutually exclusive; hbPeriod/hbHarmonics and tranStop/tranStep must not be \
    given together";

/// The DC-quad/Tran-pair both-pairs refusal, verbatim from the
/// project validator's Tran-pair check (the DC analog of
/// [`EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION`]): the DC quad and the
/// Tran pair are mutually exclusive, naming both pairs.
pub(crate) const EXPERIMENT_DC_TRAN_MUTUAL_EXCLUSION: &str = "'dcSource'/'tranStop' are \
    mutually exclusive; dcSource/dcStart/dcStop/dcStep and tranStop/tranStep must not be \
    given together";

/// The driven-PSS/AC both-modes refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's AC check
/// (`experiment_validate_optional_ac_freq` in `icstudio-project`):
/// the driven pair and `acFreq` are mutually exclusive, naming
/// both modes (driven wording first).
pub(crate) const EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'acFreq' are \
    mutually exclusive; pssPeriod/pssTimeStep and acFreq must not be \
    given together";

/// The autonomous-PSS/AC both-modes refusal, verbatim from the
/// project validator's AC check (the autonomous analog of
/// [`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`]): the autonomous pair and
/// `acFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_PSS_AUTO_AC_MUTUAL_EXCLUSION: &str = "'pssAutoPeriod'/'acFreq' \
    are mutually exclusive; pssAutoPeriod/pssAutoTimeStep and acFreq must not be \
    given together";

/// The HB/AC both-modes refusal, verbatim from the project
/// validator's AC check (the HB analog of
/// [`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`]): the HB pair and
/// `acFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_HB_AC_MUTUAL_EXCLUSION: &str = "'hbPeriod'/'acFreq' are \
    mutually exclusive; hbPeriod/hbHarmonics and acFreq must not be \
    given together";

/// The DC-quad/AC both-modes refusal, verbatim from the project
/// validator's AC check (the DC analog of
/// [`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`]): the DC quad and
/// `acFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_DC_AC_MUTUAL_EXCLUSION: &str = "'dcSource'/'acFreq' are \
    mutually exclusive; dcSource/dcStart/dcStop/dcStep and acFreq must not be \
    given together";

/// The Tran-pair/AC both-modes refusal, verbatim from the project
/// validator's AC check (the Tran analog of
/// [`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`]): the Tran pair and
/// `acFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_TRAN_AC_MUTUAL_EXCLUSION: &str = "'tranStop'/'acFreq' are \
    mutually exclusive; tranStop/tranStep and acFreq must not be \
    given together";

/// The driven-PSS/Noise both-modes refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's Noise check
/// (`experiment_validate_optional_noise_freq` in `icstudio-project`):
/// the driven pair and `noiseFreq` are mutually exclusive, naming
/// both modes (driven wording first).
pub(crate) const EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION: &str = "'pssPeriod'/'noiseFreq' are \
    mutually exclusive; pssPeriod/pssTimeStep and noiseFreq must not be \
    given together";

/// The autonomous-PSS/Noise both-modes refusal, verbatim from the
/// project validator's Noise check (the autonomous analog of
/// [`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`]): the autonomous pair and
/// `noiseFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_PSS_AUTO_NOISE_MUTUAL_EXCLUSION: &str = "'pssAutoPeriod'/'noiseFreq' \
    are mutually exclusive; pssAutoPeriod/pssAutoTimeStep and noiseFreq must not be \
    given together";

/// The HB/Noise both-modes refusal, verbatim from the project
/// validator's Noise check (the HB analog of
/// [`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`]): the HB pair and
/// `noiseFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_HB_NOISE_MUTUAL_EXCLUSION: &str = "'hbPeriod'/'noiseFreq' are \
    mutually exclusive; hbPeriod/hbHarmonics and noiseFreq must not be \
    given together";

/// The DC-quad/Noise both-modes refusal, verbatim from the project
/// validator's Noise check (the DC analog of
/// [`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`]): the DC quad and
/// `noiseFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_DC_NOISE_MUTUAL_EXCLUSION: &str = "'dcSource'/'noiseFreq' are \
    mutually exclusive; dcSource/dcStart/dcStop/dcStep and noiseFreq must not be \
    given together";

/// The Tran-pair/Noise both-modes refusal, verbatim from the project
/// validator's Noise check (the Tran analog of
/// [`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`]): the Tran pair and
/// `noiseFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_TRAN_NOISE_MUTUAL_EXCLUSION: &str = "'tranStop'/'noiseFreq' are \
    mutually exclusive; tranStop/tranStep and noiseFreq must not be \
    given together";

/// The AC/Noise both-modes refusal, verbatim from the project
/// validator's Noise check (the AC analog of
/// [`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`]): `acFreq` and
/// `noiseFreq` are mutually exclusive, naming both modes.
pub(crate) const EXPERIMENT_AC_NOISE_MUTUAL_EXCLUSION: &str = "'acFreq'/'noiseFreq' are \
    mutually exclusive; acFreq and noiseFreq must not be \
    given together";

/// Stored-spec spelling of the PAC key group as it appears in the
/// mutual-exclusion refusals, verbatim from the project validator
/// (`experiment_validate_optional_pac_keys` in `icstudio-project`):
/// the legacy spelling (neither add-on key present) is kept
/// byte-identical when `pacAutonomous` and `pacSteps` are both
/// absent; a present `pacAutonomous` gains `/pacAutonomous` after
/// `pacInputSource`, and a present `pacSteps` gains `/pacSteps`
/// last (both present gain both segments in that order).
pub(crate) const EXPERIMENT_PAC_KEYS: &str = "pacPeriod/pacHarmonics/pacStartFrequency/\
    pacStopFrequency/pacPoints/pacInputSource";

/// The PAC key-group spelling with a present `pacAutonomous` key
/// (see [`EXPERIMENT_PAC_KEYS`]).
pub(crate) const EXPERIMENT_PAC_KEYS_WITH_AUTONOMOUS: &str = "pacPeriod/pacHarmonics/\
    pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource/pacAutonomous";

/// The PAC key-group spelling with a present `pacSteps` key (see
/// [`EXPERIMENT_PAC_KEYS`]).
pub(crate) const EXPERIMENT_PAC_KEYS_WITH_STEPS: &str = "pacPeriod/pacHarmonics/\
    pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource/pacSteps";

/// The PAC key-group spelling with both add-on keys present (see
/// [`EXPERIMENT_PAC_KEYS`]).
pub(crate) const EXPERIMENT_PAC_KEYS_WITH_AUTONOMOUS_AND_STEPS: &str = "pacPeriod/pacHarmonics/\
    pacStartFrequency/pacStopFrequency/pacPoints/pacInputSource/pacAutonomous/pacSteps";

/// The PAC key-group spelling for a spec with the autonomous key
/// present (`with_autonomous`) and/or the steps key present
/// (`with_steps`); neither present is the legacy spelling,
/// byte-identical.
pub(crate) fn pac_keys_spelling(with_autonomous: bool, with_steps: bool) -> &'static str {
    match (with_autonomous, with_steps) {
        (true, true) => EXPERIMENT_PAC_KEYS_WITH_AUTONOMOUS_AND_STEPS,
        (true, false) => EXPERIMENT_PAC_KEYS_WITH_AUTONOMOUS,
        (false, true) => EXPERIMENT_PAC_KEYS_WITH_STEPS,
        (false, false) => EXPERIMENT_PAC_KEYS,
    }
}

/// Stored-spec spelling of the PXF key group as it appears in the
/// mutual-exclusion refusals, verbatim from the project validator
/// (`experiment_validate_optional_pxf_keys` in `icstudio-project`):
/// the legacy spelling (neither add-on key present) is kept
/// byte-identical when `pxfAutonomous` and `pxfSteps` are both
/// absent; a present `pxfAutonomous` gains `/pxfAutonomous` after
/// `pxfPoints`, and a present `pxfSteps` gains `/pxfSteps` last
/// (both present gain both segments in that order).
pub(crate) const EXPERIMENT_PXF_KEYS: &str = "pxfPeriod/pxfHarmonics/pxfInputSources/\
    pxfStartFrequency/pxfStopFrequency/pxfPoints";

/// The PXF key-group spelling with a present `pxfAutonomous` key
/// (see [`EXPERIMENT_PXF_KEYS`]).
pub(crate) const EXPERIMENT_PXF_KEYS_WITH_AUTONOMOUS: &str = "pxfPeriod/pxfHarmonics/\
    pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/pxfAutonomous";

/// The PXF key-group spelling with a present `pxfSteps` key (see
/// [`EXPERIMENT_PXF_KEYS`]).
pub(crate) const EXPERIMENT_PXF_KEYS_WITH_STEPS: &str = "pxfPeriod/pxfHarmonics/\
    pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/pxfSteps";

/// The PXF key-group spelling with both add-on keys present (see
/// [`EXPERIMENT_PXF_KEYS`]).
pub(crate) const EXPERIMENT_PXF_KEYS_WITH_AUTONOMOUS_AND_STEPS: &str = "pxfPeriod/pxfHarmonics/\
    pxfInputSources/pxfStartFrequency/pxfStopFrequency/pxfPoints/pxfAutonomous/pxfSteps";

/// The PXF key-group spelling for a spec with the autonomous key
/// present (`with_autonomous`) and/or the steps key present
/// (`with_steps`); neither present is the legacy spelling,
/// byte-identical.
pub(crate) fn pxf_keys_spelling(with_autonomous: bool, with_steps: bool) -> &'static str {
    match (with_autonomous, with_steps) {
        (true, true) => EXPERIMENT_PXF_KEYS_WITH_AUTONOMOUS_AND_STEPS,
        (true, false) => EXPERIMENT_PXF_KEYS_WITH_AUTONOMOUS,
        (false, true) => EXPERIMENT_PXF_KEYS_WITH_STEPS,
        (false, false) => EXPERIMENT_PXF_KEYS,
    }
}

/// Stored-spec spelling of the PNoise key group as it appears in
/// the mutual-exclusion refusals, verbatim from the project
/// validator (`experiment_validate_optional_pnoise_keys` in
/// `icstudio-project`): the legacy spelling is kept byte-identical
/// when no add-on key is present; each present add-on key gains its
/// segment in group order -- `/pnoiseInputSource`, then
/// `/pnoiseConversionSideband` (the referral keys, after
/// `pnoiseFreq`), then `/pnoiseAutonomous`, then `/pnoiseSteps`
/// (last).
pub(crate) const EXPERIMENT_PNOISE_KEYS: &str = "pnoisePeriod/pnoiseHarmonics/pnoiseFreq";

/// The PNoise key-group spelling for a spec, gaining each present
/// add-on segment in group order (referral keys after `pnoiseFreq`,
/// then autonomous, then steps last); no add-on present is the
/// legacy spelling byte-identical.
pub(crate) fn pnoise_keys_spelling(
    with_input_source: bool,
    with_conversion_sideband: bool,
    with_autonomous: bool,
    with_steps: bool,
) -> String {
    let mut spelling = EXPERIMENT_PNOISE_KEYS.to_string();
    if with_input_source {
        spelling.push_str("/pnoiseInputSource");
    }
    if with_conversion_sideband {
        spelling.push_str("/pnoiseConversionSideband");
    }
    if with_autonomous {
        spelling.push_str("/pnoiseAutonomous");
    }
    if with_steps {
        spelling.push_str("/pnoiseSteps");
    }
    spelling
}

/// The both-modes mutual-exclusion refusal shared by the direct
/// `experiment.*` handlers and the saved-experiment synthesis,
/// verbatim from the project validator's PAC/PXF/PNoise checks
/// (`experiment_validate_optional_pac_keys`,
/// `experiment_validate_optional_pxf_keys`, and
/// `experiment_validate_optional_pnoise_keys` in
/// `icstudio-project`): `'<first>'/'<second>' are mutually
/// exclusive; <first group> and <second group> must not be given
/// together`, naming both modes (the first-named mode's wording
/// first). The PAC/PXF/PNoise group spellings are the
/// [`pac_keys_spelling`]/[`pxf_keys_spelling`]/
/// [`pnoise_keys_spelling`] forms, so a present steps key gains
/// its `/pacSteps`/`/pxfSteps`/`/pnoiseSteps` suffix in the
/// refusal exactly as the validator spells it, while an absent
/// steps key keeps the legacy spelling byte-identical.
pub(crate) fn experiment_mutual_exclusion_refusal(
    first: &str,
    first_group: &str,
    second: &str,
    second_group: &str,
) -> String {
    format!(
        "'{first}'/'{second}' are mutually exclusive; {first_group} and {second_group} must not be given together"
    )
}

/// Derives the autonomous-PSS fixed step count from a period and its
/// step divisor: `steps = round(period / time_step)` as `u32` (the
/// count [`SimulationRequest::pss_autonomous`] carries). The raw
/// ratio must be at least 2 before rounding -- mirroring the CLI and
/// UI `pss-auto` helpers, so a ratio of 1.6 (rounding to 2) is still
/// refused -- and the rounded count must fit in `u32`. Both refusals
/// name the two fields (`period_name`/`time_step_name`, so the same
/// helper serves `simulate`'s `period`/`timeStep` and the
/// experiments' `pssAutoPeriod`/`pssAutoTimeStep`) and echo both
/// values and the ratio. This is the sole steps-validation logic for
/// autonomous PSS in this crate; callers have already validated each
/// input as a finite positive number.
fn pss_autonomous_steps_per_period(
    period: f64,
    time_step: f64,
    period_name: &str,
    time_step_name: &str,
) -> Result<u32, String> {
    let ratio = period / time_step;
    let steps = ratio.round();
    if ratio < 2.0 {
        return Err(format!(
            "invalid '{period_name}'/'{time_step_name}': round(period/timeStep)={steps} \
             steps per period is below the minimum 2 (ratio {ratio}) \
             (period={period}, timeStep={time_step})"
        ));
    }
    if !steps.is_finite() || steps > f64::from(u32::MAX) {
        return Err(format!(
            "invalid '{period_name}'/'{time_step_name}': round(period/timeStep)={steps} \
             steps per period exceeds the maximum {} (ratio {ratio}) \
             (period={period}, timeStep={time_step})",
            u32::MAX
        ));
    }
    Ok(steps as u32)
}

/// The periodic measure mode selected by an `experiment.*` call's
/// optional arguments: the driven PSS pair (`pssPeriod`/`pssTimeStep`,
/// a given stimulus period on a fixed step grid), the autonomous PSS
/// pair (`pssAutoPeriod`/`pssAutoTimeStep`, an initial period guess
/// plus a step divisor whose count is derived once at validation), the
/// harmonic-balance pair (`hbPeriod`/`hbHarmonics`, a stimulus
/// period plus a retained harmonic count), the DC-sweep quad
/// (`dcSource`/`dcStart`/`dcStop`/`dcStep`, a named independent source
/// swept from `dcStart` to `dcStop`), or the transient pair
/// (`tranStop`/`tranStep`, a fixed-step transient to `tranStop` in
/// `tranStep` increments), the single-frequency AC argument
/// (`acFreq`, the node voltage magnitude at that one frequency), the
/// single-frequency noise argument (`noiseFreq`, the
/// output-referred noise density in V/sqrt(Hz) at that one
/// frequency), the periodic-AC group
/// (`pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`
/// required together, with the optional `pacInputSource`, measuring
/// the `k = 0` sideband magnitude at the first input frequency), or
/// the periodic-transfer-functions group
/// (`pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/`pxfStopFrequency`/`pxfPoints`
/// required together, measuring the first probe's `k = 0` sideband
/// magnitude at the first input frequency), or the
/// periodic-noise group (`pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq`
/// required together, measuring the periodic noise density at
/// `pnoiseFreq`).
/// All ten are mutually
/// exclusive by construction ([`optional_experiment_pss`] refuses any
/// two together), so one enum value carries whichever is present.
#[derive(Debug, Clone, PartialEq)]
enum ExperimentPss {
    /// Driven PSS: `period`/`time_step` in seconds.
    Driven {
        /// Stimulus period in seconds.
        period: f64,
        /// Fixed integration step in seconds.
        time_step: f64,
    },
    /// Autonomous PSS: initial `period` guess in seconds, the step
    /// divisor it was given with, and the derived fixed step count.
    Autonomous {
        /// Initial period guess in seconds (the period is solved).
        period: f64,
        /// Step divisor in seconds (`round(period / time_step)` steps).
        time_step: f64,
        /// Fixed steps per period, `round(period / time_step)`.
        steps_per_period: u32,
    },
    /// Harmonic balance: stimulus `period` in seconds and the retained
    /// harmonic `harmonics` count (the core HB cap, 1..=10).
    Hb {
        /// Stimulus period in seconds.
        period: f64,
        /// Retained harmonics, 1..=[`MAX_HB_HARMONICS`].
        harmonics: usize,
    },
    /// DC sweep: the named independent source swept from `start` to
    /// `stop` in `step` increments (volts; `step` positive,
    /// `stop >= start`, at most the core's sweep-point limit). The
    /// source is the caller's schematic instance name; it is resolved
    /// to the flattened bound element name per evaluation (see
    /// `bound_experiment_analysis`).
    Dc {
        /// Independent source instance name (`dcSource`).
        source: String,
        /// First swept value (`dcStart`).
        start: f64,
        /// Last swept value (`dcStop`).
        stop: f64,
        /// Sweep increment (`dcStep`), finite and positive.
        step: f64,
    },
    /// Transient: a fixed-step transient from 0 to `stop` seconds in
    /// `step` increments (both finite and positive, with the step
    /// count `round(stop / step)` inside the core transient range).
    /// No source resolution is needed (the transient stamps every
    /// source's waveform; cf. the DC source binding in
    /// `bound_experiment_analysis`, which passes this analysis
    /// through unchanged).
    Tran {
        /// Last simulated time in seconds (`tranStop`).
        stop: f64,
        /// Fixed step in seconds (`tranStep`), finite and positive.
        step: f64,
    },
    /// Single-frequency AC: the node voltage magnitude at `freq`
    /// hertz (finite and positive). The run is the single-point AC
    /// sweep `start == stop == freq` with one point (see
    /// [`ac_node_magnitude`]'s single-point bound); no source
    /// resolution is needed (the AC analysis stamps every source's
    /// stored phasor; cf. the DC source binding in
    /// `bound_experiment_analysis`, which passes this analysis
    /// through unchanged).
    Ac {
        /// Frequency in hertz (`acFreq`), finite and positive.
        freq: f64,
    },
    /// Single-frequency noise: the output-referred noise density
    /// (V/sqrt(Hz), [`noise_node_density`]) at the measure node at
    /// `freq` hertz (finite and positive). The run is the
    /// single-point noise sweep `start == stop == freq` with one
    /// point whose output node is the measure node (see
    /// [`experiment_analysis`]'s single-point bound); the input
    /// source keeps the core default (the first independent source).
    Noise {
        /// Frequency in hertz (`noiseFreq`), finite and positive.
        freq: f64,
    },
    /// Periodic AC (PAC): the `k = 0` sideband magnitude at the
    /// measure node at the first input frequency (`start`, in hertz;
    /// [`pac_k0_node_magnitude`]), about the LO trajectory at
    /// `period` (seconds, finite and positive) truncated to
    /// `harmonics` sidebands each way (1..=10): the harmonic-balance
    /// trajectory (`steps` 0, the legacy default) or a PSS shooting
    /// trajectory (`steps` > 0, steps per LO period). The five
    /// required keys are given together; `input_source` is the
    /// caller's schematic instance name (or its bound element name),
    /// kept exactly as typed and resolved per evaluation (see
    /// `bound_experiment_analysis`), with an absent, empty, or
    /// whitespace-only `pacInputSource` selecting the core default
    /// (the first independent source, filled in by the core
    /// `resolve`).
    Pac {
        /// LO period in seconds (`pacPeriod`), finite and positive.
        period: f64,
        /// Retained sidebands each way (`pacHarmonics`), 1..=10.
        harmonics: usize,
        /// Input source instance/bound name (`pacInputSource`), or
        /// the empty string for the core default.
        input_source: String,
        /// First input frequency in hertz (`pacStartFrequency`),
        /// finite and positive; the measure is taken here.
        start: f64,
        /// Last input frequency in hertz (`pacStopFrequency`),
        /// finite and positive, at least `start`.
        stop: f64,
        /// Input-frequency points (`pacPoints`), 1..=64.
        points: usize,
        /// Trajectory steps per LO period (`pacSteps`): 0 (absent or
        /// explicit 0) is the HB trajectory; > 0 (in
        /// `4*pacHarmonics+1..=20000`) is a PSS trajectory.
        steps: usize,
        /// Autonomous trajectory selection (`pacAutonomous`):
        /// `true` selects the autonomous-PSS shooting trajectory
        /// at `steps` (required > 0, refused at validation when
        /// absent/`0`), with `period` only the initial-period
        /// GUESS (the core solves the period; the measure helper
        /// reads the autonomous summary unchanged). `false`
        /// (absent or explicit) is the legacy HB/driven-PSS
        /// behaviour byte-identically.
        autonomous: bool,
    },
    /// Periodic transfer functions (PXF): the first probe's `k = 0`
    /// sideband magnitude at the measure node at the first input
    /// frequency (`start`, in hertz;
    /// [`pxf_first_k0_node_magnitude`]), about the LO trajectory at
    /// `period` (seconds, finite and positive)
    /// truncated to `harmonics` sidebands each way (1..=10): the
    /// harmonic-balance trajectory (`steps` 0, the legacy default)
    /// or a PSS shooting trajectory (`steps` > 0, steps per LO
    /// period). The six
    /// required keys are given together; `input_sources` are the
    /// caller's schematic instance names (or their bound element
    /// names), kept exactly as typed, in list order, and resolved
    /// per evaluation (see `bound_experiment_analysis`). There is
    /// no default probe: `input_sources` must name 1..=8 distinct
    /// non-blank independent sources, refused by name while
    /// validating (the pure-value mirror in
    /// [`optional_experiment_pss`]).
    Pxf {
        /// LO period in seconds (`pxfPeriod`), finite and positive.
        period: f64,
        /// Retained sidebands each way (`pxfHarmonics`), 1..=10.
        harmonics: usize,
        /// Probe source instance/bound names (`pxfInputSources`), in
        /// list order; the measure reads the first entry's `k = 0`
        /// column.
        input_sources: Vec<String>,
        /// First input frequency in hertz (`pxfStartFrequency`),
        /// finite and positive; the measure is taken here.
        start: f64,
        /// Last input frequency in hertz (`pxfStopFrequency`),
        /// finite and positive, at least `start`.
        stop: f64,
        /// Input-frequency points per probe (`pxfPoints`), 1..=64.
        points: usize,
        /// Trajectory steps per LO period (`pxfSteps`): 0 (absent or
        /// explicit 0) is the HB trajectory; > 0 (in
        /// `4*pxfHarmonics+1..=20000`) is a PSS trajectory.
        steps: usize,
        /// Autonomous trajectory selection (`pxfAutonomous`): the
        /// PAC arm's rule (one shared autonomous trajectory for
        /// every probe column; `period` is the guess).
        autonomous: bool,
    },
    /// Periodic noise (PNoise): the periodic noise density
    /// (V/sqrt(Hz), [`pnoise_node_density`]) at the measure node at
    /// `freq` hertz ([`experiment_analysis`]'s single-point bound),
    /// about the LO trajectory at `period`
    /// (seconds, finite and positive) truncated to `harmonics`
    /// sidebands each way (1..=10): the harmonic-balance trajectory
    /// (`steps` 0, the legacy default) or a PSS shooting trajectory
    /// (`steps` > 0, steps per LO period). The three required keys are
    /// given together; the run's output node is the measure node
    /// (see [`experiment_analysis`]).
    /// The density is the same full flicker-inclusive density
    /// as `simulate` pnoise at the `NoiseParameters` defaults
    /// (MOSFET flicker under the POST convention, KF = 1e-25
    /// representative, not process data; resistor and diode
    /// flicker zero; capacitor/inductor/Verilog-A excluded by
    /// name). With referral on (`input_source` present) the measure
    /// is instead the pair-referred density
    /// (`pnoise_referred_density`, sqrt of the referred PSD in
    /// probe-referred units: V/sqrt(Hz) for a voltage-source probe,
    /// A/sqrt(Hz) for a current-source probe) at the derived
    /// `f_in = freq - conversion_sideband * f0`.
    Pnoise {
        /// LO period in seconds (`pnoisePeriod`), finite and positive.
        period: f64,
        /// Retained sidebands each way (`pnoiseHarmonics`), 1..=10.
        harmonics: usize,
        /// Output frequency in hertz (`pnoiseFreq`), finite and
        /// positive; the density is measured here.
        freq: f64,
        /// Trajectory steps per LO period (`pnoiseSteps`): 0
        /// (absent or explicit 0) is the HB trajectory; > 0 (in
        /// `4*pnoiseHarmonics+1..=20000`) is a PSS trajectory.
        steps: usize,
        /// Referral probe instance/bound name (`pnoiseInputSource`),
        /// or `None` for referral off (the legacy output-density
        /// measure). Kept exactly as typed and resolved per
        /// evaluation (see `bound_experiment_analysis`); a blank
        /// probe is refused at validation (the landed validator
        /// split: referral has no default probe).
        input_source: Option<String>,
        /// Conversion sideband (`pnoiseConversionSideband`): absent
        /// is the carrier `0` (with a probe, the explicit-0 and
        /// omitted spellings build the identical analysis); with
        /// referral off it is `0`.
        conversion_sideband: i32,
        /// Autonomous trajectory selection (`pnoiseAutonomous`):
        /// the PAC arm's rule; composes with input referral (the
        /// derived axis is guarded at the solved `f0` in the core).
        autonomous: bool,
    },
}

/// Reads the paired optional periodic-measure arguments of the
/// `experiment.*` tools: the driven `pssPeriod`/`pssTimeStep` pair,
/// the mutually exclusive autonomous `pssAutoPeriod`/`pssAutoTimeStep`
/// pair, and the mutually exclusive harmonic-balance
/// `hbPeriod`/`hbHarmonics` pair. All pairs absent is `None` (the
/// legacy operating-point measure, byte-identical behaviour and run
/// identity). The check order mirrors the project validator exactly:
/// the driven pair's presence pairing (exactly one present refused
/// naming the missing partner, before either value -- mirroring
/// [`optional_supply`]) and values first, then the driven/autonomous
/// mutual exclusion (any driven key with any autonomous key refused
/// naming both pairs, [`EXPERIMENT_PSS_MUTUAL_EXCLUSION`], before the
/// autonomous pair's own pairing or values), then the autonomous
/// pair's presence pairing and values (including its derived step
/// count), then the PSS/HB mutual exclusions (any driven key with
/// any HB key refused naming the driven and HB pairs
/// ([`EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION`]), or any autonomous key
/// with any HB key refused naming the autonomous and HB pairs
/// ([`EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION`]), before the HB
/// pair's own pairing or values), then the HB pair's presence
/// pairing, `hbPeriod` as a finite positive number
/// ([`required_positive_finite_number`]), and `hbHarmonics` as a
/// bounded integer ([`required_hb_harmonics_for`], the same helper
/// the `simulate` `hb` arm uses). Each present PSS/HB period or step
/// value must be a finite positive number (wrong-typed including a
/// present `null`, non-finite such as `1e999`, or at/below zero is
/// `-32602` naming the field, mirroring `simulate`'s PSS/HB
/// validation), and the autonomous pair additionally derives its
/// step count through [`pss_autonomous_steps_per_period`] (the same
/// helper the `simulate` `pss-auto` arm uses). Finally the DC-sweep
/// quad: any DC key with any driven key (driven wording first),
/// autonomous key, or HB key is refused naming both pairs
/// ([`EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION`] and analogs), before the
/// DC quad's own pairing; the quad is all-or-none (the first present
/// key requires the first missing key, in `dcSource`/`dcStart`/
/// `dcStop`/`dcStep` order); then `dcSource` as a non-empty string
/// (the [`optional_supply`] precedent), `dcStart`/`dcStop` as finite
/// signed numbers ([`required_finite_number`], no positivity), and
/// `dcStep` finite and positive, with `dcStop >= dcStart` and the
/// accumulation-and-clamp point count at most the core's 10000-point
/// safety limit ([`dc_sweep_point_count_exceeds`]), mirroring the
/// project validator's DC-quad check exactly. Finally the transient
/// pair: any Tran key with any driven key (driven wording first),
/// autonomous key, HB key, or DC key is refused naming both modes
/// ([`EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION`] and analogs), before the
/// Tran pair's own pairing; the pair is all-or-none (exactly one
/// present refused naming the missing partner); then `tranStop` and
/// `tranStep` as finite positive numbers
/// ([`required_positive_finite_number`]), with the step count
/// `round(tranStop / tranStep)` inside the core transient range
/// (at least 1 and at most 10000000 steps, the `transient_waveforms`
/// bound in `icstudio-spice`), mirroring the project validator's
/// Tran-pair check exactly. Finally the single-frequency AC
/// argument: `acFreq` with any driven key (driven wording first),
/// autonomous key, HB key, DC key, or Tran key is refused naming
/// both modes ([`EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION`] and analogs),
/// before the `acFreq` value; then `acFreq` as a finite positive
/// number ([`required_positive_finite_number`], mirroring the
/// core AC sweep bounds in `ac_frequencies`), mirroring the project
/// validator's AC check exactly. Finally the single-frequency
/// noise argument: `noiseFreq` with any driven key (driven wording
/// first), autonomous key, HB key, DC key, Tran key, or AC key is
/// refused naming both modes
/// ([`EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION`] and analogs), before the
/// `noiseFreq` value; then `noiseFreq` as a finite positive number
/// ([`required_positive_finite_number`], mirroring the core noise
/// frequency bounds in `ac_frequencies`, with no frequency cap),
/// mirroring the project validator's Noise check exactly. Finally
/// the periodic-AC group: any PAC key (`pacPeriod`, `pacHarmonics`,
/// `pacStartFrequency`, `pacStopFrequency`, `pacPoints`, the
/// optional `pacInputSource`, the optional `pacAutonomous`, or the
/// optional `pacSteps`) with any
/// driven key (driven wording
/// first), autonomous key, HB key, DC key, Tran key, AC key, or
/// `noiseFreq` is refused naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs), before the
/// PAC grouping or any PAC value; then the five required keys are
/// all-or-none (the first present key -- `pacInputSource`,
/// `pacAutonomous`, or `pacSteps` alone counting as present and
/// naming itself --
/// requires the first
/// missing required key, in
/// `pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`
/// order); then `pacPeriod`, `pacStartFrequency`, and
/// `pacStopFrequency` as finite positive numbers
/// ([`required_positive_finite_number`]), `pacHarmonics` as a bounded
/// integer 1..=10 ([`required_hb_harmonics_for`]), and `pacPoints` as
/// a bounded integer 1..=64 ([`required_bounded_integer_for`]); then
/// the optional `pacInputSource` as a string (any string, including
/// empty or whitespace-only, is accepted and kept exactly as typed;
/// absent, empty, or whitespace-only selects the core default first
/// independent source at run time); then the progression
/// bound `pacStopFrequency >= pacStartFrequency` (the validator's
/// wording); then the autonomous sub-stage (the landed validator's
/// order: `pacAutonomous` as an optional boolean through
/// [`experiment_autonomous_bool`], then the steps-required rule
/// through [`experiment_autonomous_steps_required`] -- `true`
/// without `pacSteps > 0` present is `-32602` in the validator's
/// wording adapted to the direct path; this direct path carries
/// no PAC DC-crossing mirror to skip, the core owning that bound
/// at run time and the rho guard at the solved period when
/// autonomous); then, last within the PAC stage, the optional
/// `pacSteps` trajectory steps
/// ([`optional_experiment_trajectory_steps`]: absent or 0 is the HB
/// trajectory, > 0 (range `4*pacHarmonics+1..=20000`, floor
/// deferred to the core when autonomous) a PSS trajectory),
/// mirroring the project validator's PAC check exactly.
/// Finally the periodic-transfer-functions group: any PXF key
/// (`pxfPeriod`, `pxfHarmonics`, `pxfInputSources`,
/// `pxfStartFrequency`, `pxfStopFrequency`, `pxfPoints`, the
/// optional `pxfAutonomous`, or the optional `pxfSteps`) with any
/// driven key (driven wording first), autonomous key, HB key, DC
/// key, Tran key, AC key, `noiseFreq`, or any PAC key is refused
/// naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs), before the
/// PXF grouping or any PXF value; then the six required keys are
/// all-or-none (the first present key requires the first missing
/// key, in
/// `pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/`pxfStopFrequency`/`pxfPoints`
/// order); then the values in the validator's order: `pxfPeriod`
/// as a finite positive number
/// ([`required_positive_finite_number`]), `pxfHarmonics` as a
/// bounded integer 1..=10 ([`required_hb_harmonics_for`]),
/// `pxfInputSources` as an array of non-blank source-name strings
/// (the shape discipline of [`required_pxf_input_sources`],
/// generalized to this key), extended with the validator's
/// pure-value mirrors: at most 8 entries and no duplicate probe
/// (verbatim equality), refused with the validator's wordings;
/// `pxfStartFrequency`/`pxfStopFrequency` as finite positive
/// numbers ([`required_positive_finite_number`]); `pxfPoints` as a
/// bounded integer 1..=64 ([`required_bounded_integer_for`]); then
/// the progression bound `pxfStopFrequency >= pxfStartFrequency`
/// (the validator's wording); then the validator's mirrored
/// DC-crossing rejection (the swept log-spaced input frequencies
/// reconstructed exactly as the core `ac_frequencies` builds them,
/// refused when any lands on `f_in + k*f0 = 0` within the core
/// relative tolerance `1e-9`) -- SKIPPED when `pxfAutonomous` is
/// `true` (peeked: the guess-period crossing is meaningless once
/// the core solves the period, and the core's rho guard at the
/// solved period owns it; a wrong-typed autonomous value is not
/// `true`, so the mirror still runs and wins over the autonomous
/// shape refusal, the validator's precedence); then the
/// autonomous sub-stage (`pxfAutonomous` optional boolean, then
/// the steps-required rule, [`experiment_autonomous_bool`]/
/// [`experiment_autonomous_steps_required`]); then, last within
/// the PXF stage, the optional `pxfSteps` trajectory steps
/// ([`optional_experiment_trajectory_steps`]: absent or 0 is the HB
/// trajectory, > 0 (range `4*pxfHarmonics+1..=20000`, floor
/// deferred to the core when autonomous) a PSS trajectory; `pxfSteps`
/// alone counts as PXF presence for the mutual exclusions and
/// names itself against the first missing required key),
/// mirroring the project validator's PXF check
/// (`experiment_validate_optional_pxf_keys`) exactly.
/// Finally the periodic-noise group: any PNoise key
/// (`pnoisePeriod`, `pnoiseHarmonics`, `pnoiseFreq`, the optional
/// referral keys `pnoiseInputSource`/`pnoiseConversionSideband`,
/// the optional `pnoiseAutonomous`, or the optional `pnoiseSteps`)
/// with any
/// driven key (driven wording first), autonomous key, HB key, DC
/// key, Tran key, AC key, `noiseFreq`, any PAC key, or any PXF key
/// is refused naming both modes
/// ([`experiment_mutual_exclusion_refusal`] and analogs), before
/// the PNoise grouping or any PNoise value; then the three
/// required keys are all-or-none (the first present key requires
/// the first missing key, in `pnoisePeriod`/`pnoiseHarmonics`/
/// `pnoiseFreq` order, a referral or steps key alone naming itself);
/// then the values in the validator's order:
/// `pnoisePeriod` and `pnoiseFreq` as finite positive numbers
/// ([`required_positive_finite_number`]) with `pnoiseHarmonics` as
/// a bounded integer 1..=10 ([`required_hb_harmonics_for`]) between
/// them; then the validator's mirrored DC-crossing rejection (the
/// single output frequency refused when it lands on
/// `f + k*f0 = 0` within the core relative tolerance `1e-9`) --
/// SKIPPED when `pnoiseAutonomous` is `true` (peeked, the PXF
/// stage's rule); then the referral sub-stage (the landed
/// validator's order):
/// `pnoiseInputSource` as a string, non-blank refused as a
/// pure value (referral has no default probe, unlike
/// `pacInputSource`); `pnoiseConversionSideband` as a signed
/// integer through [`optional_i32`] (absent = carrier `0`), in
/// `-10..=10` and `|κ| <= pnoiseHarmonics` (the validator's
/// wordings, parsed rendering); a nonzero sideband without a probe
/// refused by name (an explicit `0` without a probe stays valid,
/// the carrier referral-off pair, exactly as the validator and
/// core pair rules); then, with a probe, the derived
/// `f_in = pnoiseFreq - κ*f0` finite-and-positive bound (unchanged
/// when autonomous -- the landed validator keeps it) and the
/// derived-axis DC-crossing mirror (exact core tolerance/formula;
/// SKIPPED when `pnoiseAutonomous` is `true`); then the autonomous
/// sub-stage (`pnoiseAutonomous` optional boolean, then the
/// steps-required rule); then, last within the PNoise stage, the
/// optional `pnoiseSteps` trajectory steps
/// ([`optional_experiment_trajectory_steps`]: absent or 0 is the
/// HB trajectory, > 0 (range `4*pnoiseHarmonics+1..=20000`, floor
/// deferred to the core when autonomous) a PSS trajectory; `pnoiseSteps`
/// alone counts as PNoise presence for the mutual exclusions and
/// names itself against the first missing required key),
/// mirroring the project validator's PNoise check
/// (`experiment_validate_optional_pnoise_keys`) exactly.
/// NOT mirrored here (core-at-run, needing the bound circuit): the
/// graded total work cap and the probe-existence check (each named
/// probe must be an independent source of the bound circuit), and
/// the PNoise graded work/block caps.
/// Callers validate this before the active-project check, exactly like
/// `temperatureCelsius`.
fn optional_experiment_pss(object: &JsonValue) -> Result<Option<ExperimentPss>, String> {
    let driven = match (object.get("pssPeriod"), object.get("pssTimeStep")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(
                "'pssPeriod' requires 'pssTimeStep'; pssPeriod and pssTimeStep must be \
                 given together"
                    .to_string(),
            );
        }
        (None, Some(_)) => {
            return Err(
                "'pssTimeStep' requires 'pssPeriod'; pssPeriod and pssTimeStep must be \
                 given together"
                    .to_string(),
            );
        }
        (Some(_), Some(_)) => Some(()),
    };
    // The driven pair is validated first (pairing above, values
    // here), then the mutual exclusion, then the autonomous pair --
    // the project validator's ordering
    // (`experiment_validate_optional_pss_auto_pair` runs immediately
    // after the driven-pair check), mirrored so a direct call and a
    // saved spec refuse with the same first error.
    let driven_values = match driven {
        Some(()) => Some(ExperimentPss::Driven {
            period: required_positive_finite_number(object, "pssPeriod")?,
            time_step: required_positive_finite_number(object, "pssTimeStep")?,
        }),
        None => None,
    };
    if driven_values.is_some()
        && (object.get("pssAutoPeriod").is_some() || object.get("pssAutoTimeStep").is_some())
    {
        return Err(EXPERIMENT_PSS_MUTUAL_EXCLUSION.to_string());
    }
    let autonomous = match (object.get("pssAutoPeriod"), object.get("pssAutoTimeStep")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(
                "'pssAutoPeriod' requires 'pssAutoTimeStep'; pssAutoPeriod and \
                 pssAutoTimeStep must be given together"
                    .to_string(),
            );
        }
        (None, Some(_)) => {
            return Err(
                "'pssAutoTimeStep' requires 'pssAutoPeriod'; pssAutoPeriod and \
                 pssAutoTimeStep must be given together"
                    .to_string(),
            );
        }
        (Some(_), Some(_)) => Some(()),
    };
    let autonomous_values = match autonomous {
        Some(()) => {
            let period = required_positive_finite_number(object, "pssAutoPeriod")?;
            let time_step = required_positive_finite_number(object, "pssAutoTimeStep")?;
            let steps_per_period = pss_autonomous_steps_per_period(
                period,
                time_step,
                "pssAutoPeriod",
                "pssAutoTimeStep",
            )?;
            Some(ExperimentPss::Autonomous {
                period,
                time_step,
                steps_per_period,
            })
        }
        None => None,
    };
    // The PSS/HB mutual exclusions, mirroring the project validator's
    // HB-pair check (which runs immediately after the autonomous-pair
    // check): any PSS pair validated above together with any HB key
    // is refused naming the PSS and HB pairs, before the HB pair's
    // own pairing or values. A driven key names the driven/HB
    // wording; an autonomous-only spec names the autonomous analog.
    let hb_present = object.get("hbPeriod").is_some() || object.get("hbHarmonics").is_some();
    if hb_present && driven_values.is_some() {
        return Err(EXPERIMENT_PSS_HB_MUTUAL_EXCLUSION.to_string());
    }
    if hb_present && autonomous_values.is_some() {
        return Err(EXPERIMENT_PSS_AUTO_HB_MUTUAL_EXCLUSION.to_string());
    }
    let hb = match (object.get("hbPeriod"), object.get("hbHarmonics")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(
                "'hbPeriod' requires 'hbHarmonics'; hbPeriod and hbHarmonics must be \
                 given together"
                    .to_string(),
            );
        }
        (None, Some(_)) => {
            return Err(
                "'hbHarmonics' requires 'hbPeriod'; hbPeriod and hbHarmonics must be \
                 given together"
                    .to_string(),
            );
        }
        (Some(_), Some(_)) => Some(()),
    };
    let hb_values = match hb {
        Some(()) => {
            let period = required_positive_finite_number(object, "hbPeriod")?;
            let harmonics = required_hb_harmonics_for(object, "hbHarmonics")?;
            Some(ExperimentPss::Hb { period, harmonics })
        }
        None => None,
    };
    // The DC-quad mutual exclusions, mirroring the project validator's
    // DC-quad check (which runs immediately after the HB-pair check):
    // any DC key together with any key of a pair validated above is
    // refused naming both pairs, driven wording first, before the DC
    // quad's own pairing or values. A present pair that was invalid
    // already refused above (its pairing/values stage), so presence
    // here is exactly the validated-value presence.
    let dc_keys = [
        ("dcSource", object.get("dcSource")),
        ("dcStart", object.get("dcStart")),
        ("dcStop", object.get("dcStop")),
        ("dcStep", object.get("dcStep")),
    ];
    let dc_present = dc_keys.iter().any(|(_, value)| value.is_some());
    if dc_present && driven_values.is_some() {
        return Err(EXPERIMENT_PSS_DC_MUTUAL_EXCLUSION.to_string());
    }
    if dc_present && autonomous_values.is_some() {
        return Err(EXPERIMENT_PSS_AUTO_DC_MUTUAL_EXCLUSION.to_string());
    }
    if dc_present && hb_values.is_some() {
        return Err(EXPERIMENT_HB_DC_MUTUAL_EXCLUSION.to_string());
    }
    let mut dc_values: Option<ExperimentPss> = None;
    if dc_present {
        // The all-or-none grouping, mirroring the project validator: the
        // first present key requires the first missing key (in
        // dcSource/dcStart/dcStop/dcStep order), before any DC value.
        if dc_keys.iter().any(|(_, value)| value.is_none()) {
            let present = dc_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a DC key is present");
            let missing = dc_keys
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a DC key is missing");
            return Err(format!(
                "'{present}' requires '{missing}'; dcSource, dcStart, dcStop and dcStep must be \
             given together"
            ));
        }
        // All four present: `dcSource` as a non-empty string (the
        // `optional_supply` precedent: wrong-typed, then empty), then the
        // signed finite endpoints, then the finite positive step, then
        // the progression and point-count bounds (the project validator's
        // DC-quad value order).
        let dc_source_value = object.get("dcSource").expect("all DC keys present");
        let source = dc_source_value
            .as_str()
            .filter(|source| !source.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                if dc_source_value.as_str().is_some() {
                    "'dcSource' must be a non-empty string".to_string()
                } else {
                    "'dcSource' must be a string".to_string()
                }
            })?;
        let start = required_finite_number(object, "dcStart")?;
        let stop = required_finite_number(object, "dcStop")?;
        let step = required_finite_number(object, "dcStep")?;
        if step <= 0.0 {
            return Err(format!("'dcStep' must be positive, found '{step}'"));
        }
        if stop < start {
            return Err(format!(
                "'dcStop' must be greater than or equal to 'dcStart' for a positive \
             'dcStep', found dcStart '{start}' and dcStop '{stop}'"
            ));
        }
        if dc_sweep_point_count_exceeds(start, stop, step) {
            return Err(format!(
                "'dcStart'/'dcStop'/'dcStep' DC sweep must not exceed 10000 points, \
             found dcStart '{start}', dcStop '{stop}', dcStep '{step}'"
            ));
        }
        dc_values = Some(ExperimentPss::Dc {
            source,
            start,
            stop,
            step,
        });
    }
    // The Tran-pair mutual exclusions, mirroring the project
    // validator's Tran-pair check (which runs immediately after the
    // DC-quad check): any Tran key together with any key of a mode
    // validated above is refused naming both modes, driven wording
    // first, before the Tran pair's own pairing or values. A present
    // prior mode that was invalid already refused above (its
    // pairing/values stage), so validated-value presence here is
    // exactly the prior mode's presence.
    let tran_present = object.get("tranStop").is_some() || object.get("tranStep").is_some();
    if tran_present && driven_values.is_some() {
        return Err(EXPERIMENT_PSS_TRAN_MUTUAL_EXCLUSION.to_string());
    }
    if tran_present && autonomous_values.is_some() {
        return Err(EXPERIMENT_PSS_AUTO_TRAN_MUTUAL_EXCLUSION.to_string());
    }
    if tran_present && hb_values.is_some() {
        return Err(EXPERIMENT_HB_TRAN_MUTUAL_EXCLUSION.to_string());
    }
    if tran_present && dc_values.is_some() {
        return Err(EXPERIMENT_DC_TRAN_MUTUAL_EXCLUSION.to_string());
    }
    let tran = match (object.get("tranStop"), object.get("tranStep")) {
        (None, None) => None,
        (Some(_), None) => {
            return Err(
                "'tranStop' requires 'tranStep'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            );
        }
        (None, Some(_)) => {
            return Err(
                "'tranStep' requires 'tranStop'; tranStop and tranStep must be \
                 given together"
                    .to_string(),
            );
        }
        (Some(_), Some(_)) => Some(()),
    };
    let tran_values = match tran {
        Some(()) => {
            let stop = required_positive_finite_number(object, "tranStop")?;
            let step = required_positive_finite_number(object, "tranStep")?;
            // The core-mirrored step-count bound: the fixed-step
            // transient (`transient_waveforms` in `icstudio-spice`)
            // derives `steps = round(stop_time / time_step)` and
            // refuses 0 or more than 10000000 steps; mirror both
            // here so a direct call refuses `-32602` before the
            // active-project check exactly like the validator.
            let steps = (stop / step).round();
            if steps < 1.0 || steps > 10_000_000.0 {
                return Err(format!(
                    "'tranStop'/'tranStep' transient step count is out of range, \
                     found tranStop '{stop}', tranStep '{step}'"
                ));
            }
            Some(ExperimentPss::Tran { stop, step })
        }
        None => None,
    };
    // The AC mutual exclusions, mirroring the project validator's
    // AC check (which runs immediately after the Tran-pair check):
    // `acFreq` together with any key of a mode validated above is
    // refused naming both modes, driven wording first, before the
    // `acFreq` value. A present prior mode that was invalid already
    // refused above (its pairing/values stage), so validated-value
    // presence here is exactly the prior mode's presence.
    let ac_present = object.get("acFreq").is_some();
    if ac_present && driven_values.is_some() {
        return Err(EXPERIMENT_PSS_AC_MUTUAL_EXCLUSION.to_string());
    }
    if ac_present && autonomous_values.is_some() {
        return Err(EXPERIMENT_PSS_AUTO_AC_MUTUAL_EXCLUSION.to_string());
    }
    if ac_present && hb_values.is_some() {
        return Err(EXPERIMENT_HB_AC_MUTUAL_EXCLUSION.to_string());
    }
    if ac_present && dc_values.is_some() {
        return Err(EXPERIMENT_DC_AC_MUTUAL_EXCLUSION.to_string());
    }
    if ac_present && tran_values.is_some() {
        return Err(EXPERIMENT_TRAN_AC_MUTUAL_EXCLUSION.to_string());
    }
    let ac_values = if ac_present {
        Some(ExperimentPss::Ac {
            freq: required_positive_finite_number(object, "acFreq")?,
        })
    } else {
        None
    };
    // The Noise mutual exclusions, mirroring the project validator's
    // Noise check (which runs immediately after the AC check):
    // `noiseFreq` together with any key of a mode validated above is
    // refused naming both modes, driven wording first, before the
    // `noiseFreq` value. A present prior mode that was invalid already
    // refused above (its pairing/values stage), so validated-value
    // presence here is exactly the prior mode's presence.
    let noise_present = object.get("noiseFreq").is_some();
    if noise_present && driven_values.is_some() {
        return Err(EXPERIMENT_PSS_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    if noise_present && autonomous_values.is_some() {
        return Err(EXPERIMENT_PSS_AUTO_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    if noise_present && hb_values.is_some() {
        return Err(EXPERIMENT_HB_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    if noise_present && dc_values.is_some() {
        return Err(EXPERIMENT_DC_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    if noise_present && tran_values.is_some() {
        return Err(EXPERIMENT_TRAN_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    if noise_present && ac_values.is_some() {
        return Err(EXPERIMENT_AC_NOISE_MUTUAL_EXCLUSION.to_string());
    }
    let noise_values = if noise_present {
        Some(ExperimentPss::Noise {
            freq: required_positive_finite_number(object, "noiseFreq")?,
        })
    } else {
        None
    };
    // The PAC mutual exclusions, mirroring the project validator's
    // PAC check (`experiment_validate_optional_pac_keys`, which runs
    // immediately after the Noise check): any PAC key -- the five
    // required keys, the optional `pacInputSource`, or the optional
    // `pacSteps` alone -- together
    // with any key of a mode validated above is refused naming both
    // modes, driven wording first, before the PAC grouping or any PAC
    // value. A present prior mode that was invalid already refused
    // above (its pairing/values stage), so validated-value presence
    // here is exactly the prior mode's presence.
    let pac_autonomous_present = object.get("pacAutonomous").is_some();
    let pxf_autonomous_present = object.get("pxfAutonomous").is_some();
    let pnoise_autonomous_present = object.get("pnoiseAutonomous").is_some();
    let pac_steps_present = object.get("pacSteps").is_some();
    let pxf_steps_present = object.get("pxfSteps").is_some();
    let pnoise_steps_present = object.get("pnoiseSteps").is_some();
    let pnoise_input_present = object.get("pnoiseInputSource").is_some();
    let pnoise_sideband_present = object.get("pnoiseConversionSideband").is_some();
    let pac_keys = [
        ("pacPeriod", object.get("pacPeriod")),
        ("pacHarmonics", object.get("pacHarmonics")),
        ("pacStartFrequency", object.get("pacStartFrequency")),
        ("pacStopFrequency", object.get("pacStopFrequency")),
        ("pacPoints", object.get("pacPoints")),
        ("pacInputSource", object.get("pacInputSource")),
        ("pacAutonomous", object.get("pacAutonomous")),
        ("pacSteps", object.get("pacSteps")),
    ];
    let pac_present = pac_keys.iter().any(|(_, value)| value.is_some());
    if pac_present && driven_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssPeriod",
            "pssPeriod/pssTimeStep",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && autonomous_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssAutoPeriod",
            "pssAutoPeriod/pssAutoTimeStep",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && hb_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "hbPeriod",
            "hbPeriod/hbHarmonics",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && dc_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "dcSource",
            "dcSource/dcStart/dcStop/dcStep",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && tran_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "tranStop",
            "tranStop/tranStep",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && ac_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "acFreq",
            "acFreq",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    if pac_present && noise_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "noiseFreq",
            "noiseFreq",
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
        ));
    }
    let pac_values = if pac_present {
        // The five required keys are all-or-none; `pacInputSource`
        // or `pacSteps` alone still counts as present, so it names
        // itself against the first missing required key -- the
        // validator's grouping, verbatim.
        let pac_required = &pac_keys[..5];
        if pac_required.iter().any(|(_, value)| value.is_none()) {
            let present = pac_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PAC key is present");
            let missing = pac_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PAC key is missing");
            return Err(format!(
                "'{present}' requires '{missing}'; pacPeriod, pacHarmonics, \
                 pacStartFrequency, pacStopFrequency and pacPoints must be given together"
            ));
        }
        // The validator's value order: `pacPeriod`, `pacHarmonics`,
        // `pacStartFrequency`, `pacStopFrequency`, `pacPoints`, the
        // optional `pacInputSource` string, then the progression,
        // then the optional `pacSteps` trajectory steps last.
        let period = required_positive_finite_number(object, "pacPeriod")?;
        let harmonics = required_hb_harmonics_for(object, "pacHarmonics")?;
        let start = required_positive_finite_number(object, "pacStartFrequency")?;
        let stop = required_positive_finite_number(object, "pacStopFrequency")?;
        let points = required_bounded_integer_for(object, "pacPoints", 1, 64)?;
        // Absent selects the empty string (the core default passes
        // through as `""`); any present string -- including empty or
        // whitespace-only text -- is kept verbatim here (the CLI /
        // descriptor precedent: the descriptor member is present
        // exactly when the typed source is non-empty) and resolved
        // per evaluation, where an empty or whitespace-only source
        // collapses to `""` for the core's first-independent-source
        // default.
        let input_source = match object.get("pacInputSource") {
            Some(value) => value
                .as_str()
                .ok_or_else(|| "'pacInputSource' must be a string".to_string())?
                .to_string(),
            None => String::new(),
        };
        if stop < start {
            return Err(format!(
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency', found pacStartFrequency '{start}' \
                 and pacStopFrequency '{stop}'"
            ));
        }
        // The autonomous sub-stage (the landed validator's
        // order: after the PAC values including the progression
        // bound, before the trajectory steps): `pacAutonomous`
        // selects the autonomous-PSS shooting trajectory at the
        // steps below, with `pacPeriod` only the initial-period
        // GUESS (the core solves the period; the rho guard and
        // work cap apply at the solved period in the core). This
        // direct path carries no guess-period PAC DC-crossing
        // mirror (the core owns that bound at run time, as for
        // `simulate` pac), so there is no mirror to skip here;
        // the store validator's saved-spec PAC DC mirror is
        // likewise skipped when `pacAutonomous` is true. Absent
        // or explicit `false` is the legacy trajectory
        // byte-identically.
        let autonomous = experiment_autonomous_bool(object, "pacAutonomous")?;
        experiment_autonomous_steps_required(object, "pacAutonomous", "pacSteps", autonomous)?;
        // The optional trajectory-steps key, last within the PAC
        // group (the validator's sub-stage order); the steps
        // floor is deferred to the core when autonomous.
        let steps = optional_experiment_trajectory_steps(
            object,
            "pacSteps",
            "pacHarmonics",
            harmonics,
            autonomous,
        )?;
        Some(ExperimentPss::Pac {
            period,
            harmonics,
            input_source,
            start,
            stop,
            points,
            steps,
            autonomous,
        })
    } else {
        None
    };
    // The PXF mutual exclusions, mirroring the project validator's
    // PXF check (`experiment_validate_optional_pxf_keys`, which runs
    // immediately after the PAC check): any PXF key -- the six
    // required keys or the optional `pxfSteps` alone -- together
    // with any key of a mode validated
    // above is refused naming both modes, driven wording first,
    // before the PXF grouping or any PXF value. A present prior
    // mode that was invalid already refused above (its
    // pairing/values stage), so validated-value presence here is
    // exactly the prior mode's presence; in particular a PAC error
    // wins over the PXF/PAC mutual exclusion.
    let pxf_keys = [
        ("pxfPeriod", object.get("pxfPeriod")),
        ("pxfHarmonics", object.get("pxfHarmonics")),
        ("pxfInputSources", object.get("pxfInputSources")),
        ("pxfStartFrequency", object.get("pxfStartFrequency")),
        ("pxfStopFrequency", object.get("pxfStopFrequency")),
        ("pxfPoints", object.get("pxfPoints")),
        ("pxfAutonomous", object.get("pxfAutonomous")),
        ("pxfSteps", object.get("pxfSteps")),
    ];
    let pxf_present = pxf_keys.iter().any(|(_, value)| value.is_some());
    if pxf_present && driven_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssPeriod",
            "pssPeriod/pssTimeStep",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && autonomous_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssAutoPeriod",
            "pssAutoPeriod/pssAutoTimeStep",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && hb_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "hbPeriod",
            "hbPeriod/hbHarmonics",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && dc_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "dcSource",
            "dcSource/dcStart/dcStop/dcStep",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && tran_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "tranStop",
            "tranStop/tranStep",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && ac_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "acFreq",
            "acFreq",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && noise_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "noiseFreq",
            "noiseFreq",
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    if pxf_present && pac_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
        ));
    }
    let pxf_values = if pxf_present {
        // The six required keys are all-or-none; `pxfSteps` is
        // optional within the mode and does not join the required
        // group (it still counts as PXF presence above) -- the
        // validator's grouping, verbatim.
        let pxf_required = &pxf_keys[..6];
        if pxf_required.iter().any(|(_, value)| value.is_none()) {
            let present = pxf_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PXF key is present");
            let missing = pxf_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PXF key is missing");
            return Err(format!(
                "'{present}' requires '{missing}'; pxfPeriod, pxfHarmonics, \
                 pxfInputSources, pxfStartFrequency, pxfStopFrequency and pxfPoints \
                 must be given together"
            ));
        }
        // The validator's value order: `pxfPeriod`, `pxfHarmonics`,
        // `pxfInputSources`, `pxfStartFrequency`, `pxfStopFrequency`,
        // `pxfPoints`, then the progression bound, then the mirrored
        // DC-crossing rejection, then the optional `pxfSteps`
        // trajectory steps last.
        let period = required_positive_finite_number(object, "pxfPeriod")?;
        let harmonics = required_hb_harmonics_for(object, "pxfHarmonics")?;
        let input_sources = required_experiment_pxf_input_sources(object)?;
        let start = required_positive_finite_number(object, "pxfStartFrequency")?;
        let stop = required_positive_finite_number(object, "pxfStopFrequency")?;
        let points = required_bounded_integer_for(object, "pxfPoints", 1, 64)?;
        if stop < start {
            return Err(format!(
                "'pxfStopFrequency' must be greater than or equal to \
                 'pxfStartFrequency', found pxfStartFrequency '{start}' \
                 and pxfStopFrequency '{stop}'"
            ));
        }
        // The guess-period DC-crossing mirror is SKIPPED for an
        // autonomous run (peeked `true`: `pxfPeriod` is then only
        // the initial-period guess and the core's rho guard at
        // the solved period owns the crossing bound -- the landed
        // validator split). A wrong-typed autonomous value is not
        // `true`, so the mirror still runs here and wins over the
        // autonomous shape refusal below (the validator's
        // precedence: PXF values, including the DC bound unless
        // autonomous, win over the autonomous values).
        let autonomous_peek = matches!(object.get("pxfAutonomous"), Some(JsonValue::Bool(true)));
        if !autonomous_peek
            && let Some(message) = pxf_dc_crossing_refusal(period, harmonics, start, stop, points)
        {
            return Err(message);
        }
        // The autonomous sub-stage (shape, then the
        // steps-required rule), after the PXF values and before
        // the trajectory steps (the validator's order).
        let autonomous = experiment_autonomous_bool(object, "pxfAutonomous")?;
        experiment_autonomous_steps_required(object, "pxfAutonomous", "pxfSteps", autonomous)?;
        // The optional trajectory-steps key, last within the PXF
        // group (the validator's sub-stage order); the steps
        // floor is deferred to the core when autonomous.
        let steps = optional_experiment_trajectory_steps(
            object,
            "pxfSteps",
            "pxfHarmonics",
            harmonics,
            autonomous,
        )?;
        Some(ExperimentPss::Pxf {
            period,
            harmonics,
            input_sources,
            start,
            stop,
            points,
            steps,
            autonomous,
        })
    } else {
        None
    };
    // The PNoise mutual exclusions, mirroring the project
    // validator's PNoise check
    // (`experiment_validate_optional_pnoise_keys`, which runs
    // immediately after the PXF check): any PNoise key -- the
    // three required keys, the optional referral keys, or the
    // optional `pnoiseSteps` alone --
    // together with any key of a mode
    // validated above is refused naming both modes, driven
    // wording first, before the PNoise grouping or any PNoise
    // value. A present prior mode that was invalid already
    // refused above (its pairing/values stage), so
    // validated-value presence here is exactly the prior mode's
    // presence; in particular a PXF error wins over the
    // PNoise/PXF mutual exclusion.
    let pnoise_keys = [
        ("pnoisePeriod", object.get("pnoisePeriod")),
        ("pnoiseHarmonics", object.get("pnoiseHarmonics")),
        ("pnoiseFreq", object.get("pnoiseFreq")),
        ("pnoiseInputSource", object.get("pnoiseInputSource")),
        (
            "pnoiseConversionSideband",
            object.get("pnoiseConversionSideband"),
        ),
        ("pnoiseAutonomous", object.get("pnoiseAutonomous")),
        ("pnoiseSteps", object.get("pnoiseSteps")),
    ];
    let pnoise_present = pnoise_keys.iter().any(|(_, value)| value.is_some());
    if pnoise_present && driven_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssPeriod",
            "pssPeriod/pssTimeStep",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && autonomous_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pssAutoPeriod",
            "pssAutoPeriod/pssAutoTimeStep",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && hb_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "hbPeriod",
            "hbPeriod/hbHarmonics",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && dc_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "dcSource",
            "dcSource/dcStart/dcStop/dcStep",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && tran_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "tranStop",
            "tranStop/tranStep",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && ac_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "acFreq",
            "acFreq",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && noise_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "noiseFreq",
            "noiseFreq",
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && pac_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pacPeriod",
            pac_keys_spelling(pac_autonomous_present, pac_steps_present),
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    if pnoise_present && pxf_values.is_some() {
        return Err(experiment_mutual_exclusion_refusal(
            "pxfPeriod",
            pxf_keys_spelling(pxf_autonomous_present, pxf_steps_present),
            "pnoisePeriod",
            &pnoise_keys_spelling(
                pnoise_input_present,
                pnoise_sideband_present,
                pnoise_autonomous_present,
                pnoise_steps_present,
            ),
        ));
    }
    let pnoise_values = if pnoise_present {
        // The three required keys are all-or-none; the referral
        // keys and `pnoiseSteps` are optional within the mode and
        // do not join the required group (they still count as
        // PNoise presence above) -- the validator's grouping,
        // verbatim.
        let pnoise_required = &pnoise_keys[..3];
        if pnoise_required.iter().any(|(_, value)| value.is_none()) {
            let present = pnoise_keys
                .iter()
                .find(|(_, value)| value.is_some())
                .map(|(name, _)| *name)
                .expect("a PNoise key is present");
            let missing = pnoise_required
                .iter()
                .find(|(_, value)| value.is_none())
                .map(|(name, _)| *name)
                .expect("a required PNoise key is missing");
            return Err(format!(
                "'{present}' requires '{missing}'; pnoisePeriod, pnoiseHarmonics \
                 and pnoiseFreq must be given together"
            ));
        }
        // The validator's value order: `pnoisePeriod`,
        // `pnoiseHarmonics`, `pnoiseFreq`, then the mirrored
        // DC-crossing rejection, then the referral sub-stage, then
        // the trajectory-steps key last.
        let period = required_positive_finite_number(object, "pnoisePeriod")?;
        let harmonics = required_hb_harmonics_for(object, "pnoiseHarmonics")?;
        let freq = required_positive_finite_number(object, "pnoiseFreq")?;
        // The guess-period output DC-crossing mirror is SKIPPED
        // for an autonomous run (peeked `true` -- see the PXF
        // stage's note; the core's rho guard at the solved
        // period owns the crossing bound).
        let autonomous_peek = matches!(object.get("pnoiseAutonomous"), Some(JsonValue::Bool(true)));
        if !autonomous_peek
            && let Some(message) = pnoise_dc_crossing_refusal(period, harmonics, freq)
        {
            return Err(message);
        }
        // Referral sub-stage, mirroring the landed validator
        // (`experiment_validate_optional_pnoise_keys`): source
        // string/non-blank first, then the signed sideband
        // (`-10..=10`, `|κ| <= pnoiseHarmonics`), then the pair
        // rule (nonzero without a probe refused; explicit `0`
        // without a probe is the valid carrier referral-off pair),
        // then the derived-axis bounds with a probe. Direct-path
        // rendering is from the parsed numbers, per the noise /
        // DC-crossing precedent above. The graded work cap
        // (doubled with referral on), probe existence, and the
        // zero-gain refusal stay core-at-run.
        let input_source = match object.get("pnoiseInputSource") {
            Some(value) => {
                let text = value
                    .as_str()
                    .ok_or_else(|| "'pnoiseInputSource' must be a string".to_string())?;
                if text.trim().is_empty() {
                    return Err("'pnoiseInputSource' must be a non-blank string".to_string());
                }
                Some(text.to_string())
            }
            None => None,
        };
        let conversion_sideband = match optional_i32(object, "pnoiseConversionSideband") {
            Ok(value) => value.unwrap_or(0),
            Err(message) => {
                return Err(format!(
                    "invalid 'pnoiseConversionSideband': {message}; expected a \
                     signed integer"
                ));
            }
        };
        if !(-10..=10).contains(&conversion_sideband) {
            return Err(format!(
                "'pnoiseConversionSideband' must be between -10 and 10, \
                 found '{conversion_sideband}'"
            ));
        }
        if conversion_sideband.unsigned_abs() as usize > harmonics {
            return Err(format!(
                "'pnoiseConversionSideband' must be between -{harmonics} and \
                 {harmonics} (|pnoiseConversionSideband| <= pnoiseHarmonics), \
                 found '{conversion_sideband}'"
            ));
        }
        if input_source.is_none() && conversion_sideband != 0 {
            return Err(format!(
                "'pnoiseConversionSideband' requires 'pnoiseInputSource': \
                 pnoiseConversionSideband '{conversion_sideband}' is nonzero \
                 while pnoiseInputSource is absent; name the independent \
                 source element to drive with a unit phasor for the referral \
                 (pnoiseInputSource), or set pnoiseConversionSideband to 0 or \
                 absent with pnoiseInputSource absent for referral off"
            ));
        }
        // The derived-axis DC-crossing mirror is likewise
        // skipped for an autonomous run (peeked `true`; the
        // derived positivity bound inside the helper is
        // unchanged -- the landed validator keeps it, and the
        // core guards the derived axis at the solved `f0`).
        if input_source.is_some()
            && let Some(message) = pnoise_referral_derived_refusal(
                period,
                harmonics,
                freq,
                conversion_sideband,
                autonomous_peek,
            )
        {
            return Err(message);
        }
        // The autonomous sub-stage (shape, then the
        // steps-required rule), after the referral values and
        // before the trajectory steps (the validator's order).
        let autonomous = experiment_autonomous_bool(object, "pnoiseAutonomous")?;
        experiment_autonomous_steps_required(
            object,
            "pnoiseAutonomous",
            "pnoiseSteps",
            autonomous,
        )?;
        // The optional trajectory-steps key, last within the
        // PNoise group (the validator's sub-stage order); the
        // steps floor is deferred to the core when autonomous.
        let steps = optional_experiment_trajectory_steps(
            object,
            "pnoiseSteps",
            "pnoiseHarmonics",
            harmonics,
            autonomous,
        )?;
        Some(ExperimentPss::Pnoise {
            period,
            harmonics,
            freq,
            steps,
            input_source,
            conversion_sideband,
            autonomous,
        })
    } else {
        None
    };
    Ok(pnoise_values.or(pxf_values).or(pac_values
        .or(noise_values)
        .or(ac_values)
        .or(tran_values)
        .or(dc_values)
        .or(hb_values)
        .or(autonomous_values)
        .or(driven_values)))
}

/// Whether the DC sweep from `start` to `stop` in positive `step`
/// increments exceeds the core sweep's 10000-point safety limit,
/// counted with the core's own accumulation-and-clamp loop
/// (`Circuit::dc_sweep_with_accuracy` in `icstudio-spice`) so the
/// count matches the core exactly, stopping at the limit. Mirrors
/// the project validator's DC-quad point-count bound; callers have
/// already validated all three values finite with `step > 0` and
/// `stop >= start`.
fn dc_sweep_point_count_exceeds(start: f64, stop: f64, step: f64) -> bool {
    let mut points = 0usize;
    let mut value = start;
    loop {
        points += 1;
        if points > 10_000 {
            return true;
        }
        if value >= stop {
            return false;
        }
        value += step;
        if value > stop {
            value = stop;
        }
    }
}

/// Relative tolerance of the mirrored PXF DC-crossing rejection:
/// the core's `PAC_DC_CROSSING_REL_TOL` in `icstudio-spice`'s `pac`
/// module, copied exactly (the project validator mirrors the same
/// constant; see `PXF_DC_CROSSING_REL_TOL` in `icstudio-project`).
const PXF_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// The mirrored PXF DC-crossing refusal for an already-validated
/// PXF group (finite positive `period`/`start`/`stop` with
/// `stop >= start`, `harmonics` in 1..=10, `points` in 1..=64):
/// reconstructs the core's log-spaced input-frequency vector
/// exactly as `ac_frequencies` in `icstudio-spice` builds it
/// (endpoints exact; a single point is the start), then refuses
/// the first frequency landing on a DC crossing
/// `f_in + k*f0 = 0` for some `|k| <= harmonics` within
/// [`PXF_DC_CROSSING_REL_TOL`] of the larger compared frequency
/// (`f0 = 1/period`), in the project validator's wording, with the
/// three stored values rendered from the parsed numbers (the
/// direct-call precedent of the PXF progression refusal above).
/// Returns `None` when no swept frequency crosses DC. Mirrors
/// `experiment_validate_optional_pxf_keys` in `icstudio-project`
/// exactly, including the frequency iteration order and the
/// `k = -harmonics..=harmonics` sideband order.
fn pxf_dc_crossing_refusal(
    period: f64,
    harmonics: usize,
    start: f64,
    stop: f64,
    points: usize,
) -> Option<String> {
    let frequencies: Vec<f64> = if points == 1 {
        vec![start]
    } else {
        let ratio = stop / start;
        (0..points)
            .map(|index| {
                if index == 0 {
                    start
                } else if index == points - 1 {
                    stop
                } else {
                    start * ratio.powf(index as f64 / (points - 1) as f64)
                }
            })
            .collect()
    };
    let f0 = 1.0 / period;
    for frequency in &frequencies {
        for k in -(harmonics as i64)..=(harmonics as i64) {
            let crossing = -(k as f64) * f0;
            let tolerance = PXF_DC_CROSSING_REL_TOL * frequency.abs().max(crossing.abs());
            if (frequency - crossing).abs() <= tolerance {
                return Some(format!(
                    "'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a \
                     sideband, found pxfPeriod '{period}', pxfStartFrequency \
                     '{start}' and pxfStopFrequency '{stop}': input \
                     frequency {frequency:e} Hz crosses DC at sideband k = {k} \
                     (f_in + k*f0 = 0 within relative tolerance \
                     {PXF_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, harmonics = \
                     {harmonics})"
                ));
            }
        }
    }
    None
}

/// The mirrored PNoise DC-crossing refusal for an
/// already-validated PNoise group (finite positive
/// `period`/`freq`, `harmonics` in 1..=10): refuses when the
/// single output frequency lands on a DC crossing
/// `f + k*f0 = 0` for some `|k| <= harmonics` within
/// [`PXF_DC_CROSSING_REL_TOL`] of the larger compared frequency
/// (`f0 = 1/period`), in the project validator's wording, with
/// the two stored values rendered from the parsed numbers (the
/// direct-call precedent of the PXF DC-crossing refusal above).
/// Returns `None` when the frequency crosses no DC sideband.
/// Mirrors `experiment_validate_optional_pnoise_keys` in
/// `icstudio-project` exactly, including the
/// `k = -harmonics..=harmonics` sideband order.
fn pnoise_dc_crossing_refusal(period: f64, harmonics: usize, freq: f64) -> Option<String> {
    let f0 = 1.0 / period;
    for k in -(harmonics as i64)..=(harmonics as i64) {
        let crossing = -(k as f64) * f0;
        let tolerance = PXF_DC_CROSSING_REL_TOL * freq.abs().max(crossing.abs());
        if (freq - crossing).abs() <= tolerance {
            return Some(format!(
                "'pnoiseFreq' must not cross DC at a sideband, found \
                 pnoisePeriod '{period}' and pnoiseFreq '{freq}': output \
                 frequency {freq:e} Hz crosses DC at sideband k = {k} \
                 (f_in + k*f0 = 0 within relative tolerance \
                 {PXF_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, harmonics = \
                 {harmonics})"
            ));
        }
    }
    None
}

/// The mirrored PNoise referral derived-axis refusal for an
/// already-validated PNoise group with a probe (finite positive
/// `period`/`freq`, `harmonics` in 1..=10, sideband in `-10..=10`
/// with `|κ| <= harmonics`): computes the derived input frequency
/// `f_in = freq - κ*f0` (`f0 = 1/period`) exactly as the core
/// conversion check does, refuses a non-finite/non-positive
/// derived frequency first, then a derived frequency landing on
/// a DC crossing `f_in + k*f0 = 0` for some `|k| <= harmonics`
/// within [`PXF_DC_CROSSING_REL_TOL`] by the core formula, in the
/// project validator's wordings with the three values rendered
/// from the parsed numbers (the direct-call precedent above).
/// Mirrors `experiment_validate_optional_pnoise_keys` in
/// `icstudio-project` exactly, including the sideband order.
/// When `skip_dc_crossing` is set (an autonomous run: the period
/// is only the guess, so a guess-`f0` derived crossing is
/// meaningless and the core's rho guard at the solved `f0` owns
/// it -- the landed validator split) the DC-crossing loop is
/// skipped; the derived positivity bound is unchanged (the
/// validator keeps it).
fn pnoise_referral_derived_refusal(
    period: f64,
    harmonics: usize,
    freq: f64,
    conversion_sideband: i32,
    skip_dc_crossing: bool,
) -> Option<String> {
    let f0 = 1.0 / period;
    let derived = freq - conversion_sideband as f64 * f0;
    if !derived.is_finite() || derived <= 0.0 {
        return Some(format!(
            "'pnoiseConversionSideband' must give a positive derived input \
             frequency, found pnoisePeriod '{period}', pnoiseFreq '{freq}' \
             and pnoiseConversionSideband '{conversion_sideband}': derived \
             input frequency f_in = {derived:e} Hz (f_in = pnoiseFreq - κ*f0 \
             with κ = {conversion_sideband} and f0 = {f0:e} Hz) must be \
             finite and positive (Hz); choose a \
             pnoiseConversionSideband/pnoiseFreq pair whose derived f_in is \
             positive"
        ));
    }
    if skip_dc_crossing {
        return None;
    }
    for k in -(harmonics as i64)..=(harmonics as i64) {
        let crossing = -(k as f64) * f0;
        let tolerance = PXF_DC_CROSSING_REL_TOL * derived.abs().max(crossing.abs());
        if (derived - crossing).abs() <= tolerance {
            return Some(format!(
                "'pnoiseConversionSideband' derived input frequency must not \
                 cross DC at a sideband, found pnoisePeriod '{period}', \
                 pnoiseFreq '{freq}' and pnoiseConversionSideband \
                 '{conversion_sideband}': derived input frequency {derived:e} \
                 Hz crosses DC at sideband k = {k} (f_in + k*f0 = 0 within \
                 relative tolerance {PXF_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} \
                 Hz, harmonics = {harmonics})"
            ));
        }
    }
    None
}

/// The analysis every `experiment.*` measure/persist evaluation runs
/// under: the legacy operating point when no periodic pair was given,
/// else driven PSS over one stimulus `period` on the fixed `time_step`
/// grid, autonomous PSS from the initial period guess on its fixed
/// derived step count (the solved period comes from the engine; the
/// endpoint is at tau = T for the solved period), harmonic balance
/// over one stimulus `period` truncated to `harmonics` harmonics (the
/// endpoint is at tau = T of the reconstruction grid), or a DC sweep
/// of `source` from `start` to `stop` in `step` increments (the
/// endpoint is the trace value at the final sweep sample), or a
/// fixed-step transient to `stop` seconds in `step` increments (the
/// endpoint is the trace value at the final time sample, `tranStop`),
/// a single-frequency AC sweep at `freq` hertz (the measure is
/// the node voltage magnitude at `freq`, [`ac_node_magnitude`]), or
/// a single-point noise sweep at `freq` hertz (the measure is the
/// output-referred noise density in V/sqrt(Hz) at `freq`,
/// [`noise_node_density`]; the sweep's output node is `measure`,
/// the only node the helper defines a density for, and its input
/// source keeps the core default), or a periodic-AC (PAC) analysis
/// at the LO `period`/`harmonics` over the input frequencies
/// `start..=stop` at `points` points (the measure is the `k = 0`
/// sideband magnitude at `start`, [`pac_k0_node_magnitude`]; its
/// `input_source` here is the caller's instance name, resolved to
/// the bound element name per evaluation by
/// [`bound_experiment_analysis`], with the empty string selecting
/// the core default), or a periodic-transfer-functions (PXF)
/// analysis at the LO `period`/`harmonics` over the input
/// frequencies `start..=stop` at `points` points per probe (the
/// measure is the first probe's `k = 0` sideband magnitude at
/// `start`, [`pxf_first_k0_node_magnitude`]; each name in
/// `input_sources` here is the caller's instance name, resolved to
/// its bound element name per evaluation by
/// [`bound_experiment_analysis`], in list order), or a
/// periodic-noise (PNoise) analysis at the LO `period`/`harmonics`
/// for the single output frequency `freq` (the measure is the
/// periodic noise density in V/sqrt(Hz) at `freq`,
/// [`pnoise_node_density`]; with referral on it is the
/// pair-referred density in probe-referred units,
/// [`pnoise_referred_density`]; the sweep's output node is
/// `measure`, the only node the helpers define a density for, as
/// in the noise arm above; its referral `input_source` here is
/// the caller's instance name, resolved per evaluation by
/// [`bound_experiment_analysis`]).
/// The DC
/// `source` here is the caller's schematic instance name; each
/// evaluation resolves it to the flattened bound element name with
/// [`bound_experiment_analysis`] before running (the transient needs
/// no resolution and passes through unchanged).
/// Temperature/supply/verilog-A/package composition is unchanged by
/// the switch (the same wrapper call arguments thread through either
/// way).
fn experiment_analysis(pss: Option<ExperimentPss>, measure: &str) -> Analysis {
    match pss {
        Some(ExperimentPss::Driven { period, time_step }) => Analysis::Pss { period, time_step },
        Some(ExperimentPss::Autonomous {
            period,
            steps_per_period,
            ..
        }) => Analysis::PssAutonomous {
            initial_period: period,
            steps_per_period,
        },
        Some(ExperimentPss::Hb { period, harmonics }) => Analysis::Hb { period, harmonics },
        Some(ExperimentPss::Dc {
            source,
            start,
            stop,
            step,
        }) => Analysis::Dc {
            source,
            start,
            stop,
            step,
        },
        Some(ExperimentPss::Tran { stop, step }) => Analysis::Tran {
            time_step: step,
            stop_time: stop,
        },
        Some(ExperimentPss::Ac { freq }) => Analysis::Ac {
            start_frequency: freq,
            stop_frequency: freq,
            points: 1,
        },
        Some(ExperimentPss::Noise { freq }) => Analysis::Noise {
            start_frequency: freq,
            stop_frequency: freq,
            points: 1,
            output_node: Some(measure.to_string()),
            input_source: None,
        },
        Some(ExperimentPss::Pac {
            period,
            harmonics,
            input_source,
            start,
            stop,
            points,
            steps,
            autonomous,
        }) => Analysis::Pac {
            period,
            harmonics,
            input_source,
            start_frequency: start,
            stop_frequency: stop,
            points,
            // 0 (absent or explicit 0) is the HB trajectory legacy;
            // > 0 selects the PSS shooting trajectory.
            trajectory_steps: steps,
            // `pacAutonomous` (validated above: true requires
            // steps > 0): `period` is then only the guess and the
            // core solves the period; false/absent keeps the
            // legacy HB/driven-PSS trajectory byte-identically.
            autonomous,
        },
        Some(ExperimentPss::Pxf {
            period,
            harmonics,
            input_sources,
            start,
            stop,
            points,
            steps,
            autonomous,
        }) => Analysis::Pxf {
            period,
            harmonics,
            input_sources,
            start_frequency: start,
            stop_frequency: stop,
            points,
            // 0 (absent or explicit 0) is the HB trajectory legacy;
            // > 0 selects the PSS shooting trajectory.
            trajectory_steps: steps,
            // `pxfAutonomous`: the PAC arm's rule.
            autonomous,
        },
        Some(ExperimentPss::Pnoise {
            period,
            harmonics,
            freq,
            steps,
            input_source,
            conversion_sideband,
            autonomous,
        }) => Analysis::Pnoise {
            period,
            harmonics,
            output_node: measure.to_string(),
            start_frequency: freq,
            stop_frequency: freq,
            points: 1,
            // 0 (absent or explicit 0) is the HB trajectory legacy;
            // > 0 selects the PSS shooting trajectory.
            trajectory_steps: steps,
            // Referral pair: `input_source` here is the caller's
            // typed instance name, resolved to its bound element
            // name per evaluation by `bound_experiment_analysis`
            // (`None` is referral off, the legacy output density);
            // the sideband composes with either trajectory and the
            // graded work cap (doubled with referral on) is
            // core-at-run.
            input_source,
            conversion_sideband,
            // `pnoiseAutonomous`: the PAC arm's rule; referral
            // composes with autonomous at the solved `f0`.
            autonomous,
        },
        None => Analysis::Op,
    }
}

/// Resolves a DC-sweep analysis's caller-named source to the bound
/// element name the spice DC sweep matches on, against one flattened
/// evaluation's instance names (the [`resolve_bound_supply_source`]
/// precedent for the supply override: an exact name wins, else the
/// unique `V_<source>`/`_<source>`/`/<source>` match), and likewise a
/// PAC analysis's caller-named input source to the bound element name
/// the core PAC probe matching expects (a typed instance name or an
/// already-bound element name; an absent, empty, or whitespace-only
/// `pacInputSource` collapses to the empty string here so the core
/// default selects the first independent source), and likewise every
/// name in a PXF analysis's `input_sources` list to the bound element
/// name the core PXF probe matching expects for that probe (a typed
/// instance name or an already-bound element name, resolved per
/// entry with [`resolve_bound_supply_source`]; list order and any
/// duplicates are preserved verbatim by the mapping), and likewise a
/// PNoise analysis's referral probe (`input_source` when `Some`) to
/// the bound element name the core referral matching expects (a
/// typed instance name or an already-bound element name, resolved
/// with [`resolve_bound_supply_source`]; `None` stays `None` --
/// referral off, never a default probe -- and a blank `Some(..)`
/// passes through verbatim to the core's named blank-probe refusal;
/// validated experiment paths refuse a blank probe at `-32602`
/// before this point, per the landed validator split). Any other
/// analysis is returned cloned unchanged, byte-identical.
/// An ambiguous name is the shared named resolution error from
/// [`resolve_bound_supply_source`] -- the same `-32001` wording the
/// `simulate` arms return -- propagated to the caller; unmatched
/// names pass through verbatim so spice's named unknown-source
/// refusal surfaces as-is in the arm's measure error surface.
fn bound_experiment_analysis<'a>(
    analysis: &Analysis,
    instance_names: impl Iterator<Item = &'a String>,
) -> Result<Analysis, String> {
    // Collected once so the PXF arm can resolve every probe name
    // against the same instance list (the DC/PAC arms resolve their
    // single name against it identically).
    let instance_names: Vec<&'a String> = instance_names.collect();
    match analysis {
        Analysis::Dc {
            source,
            start,
            stop,
            step,
        } => Ok(Analysis::Dc {
            source: resolve_bound_supply_source(instance_names.iter().copied(), source)?,
            start: *start,
            stop: *stop,
            step: *step,
        }),
        Analysis::Pac {
            period,
            harmonics,
            input_source,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            autonomous,
        } => Ok(Analysis::Pac {
            period: *period,
            harmonics: *harmonics,
            input_source: if input_source.trim().is_empty() {
                String::new()
            } else {
                resolve_bound_supply_source(instance_names.iter().copied(), input_source)?
            },
            start_frequency: *start_frequency,
            stop_frequency: *stop_frequency,
            points: *points,
            trajectory_steps: *trajectory_steps,
            autonomous: *autonomous,
        }),
        Analysis::Pxf {
            period,
            harmonics,
            input_sources,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            autonomous,
        } => Ok(Analysis::Pxf {
            period: *period,
            harmonics: *harmonics,
            input_sources: input_sources
                .iter()
                .map(|source| resolve_bound_supply_source(instance_names.iter().copied(), source))
                .collect::<Result<Vec<String>, String>>()?,
            start_frequency: *start_frequency,
            stop_frequency: *stop_frequency,
            points: *points,
            trajectory_steps: *trajectory_steps,
            autonomous: *autonomous,
        }),
        Analysis::Pnoise {
            period,
            harmonics,
            output_node,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            input_source,
            conversion_sideband,
            autonomous,
        } => Ok(Analysis::Pnoise {
            period: *period,
            harmonics: *harmonics,
            output_node: output_node.clone(),
            start_frequency: *start_frequency,
            stop_frequency: *stop_frequency,
            points: *points,
            trajectory_steps: *trajectory_steps,
            input_source: input_source
                .as_ref()
                .map(|source| resolve_bound_supply_source(instance_names.iter().copied(), source))
                .transpose()?,
            conversion_sideband: *conversion_sideband,
            autonomous: *autonomous,
        }),
        other => Ok(other.clone()),
    }
}

/// Appends the present periodic pair as the last fields of a history
/// descriptor, but only when a pair was present: absent leaves the
/// legacy descriptor byte-identical. The driven pair appends
/// `,"pssPeriod":<value>,"pssTimeStep":<value>`; the autonomous pair
/// appends `,"pssAutoPeriod":<value>,"pssAutoTimeStep":<value>` (the
/// derived step count is not recorded -- it is recomputed from the
/// pair on every run); the HB pair appends
/// `,"hbPeriod":<number>,"hbHarmonics":<int>` last, after the auto
/// pair's position, with the period in the shared
/// [`experiment_history_number`] spelling and the harmonics as a plain
/// integer; the DC quad appends
/// `,"dcSource":"<escaped>","dcStart":<number>,"dcStop":<number>,"dcStep":<number>`
/// last, after the HB pair's position, with the source escaped by
/// [`json_string`] (the supply-descriptor precedent) and the numbers
/// in the shared history spelling; the Tran pair appends
/// `,"tranStop":<number>,"tranStep":<number>` last, after the DC
/// quad's position, with both numbers in the shared history spelling;
/// the AC argument appends `,"acFreq":<number>` last, after the Tran
/// pair's position, with the number in the shared history spelling;
/// the Noise argument appends `,"noiseFreq":<number>` last, after the
/// AC argument's position, with the number in the shared history
/// spelling; the PAC group appends
/// `,"pacPeriod":<number>,"pacHarmonics":<int>[,"pacInputSource":"<escaped>"],"pacStartFrequency":<number>,"pacStopFrequency":<number>,"pacPoints":<int>[,"pacAutonomous":true][,"pacSteps":<int>]`
/// last, after the Noise argument's position, with the numbers in the
/// shared history spelling, the counts as plain integers, and the
/// `pacInputSource` member present only when the typed source is
/// non-empty, spelled exactly as given through [`json_string`] (the
/// CLI descriptor decision, mirrored: an absent source and an
/// explicit empty one produce the identical descriptor and hash;
/// a whitespace-only source is non-empty as typed and spells its
/// member, while still resolving to the core default at run time);
/// the `pacAutonomous` member is present only when the autonomous
/// trajectory was selected (`autonomous` true), before the steps
/// member; the `pacSteps` member is present only when the PSS trajectory
/// was selected (`steps` > 0), so absent and explicit 0 produce
/// the identical legacy descriptor and hash; the PXF group appends
/// `,"pxfPeriod":<number>,"pxfHarmonics":<int>,"pxfInputSources":[<escaped>,...],"pxfStartFrequency":<number>,"pxfStopFrequency":<number>,"pxfPoints":<int>[,"pxfAutonomous":true][,"pxfSteps":<int>]`
/// last, after the PAC group's position, with the numbers in the
/// shared history spelling, the counts as plain integers, and the
/// probe list as a JSON array with no spaces, each name spelled
/// exactly as typed through [`json_string`] and list order
/// preserved (the first entry is the measured probe), the
/// `pxfAutonomous` member present only when `autonomous` is true
/// and the `pxfSteps` member present only when `steps` > 0 as for PAC; the PNoise
/// group appends
/// `,"pnoisePeriod":<number>,"pnoiseHarmonics":<int>,"pnoiseFreq":<number>[,"pnoiseInputSource":"<escaped>","pnoiseConversionSideband":<int>][,"pnoiseAutonomous":true][,"pnoiseSteps":<int>]`
/// last, after the PXF group's position, with the numbers in the
/// shared history spelling and the count as a plain integer, the
/// referral members both present only when referral is on (a probe
/// is present -- the landed CLI fragment decision, mirrored: both
/// members whenever a probe is present, the sideband at its parsed
/// integer including the carrier `0`, so explicit `0` and omitted
/// hash identically; the probe spelled exactly as typed through
/// [`json_string`]), the `pnoiseAutonomous` member present only
/// when `autonomous` is true and the `pnoiseSteps` member present
/// only when `steps` > 0 as for PAC, both after the referral
/// members (autonomous before steps).
/// Callers apply this after
/// [`with_optional_supply_descriptor`], so the mode lands last, after
/// `supplySource`/`supplyVolts` when present (the four pairs and the
/// quad are mutually exclusive, so no caller ever appends two).
fn with_optional_pss_descriptor(descriptor: String, pss: Option<&ExperimentPss>) -> String {
    match pss {
        Some(ExperimentPss::Driven { period, time_step }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"pssPeriod\":{},\"pssTimeStep\":{}}}",
                experiment_history_number(*period),
                experiment_history_number(*time_step)
            ));
            extended
        }
        Some(ExperimentPss::Autonomous {
            period, time_step, ..
        }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"pssAutoPeriod\":{},\"pssAutoTimeStep\":{}}}",
                experiment_history_number(*period),
                experiment_history_number(*time_step)
            ));
            extended
        }
        Some(ExperimentPss::Hb { period, harmonics }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"hbPeriod\":{},\"hbHarmonics\":{harmonics}}}",
                experiment_history_number(*period)
            ));
            extended
        }
        Some(ExperimentPss::Dc {
            source,
            start,
            stop,
            step,
        }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"dcSource\":{},\"dcStart\":{},\"dcStop\":{},\"dcStep\":{}}}",
                json_string(source),
                experiment_history_number(*start),
                experiment_history_number(*stop),
                experiment_history_number(*step)
            ));
            extended
        }
        Some(ExperimentPss::Tran { stop, step }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"tranStop\":{},\"tranStep\":{}}}",
                experiment_history_number(*stop),
                experiment_history_number(*step)
            ));
            extended
        }
        Some(ExperimentPss::Ac { freq }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"acFreq\":{}}}",
                experiment_history_number(*freq)
            ));
            extended
        }
        Some(ExperimentPss::Noise { freq }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"noiseFreq\":{}}}",
                experiment_history_number(*freq)
            ));
            extended
        }
        Some(ExperimentPss::Pac {
            period,
            harmonics,
            input_source,
            start,
            stop,
            points,
            steps,
            autonomous,
        }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"pacPeriod\":{},\"pacHarmonics\":{harmonics}",
                experiment_history_number(*period)
            ));
            if !input_source.is_empty() {
                extended.push_str(&format!(
                    ",\"pacInputSource\":{}",
                    json_string(input_source)
                ));
            }
            extended.push_str(&format!(
                ",\"pacStartFrequency\":{},\"pacStopFrequency\":{},\"pacPoints\":{points}",
                experiment_history_number(*start),
                experiment_history_number(*stop)
            ));
            // The autonomous member is present only when the
            // autonomous trajectory was selected (`autonomous`
            // true), before the steps member (the validator's
            // key order): absent and explicit false both spell
            // nothing (byte-identical legacy descriptor and hash).
            if *autonomous {
                extended.push_str(",\"pacAutonomous\":true");
            }
            // The steps member is present only for a PSS trajectory
            // (`steps` > 0): absent and explicit 0 both spell nothing
            // (byte-identical legacy descriptor and hash).
            if *steps > 0 {
                extended.push_str(&format!(",\"pacSteps\":{steps}"));
            }
            extended.push('}');
            extended
        }
        Some(ExperimentPss::Pxf {
            period,
            harmonics,
            input_sources,
            start,
            stop,
            points,
            steps,
            autonomous,
        }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            let sources = input_sources
                .iter()
                .map(|source| json_string(source))
                .collect::<Vec<_>>()
                .join(",");
            extended.push_str(&format!(
                ",\"pxfPeriod\":{},\"pxfHarmonics\":{harmonics},\"pxfInputSources\":[{sources}],\
                 \"pxfStartFrequency\":{},\"pxfStopFrequency\":{},\"pxfPoints\":{points}",
                experiment_history_number(*period),
                experiment_history_number(*start),
                experiment_history_number(*stop)
            ));
            // The autonomous member is present only when the
            // autonomous trajectory was selected (`autonomous`
            // true), before the steps member (the validator's
            // key order): absent and explicit false both spell
            // nothing (byte-identical legacy descriptor and hash).
            if *autonomous {
                extended.push_str(",\"pxfAutonomous\":true");
            }
            // The steps member is present only for a PSS trajectory
            // (`steps` > 0): absent and explicit 0 both spell nothing
            // (byte-identical legacy descriptor and hash).
            if *steps > 0 {
                extended.push_str(&format!(",\"pxfSteps\":{steps}"));
            }
            extended.push('}');
            extended
        }
        Some(ExperimentPss::Pnoise {
            period,
            harmonics,
            freq,
            steps,
            input_source,
            conversion_sideband,
            autonomous,
        }) => {
            let mut extended = descriptor;
            debug_assert!(extended.ends_with('}'));
            extended.pop();
            extended.push_str(&format!(
                ",\"pnoisePeriod\":{},\"pnoiseHarmonics\":{harmonics},\"pnoiseFreq\":{}",
                experiment_history_number(*period),
                experiment_history_number(*freq)
            ));
            // Referral members, both present only when referral is
            // on (a probe is present), after `pnoiseFreq`: the
            // sideband at its parsed integer (explicit carrier `0`
            // and omitted hash identically), the probe spelled
            // exactly as typed. Absent referral spells nothing
            // (byte-identical legacy descriptor and hash).
            if let Some(source) = input_source {
                extended.push_str(&format!(
                    ",\"pnoiseInputSource\":{},\"pnoiseConversionSideband\":{}",
                    json_string(source),
                    conversion_sideband
                ));
            }
            // The autonomous member is present only when the
            // autonomous trajectory was selected (`autonomous`
            // true), after the referral members and before the
            // steps member (the validator's key order): absent
            // and explicit false both spell nothing
            // (byte-identical legacy descriptor and hash).
            if *autonomous {
                extended.push_str(",\"pnoiseAutonomous\":true");
            }
            // The steps member is present only for a PSS trajectory
            // (`steps` > 0): absent and explicit 0 both spell nothing
            // (byte-identical legacy descriptor and hash).
            if *steps > 0 {
                extended.push_str(&format!(",\"pnoiseSteps\":{steps}"));
            }
            extended.push('}');
            extended
        }
        None => descriptor,
    }
}

/// Extracts the measured node voltage from one experiment measure run:
/// the operating-point node voltage when no periodic pair was given
/// (the legacy extraction, including its non-finite and unknown-node
/// wording -- `available` lists the summary's node voltages), else the
/// endpoint voltage at tau = T via [`pss_endpoint_node_voltage`] for
/// either PSS pair (for the autonomous pair T is the solved period the
/// summary's PSS block carries), [`hb_endpoint_node_voltage`] for the
/// HB pair (T is the period of the HB reconstruction grid),
/// [`dc_endpoint_node_voltage`] for the DC quad (the trace value at
/// the final DC sweep sample), [`tran_endpoint_node_voltage`] for
/// the Tran pair (the trace value at the final time sample,
/// `tranStop`), [`ac_node_magnitude`] for `acFreq` (the node
/// voltage magnitude at `acFreq`), [`noise_node_density`] for
/// `noiseFreq` (the output-referred noise density in V/sqrt(Hz) at
/// `noiseFreq`), [`pac_k0_node_magnitude`] for the PAC group (the
/// `k = 0` sideband magnitude at `pacStartFrequency`, the first
/// input frequency), or [`pxf_first_k0_node_magnitude`] for the PXF
/// group (the first probe's `k = 0` sideband magnitude at
/// `pxfStartFrequency`, the first input frequency), or
/// [`pnoise_node_density`] for the PNoise group (the periodic
/// noise density in V/sqrt(Hz) at `pnoiseFreq`), or
/// [`pnoise_referred_density`] for the PNoise group with referral
/// on (the pair-referred density in probe-referred units at
/// `pnoiseFreq`). Each helper's
/// named runtime errors
/// surface verbatim, so each arm's existing
/// per-slot/objective/whole-call failure routing carries them
/// unchanged.
fn experiment_measure_voltage(
    run_summary: &SimulationSummary,
    measure: &str,
    schematic_name: &str,
    pss: Option<&ExperimentPss>,
) -> Result<f64, String> {
    match pss {
        Some(ExperimentPss::Pnoise { input_source, .. }) if input_source.is_some() => {
            return pnoise_referred_density(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Pnoise { .. }) => {
            return pnoise_node_density(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Pxf { .. }) => {
            return pxf_first_k0_node_magnitude(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Pac { .. }) => {
            return pac_k0_node_magnitude(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Noise { .. }) => {
            return noise_node_density(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Ac { .. }) => {
            return ac_node_magnitude(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Tran { .. }) => {
            return tran_endpoint_node_voltage(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Dc { .. }) => {
            return dc_endpoint_node_voltage(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(ExperimentPss::Hb { .. }) => {
            return hb_endpoint_node_voltage(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        Some(_) => {
            return pss_endpoint_node_voltage(run_summary, measure)
                .map_err(|error| error.message().to_string());
        }
        None => {}
    }
    match run_summary
        .node_voltages()
        .iter()
        .find(|(node, _)| node == measure)
    {
        Some((_, voltage)) if voltage.is_finite() => Ok(*voltage),
        Some((_, voltage)) => Err(format!(
            "node '{measure}' produced a non-finite voltage {voltage} in schematic \
             '{schematic_name}'"
        )),
        None => Err(format!(
            "unknown measure node '{measure}' in schematic '{schematic_name}'; available: {}",
            bounded_names(
                &run_summary
                    .node_voltages()
                    .iter()
                    .map(|(node, _)| node.clone())
                    .collect::<Vec<_>>()
            )
        )),
    }
}

fn optional_temperature_celsius_k(object: &JsonValue) -> Result<Option<(f64, f64)>, String> {
    match object.get("temperatureCelsius") {
        Some(value) => match value.as_f64() {
            Some(celsius) if celsius.is_finite() => {
                let kelvin = celsius + 273.15;
                if kelvin <= 0.0 {
                    Err(format!(
                        "invalid 'temperatureCelsius' {celsius}: converted temperature {kelvin} kelvin must be > 0"
                    ))
                } else {
                    Ok(Some((celsius, kelvin)))
                }
            }
            Some(celsius) => Err(format!(
                "invalid 'temperatureCelsius' {celsius}: must be finite (degrees Celsius)"
            )),
            None => Err(
                "invalid 'temperatureCelsius': must be a finite number (degrees Celsius)"
                    .to_string(),
            ),
        },
        None => Ok(None),
    }
}

/// Parses SPICE netlist text, ignoring inline `;` comments.
///
/// The canonical text the PEX surface writes (`backannotated.spice`)
/// annotates every instance with `; kind=...`, which the structural parser
/// would otherwise reject as a malformed parameter. The parser also takes
/// the first non-directive line as the netlist title, so canonical text
/// (whose title is a `*` comment followed by `.subckt`) would lose its first
/// instance line to the title; when the first meaningful line is a
/// directive, supply a title line first so every instance is parsed.
fn parse_netlist_text(text: &str) -> Result<Netlist, String> {
    let stripped = text
        .lines()
        .map(|line| line.split(';').next().unwrap_or_default())
        .collect::<Vec<_>>();
    let needs_title = stripped
        .iter()
        .find(|line| {
            let line = line.trim();
            !line.is_empty() && !line.starts_with('*')
        })
        .is_some_and(|line| line.trim().starts_with('.'));
    let body = stripped.join("\n");
    let input = if needs_title {
        format!("netlist\n{body}")
    } else {
        body
    };
    SpiceParser::parse(&input).map_err(|error| error.0)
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

/// Reads an optional non-negative integer member: absent is `None`; a
/// present value (including `null`) must be a non-negative integer, with
/// the same refusals as [`required_u64`].
fn optional_u64(object: &JsonValue, key: &str) -> Result<Option<u64>, String> {
    match object.get(key) {
        Some(value) => match value.as_i64() {
            Some(number) if number >= 0 => Ok(Some(number as u64)),
            Some(_) => Err(format!("field '{key}' must be a non-negative integer")),
            None => Err("JSON value is not an integer".to_string()),
        },
        None => Ok(None),
    }
}

/// Reads a required non-negative integer member.
fn required_usize(object: &JsonValue, key: &str) -> Result<usize, String> {
    match required_u64(object, key) {
        Ok(value) => Ok(value as usize),
        Err(message) => Err(message),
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

/// Reads a required finite positive number member (the `pss`/`pss-auto`
/// `period` and `timeStep` and the `hb` `period`, in seconds), naming `key` on every refusal: missing, wrong-typed
/// (including `null`), non-finite (such as `1e999`), or at/below zero.
/// Mirrors the core PSS scalar validation wording, but at this
/// boundary so the refusal is `-32602` before the active-project
/// check, like the neighbouring argument validations.
fn required_positive_finite_number(object: &JsonValue, key: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() && number > 0.0 => Ok(number),
            Some(number) => Err(format!(
                "invalid '{key}' {number}: must be finite and positive (seconds)"
            )),
            None => Err(format!(
                "invalid '{key}': must be a finite number (seconds)"
            )),
        },
        None => Err(format!("missing JSON number field '{key}'")),
    }
}

/// Reads a required finite number member of any sign (the
/// `dcStart`/`dcStop` sweep endpoints), naming `key` on every refusal:
/// missing, wrong-typed (including `null`), or non-finite (such as
/// `1e999`). Unlike [`required_positive_finite_number`] there is no
/// positivity bound -- zero and negatives are valid -- so the refusal
/// is `-32602` before the active-project check, like the neighbouring
/// argument validations.
fn required_finite_number(object: &JsonValue, key: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() => Ok(number),
            Some(number) => Err(format!("invalid '{key}' {number}: must be finite")),
            None => Err(format!("invalid '{key}': must be a finite number")),
        },
        None => Err(format!("missing JSON number field '{key}'")),
    }
}

/// Reads the required `hb`/`pac`/`pxf` retained-harmonic count (`harmonics`):
/// an integer in `1..=[`MAX_HB_HARMONICS`]` (the core HB cap), naming
/// `harmonics` on every refusal -- missing, wrong-typed (including
/// `null`, a boolean, or a string such as `"5"`), non-integer (such
/// as `1.5`), or out of range -- so the refusal is `-32602` before
/// the active-project check, like
/// [`required_positive_finite_number`].
fn required_hb_harmonics(object: &JsonValue) -> Result<usize, String> {
    required_hb_harmonics_for(object, "harmonics")
}

/// Reads the retained-harmonic count named by `key` (`harmonics` for
/// the `simulate` `hb`/`pac`/`pxf` arms, `hbHarmonics` for the `experiment.*` HB
/// pair): an integer in `1..=[`MAX_HB_HARMONICS`]` (the core HB cap),
/// naming `key` on every refusal -- missing, wrong-typed (including
/// `null`, a boolean, or a string such as `"5"`), non-integer (such
/// as `1.5`), or out of range -- so the refusal is `-32602` before
/// the active-project check, like [`required_positive_finite_number`].
fn required_hb_harmonics_for(object: &JsonValue, key: &str) -> Result<usize, String> {
    required_bounded_integer_for(object, key, 1, MAX_HB_HARMONICS)
}

/// Reads the required bounded integer named by `key` in
/// `minimum..=maximum` (`pacPoints`/`pxfPoints` for the
/// `experiment.*` PAC/PXF groups, 1..=64), naming `key` on every
/// refusal -- missing, wrong-typed
/// (including `null`, a boolean, or a string such as `"5"`),
/// non-integer (such as `1.5`), or out of range -- so the refusal is
/// `-32602` before the active-project check, like
/// [`required_positive_finite_number`]. The range wording is the
/// bounded-integer parser precedent of [`required_hb_harmonics_for`]
/// (and the project validator's `pacPoints` range refusal).
fn required_bounded_integer_for(
    object: &JsonValue,
    key: &str,
    minimum: i64,
    maximum: i64,
) -> Result<usize, String> {
    match object.get(key) {
        Some(value) => match value.as_i64() {
            Some(number) if (minimum..=maximum).contains(&number) => Ok(number as usize),
            Some(number) => Err(format!(
                "invalid '{key}' {number}: must be between {minimum} and {maximum}"
            )),
            None => Err(format!(
                "invalid '{key}': must be an integer between {minimum} and {maximum}"
            )),
        },
        None => Err(format!("missing JSON integer field '{key}'")),
    }
}

/// Reads the required PXF probe list (`inputSources` for the
/// `simulate` `pxf` arm): a non-empty array of source-name strings,
/// naming `inputSources` on every refusal — missing, wrong-typed
/// (including `null`), empty, a non-string element (naming
/// `inputSources[index]`), or a blank (empty-after-trim) element
/// (naming its index) — so the refusal is `-32602` before the
/// active-project check, like [`required_positive_finite_number`].
/// There is no default probe in PXF (unlike `pac`'s optional
/// `inputSource`), so a missing or empty list is refused here
/// rather than passed to the core. Duplicate, over-cap (more than
/// 8), and unknown names are deliberately NOT checked here: they
/// surface as named runtime errors from the core PXF validation /
/// bound-circuit resolution (the `pac` points-cap precedent).
/// Mirrors the `verilogA` array discipline
/// ([`optional_string_array`] / [`string_array`]).
fn required_pxf_input_sources(object: &JsonValue) -> Result<Vec<String>, String> {
    required_pxf_input_sources_for(object, "inputSources")
}

/// Reads the required PXF probe list named by `key` (`inputSources`
/// for the `simulate` `pxf` arm, `pxfInputSources` for the
/// `experiment.*` PXF group): the shape discipline of
/// [`required_pxf_input_sources`] under the given key name, naming
/// `key` (and `key[index]` for element refusals) on every refusal.
fn required_pxf_input_sources_for(object: &JsonValue, key: &str) -> Result<Vec<String>, String> {
    let member = object.get(key).ok_or_else(|| {
        format!(
            "invalid '{key}': missing JSON array field '{key}'; expected an array \
             of source name strings"
        )
    })?;
    let items = member.as_array().ok_or_else(|| {
        format!(
            "invalid '{key}': JSON value is not an array; expected an array of \
             source name strings"
        )
    })?;
    if items.is_empty() {
        return Err(format!(
            "invalid '{key}': '{key}' must name at least one independent source \
             element (there is no default probe in pxf analysis)"
        ));
    }
    let mut sources = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let source = item.as_str().ok_or_else(|| {
            format!(
                "invalid '{key}': {key}[{index}] is not a string; expected an \
                 array of source name strings"
            )
        })?;
        if source.trim().is_empty() {
            return Err(format!(
                "invalid '{key}[{index}]': '{key}[{index}]' must not be blank; \
                 name an independent source element to drive with a unit phasor"
            ));
        }
        sources.push(source.to_string());
    }
    Ok(sources)
}

/// Reads the `experiment.*` PXF probe list (`pxfInputSources`):
/// the shape discipline of [`required_pxf_input_sources_for`]
/// (an array of non-blank strings; an empty array is refused by
/// the shape helper), extended with the landed project validator's
/// pure-value mirrors, in the validator's wordings and check order
/// (element type/blank during the shape pass, then count, then
/// duplicates): at most 8 entries
/// (`'pxfInputSources' must contain between 1 and 8 entries, found
/// '<count>'`) and no duplicate probe (verbatim string equality;
/// `'pxfInputSources' contains duplicate probe '<name>' at indices
/// <earlier> and <later>`). Probe existence (each name must be an
/// independent source of the bound circuit) is NOT checked here:
/// it remains a core-at-run named refusal, surfacing verbatim
/// through the measure/persist evaluation (see
/// `bound_experiment_analysis`).
fn required_experiment_pxf_input_sources(object: &JsonValue) -> Result<Vec<String>, String> {
    let sources = required_pxf_input_sources_for(object, "pxfInputSources")?;
    if !(1..=8).contains(&sources.len()) {
        return Err(format!(
            "'pxfInputSources' must contain between 1 and 8 entries, found '{}'",
            sources.len()
        ));
    }
    for later in 0..sources.len() {
        for earlier in 0..later {
            if sources[earlier] == sources[later] {
                return Err(format!(
                    "'pxfInputSources' contains duplicate probe '{}' at indices \
                     {earlier} and {later}",
                    sources[later]
                ));
            }
        }
    }
    Ok(sources)
}

pub(crate) fn optional_bool(object: &JsonValue, key: &str) -> Result<bool, String> {
    Ok(optional_bool_option(object, key)?.unwrap_or(false))
}

pub(crate) fn optional_bool_option(object: &JsonValue, key: &str) -> Result<Option<bool>, String> {
    match object.get(key) {
        Some(JsonValue::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err("JSON value is not a boolean".to_string()),
        None => Ok(None),
    }
}

/// Reads an optional number member, falling back to `default`.
pub(crate) fn optional_number(object: &JsonValue, key: &str, default: f64) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => value
            .as_f64()
            .ok_or_else(|| "JSON value is not a number".to_string()),
        None => Ok(default),
    }
}

/// Reads an optional trajectory-step count (`pacSteps`/`pxfSteps`/
/// `pnoiseSteps` for the `simulate` `pac`/`pxf`/`pnoise` arms):
/// absent is `0` (the HB
/// legacy trajectory), and a present value (including `null`)
/// must be a non-negative integer through [`optional_usize`] (the
/// `points` parser precedent), with every refusal `-32602` naming
/// `key` before the active-project check. The core range
/// (`[4*harmonics+1, 20000]` for positive values) is deliberately
/// NOT checked here: it is a named core runtime refusal (the
/// `pac` points-cap precedent).
fn optional_trajectory_steps(object: &JsonValue, key: &str) -> Result<usize, String> {
    match optional_usize(object, key, 0) {
        Ok(steps) => Ok(steps),
        Err(message) => Err(format!(
            "invalid '{key}': {message}; expected a non-negative integer"
        )),
    }
}

/// Reads an optional experiment autonomous flag (`pacAutonomous`/
/// `pxfAutonomous`/`pnoiseAutonomous` for the `experiment.*`
/// PAC/PXF/PNoise groups) through the shared [`optional_bool`]
/// precedent (the `simulate` `autonomous` parse): absent is `false`
/// (the legacy trajectory byte-identically); a present value must
/// be a JSON boolean, and a wrong-typed value (including `null`,
/// `1`, or `"true"`) is `-32602` naming the field as
/// `invalid '<key>': JSON value is not a boolean; expected a
/// boolean` (the `simulate` autonomous wording; the store
/// validator's saved-spec wording is `'<key>' must be a boolean`).
fn experiment_autonomous_bool(object: &JsonValue, key: &str) -> Result<bool, String> {
    match optional_bool(object, key) {
        Ok(value) => Ok(value),
        Err(message) => Err(format!("invalid '{key}': {message}; expected a boolean")),
    }
}

/// The steps-required rule for an autonomous experiment run (the
/// landed project validator's
/// `experiment_validate_autonomous_steps_required`, adapted to the
/// direct-path wording precedent): `autonomous == true` requires
/// the mode's steps key present and positive -- absent or `0` is
/// `-32602` with the validator's wording `'<autonomous_key>'
/// requires '<steps_key>'; <autonomous_key> is true while
/// <steps_key> is absent or 0, <steps_key> must be present and
/// positive when <autonomous_key> is true`. The rule reads the
/// steps integer through [`optional_usize`], so a wrong-typed
/// steps value names the direct steps shape refusal here
/// (identical wording to the steps stage, which runs next); a
/// positive count below the `4*H + 1` floor passes this stage
/// and, for autonomous runs, the floor itself is deferred to the
/// core at the solved period (see
/// [`optional_experiment_trajectory_steps`]). Runs after the
/// mode's values (and, within PNoise, its referral values) and
/// before the steps values.
fn experiment_autonomous_steps_required(
    object: &JsonValue,
    autonomous_key: &str,
    steps_key: &str,
    autonomous: bool,
) -> Result<(), String> {
    if !autonomous {
        return Ok(());
    }
    let required = format!(
        "'{autonomous_key}' requires '{steps_key}'; \
         {autonomous_key} is true while {steps_key} is absent or 0, \
         {steps_key} must be present and positive when {autonomous_key} is true"
    );
    match optional_usize(object, steps_key, 0) {
        Ok(0) => Err(required),
        Ok(_) => Ok(()),
        Err(message) => Err(format!(
            "invalid '{steps_key}': {message}; expected a non-negative integer"
        )),
    }
}

/// Reads an optional experiment trajectory-step count (`pacSteps`/
/// `pxfSteps`/`pnoiseSteps` for the `experiment.*` PAC/PXF/PNoise
/// groups): absent is `0` (the HB legacy trajectory), and a present
/// value must first pass the [`optional_trajectory_steps`] shape
/// discipline (a non-negative integer; wrong-typed including `null`
/// or a boolean, negative, or non-integer such as `1.5` is `-32602`
/// naming `key`). The range and floor are then mirrored from the
/// project validator's pure-value check
/// (`experiment_validate_trajectory_steps` in `icstudio-project`,
/// the landed split): a count above 20000 is refused as
/// `'<key>' must be between 0 and 20000, found '<steps>'`, and a
/// positive count below `4*harmonics + 1` for the same mode's
/// harmonics is refused as `'<key>' must be 0 or at least
/// <minimum> (4*<harmonics label> + 1), found '<steps>'` — both
/// `-32602` before the active-project check, in the steps
/// sub-stage (last within each mode stage; see
/// [`optional_experiment_pss`]). `harmonics` is the mode's already
/// validated retained-harmonic count and `harmonics_label` its
/// argument name (`pacHarmonics`/`pxfHarmonics`/`pnoiseHarmonics`).
/// When `autonomous` is true the floor `4*harmonics + 1` is
/// deferred to the core at the solved period (the landed
/// validator's split: integer/range still checked here, the core
/// names the autonomous floor at run time), so only the range
/// mirror above runs.
fn optional_experiment_trajectory_steps(
    object: &JsonValue,
    key: &str,
    harmonics_label: &str,
    harmonics: usize,
    autonomous: bool,
) -> Result<usize, String> {
    let steps = optional_trajectory_steps(object, key)?;
    if steps > 20_000 {
        return Err(format!(
            "'{key}' must be between 0 and 20000, found '{steps}'"
        ));
    }
    if !autonomous && steps > 0 {
        let minimum = 4 * harmonics + 1;
        if steps < minimum {
            return Err(format!(
                "'{key}' must be 0 or at least {minimum} \
                 (4*{harmonics_label} + 1), found '{steps}'"
            ));
        }
    }
    Ok(steps)
}

/// Reads an optional signed integer member confined to `i32` (the
/// `simulate` `pnoise` `conversionSideband` argument — the signed
/// counterpart of [`optional_usize`], mirroring its wording): absent
/// is `None`; a present value (including `null`) must be an integer
/// fitting `i32`, otherwise the refusal names `key` through the
/// caller (wrong-typed, non-integer such as `1.5`, or out of `i32`
/// range are all `-32602` at the call site before the `-32003`).
/// Negative values are valid (conversion sidebands span `-H..=H`;
/// the magnitude cap is a named core runtime refusal).
fn optional_i32(object: &JsonValue, key: &str) -> Result<Option<i32>, String> {
    match object.get(key) {
        Some(value) => match value.as_i64() {
            Some(number) => i32::try_from(number)
                .map(Some)
                .map_err(|_| format!("field '{key}' must be a signed integer")),
            None => Err("JSON value is not an integer".to_string()),
        },
        None => Ok(None),
    }
}

/// Reads an optional non-negative integer member, falling back to `default`.
pub(crate) fn optional_usize(
    object: &JsonValue,
    key: &str,
    default: usize,
) -> Result<usize, String> {
    match object.get(key) {
        Some(value) => match value.as_i64() {
            Some(number) if number >= 0 => Ok(number as usize),
            Some(_) => Err(format!("field '{key}' must be a non-negative integer")),
            None => Err("JSON value is not an integer".to_string()),
        },
        None => Ok(default),
    }
}

/// Reads a two-net port specification such as `["in","0"]`.
fn port_pair(object: &JsonValue, key: &str) -> Result<(String, String), String> {
    let member = object
        .get(key)
        .ok_or_else(|| format!("missing JSON array field '{key}'"))?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    if items.len() != 2 {
        return Err(format!(
            "field '{key}' must be an array of exactly two net names"
        ));
    }
    let net = |value: &JsonValue| {
        value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "JSON value is not a string".to_string())
    };
    let first = net(&items[0])?;
    let second = net(&items[1])?;
    if first == second {
        return Err(format!("field '{key}' must name two different nets"));
    }
    Ok((first, second))
}

/// Resolves a `(net, reference)` pair to circuit node indices.
fn resolve_port(
    circuit: &Circuit,
    port: &(String, String),
    label: &str,
) -> Result<(usize, usize), String> {
    let index = |net: &str| {
        circuit
            .node_names()
            .iter()
            .position(|name| name == net)
            .ok_or_else(|| format!("{label}: unknown net '{net}'"))
    };
    Ok((index(&port.0)?, index(&port.1)?))
}

/// Bounded JSON summary of an S-parameter sweep: at most
/// [`MAX_RF_SAMPLES`] uniformly strided frequency samples (endpoints always
/// included) plus reciprocity and unitarity worst cases.
fn sparams_json(schematic: &str, sparams: &Sparams, z0: f64, start: f64, stop: f64) -> String {
    let indices = crate::results::sample_indices(sparams.points(), MAX_RF_SAMPLES);
    let samples = indices
        .iter()
        .map(|index| {
            format!(
                "{{\"frequency\":{},\"s11\":{},\"s21\":{},\"s12\":{},\"s22\":{}}}",
                json_number(sparams.frequencies[*index]),
                json_number(sparams.s11[*index].magnitude()),
                json_number(sparams.s21[*index].magnitude()),
                json_number(sparams.s12[*index].magnitude()),
                json_number(sparams.s22[*index].magnitude())
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"schematic\":{},\"z0\":{},\"start\":{},\"stop\":{},\"points\":{},\"sampled\":{},\
\"samples\":[{samples}],\"worstCase\":{{\"reciprocity\":{},\"unitarity\":{}}}}}",
        json_string(schematic),
        json_number(z0),
        json_number(start),
        json_number(stop),
        sparams.points(),
        indices.len(),
        json_number(sparams.reciprocity_error()),
        json_number(sparams.unitarity_error())
    )
}

/// A finite JSON number with six significant digits.
fn json_number(value: f64) -> String {
    significant(value, 6).unwrap_or_else(|_| "null".to_string())
}

/// The `,"persistedRuns":[...]` output member shared by
/// `experiment.corners`, `experiment.montecarlo`, and `experiment.yield`
/// with `persist=true`: one entry per corner/sample in input order, the
/// stored run id for a measured-and-persisted entry and `null` for a
/// failed one. Absent entirely (empty string) when `persist` was not
/// given, keeping the legacy output byte-identical. The list length is
/// bounded by the corner/sample bounds
/// ([`MAX_EXPERIMENT_CORNER_VALUES`] /
/// [`MAX_EXPERIMENT_MONTECARLO_SAMPLES`]).
fn experiment_persisted_runs_json(persisted_runs: Option<&[Option<String>]>) -> String {
    match persisted_runs {
        Some(runs) => format!(
            ",\"persistedRuns\":[{}]",
            runs.iter()
                .map(|run| match run {
                    Some(run_id) => json_string(run_id),
                    None => "null".to_string(),
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
        None => String::new(),
    }
}

/// The bounded JSON body of `experiment.corners`, with the CLI-identical
/// keys `{schematic,parameter,measure,corners,summary,failed}` plus,
/// only with `persist=true`, `persistedRuns` after `failed` (see the
/// CLI `experiment corners` output).
fn experiment_corners_json(
    schematic_name: &str,
    parameter: &str,
    measure: &str,
    results: &[(String, Result<f64, String>)],
    summary: Option<&icstudio_experiment::Summary>,
    failed: usize,
    persisted_runs: Option<&[Option<String>]>,
) -> String {
    let corners = results
        .iter()
        .map(|(name, result)| match result {
            Ok(value) => format!(
                "{{\"name\":{},\"value\":{},\"error\":null}}",
                json_string(name),
                experiment_corner_number(*value)
            ),
            Err(error) => format!(
                "{{\"name\":{},\"value\":null,\"error\":{}}}",
                json_string(name),
                json_string(error)
            ),
        })
        .collect::<Vec<_>>();
    let summary = match summary {
        Some(summary) => format!(
            "{{\"count\":{},\"mean\":{},\"stddev\":{},\"min\":{},\"max\":{},\"p05\":{},\"p50\":{},\"p95\":{}}}",
            summary.count,
            experiment_corner_number(summary.mean),
            experiment_corner_number(summary.stddev),
            experiment_corner_number(summary.min),
            experiment_corner_number(summary.max),
            experiment_corner_number(summary.p05),
            experiment_corner_number(summary.p50),
            experiment_corner_number(summary.p95)
        ),
        None => "null".to_string(),
    };
    let persisted_runs = experiment_persisted_runs_json(persisted_runs);
    format!(
        "{{\"schematic\":{},\"parameter\":{},\"measure\":{},\"corners\":[{}],\"summary\":{summary},\"failed\":{failed}{persisted_runs}}}",
        json_string(schematic_name),
        json_string(parameter),
        json_string(measure),
        corners.join(",")
    )
}

/// A corner number rendered exactly as the CLI renders it (`0` for zero,
/// otherwise the full `Display` text), so parsed corner values and the
/// summary equal the direct computation; a non-finite value (unreachable
/// for successful corners) becomes `null`, as JSON cannot represent it.
fn experiment_corner_number(value: f64) -> String {
    if !value.is_finite() {
        "null".to_string()
    } else if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// One measured Monte Carlo sample: its drawn parameters beside its
/// measurement `Result` (the unit of the manual checked iteration in
/// `experiment_montecarlo_tool`), and the run id stored for it with
/// `persist=true` (`None` without the flag or when the sample failed).
struct MonteCarloSampleOutcome {
    parameters: BTreeMap<String, f64>,
    result: Result<f64, String>,
    persisted_run: Option<String>,
}

/// The bounded JSON body of `experiment.montecarlo`, with the
/// CLI-identical keys
/// `{schematic,measure,seed,algorithm,samples,summary,failed}` plus,
/// only with `persist=true`, `persistedRuns` after `failed` (see the
/// CLI `experiment montecarlo` output).
fn experiment_montecarlo_json(
    schematic_name: &str,
    measure: &str,
    seed: u64,
    results: &[MonteCarloSampleOutcome],
    summary: Option<&icstudio_experiment::Summary>,
    failed: usize,
    persisted_runs: Option<&[Option<String>]>,
) -> String {
    let samples = results
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let parameters = sample
                .parameters
                .iter()
                .map(|(name, value)| {
                    format!(
                        "{}:{}",
                        json_string(name),
                        experiment_corner_number(*value)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            match &sample.result {
                Ok(value) => format!(
                    "{{\"index\":{index},\"parameters\":{{{parameters}}},\"value\":{},\"error\":null}}",
                    experiment_corner_number(*value)
                ),
                Err(error) => format!(
                    "{{\"index\":{index},\"parameters\":{{{parameters}}},\"value\":null,\"error\":{}}}",
                    json_string(error)
                ),
            }
        })
        .collect::<Vec<_>>();
    let persisted_runs = experiment_persisted_runs_json(persisted_runs);
    format!(
        "{{\"schematic\":{},\"measure\":{},\"seed\":{seed},\"algorithm\":{},\"samples\":[{}],\"summary\":{},\"failed\":{failed}{persisted_runs}}}",
        json_string(schematic_name),
        json_string(measure),
        json_string(icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION),
        samples.join(","),
        experiment_summary_json(summary)
    )
}

/// Two-sided standard normal quantile for a 95% interval; the same
/// constant [`icstudio_experiment::yield_estimate`] uses (it is not
/// exported, so the mirror in [`experiment_yield_outcome`] restates it,
/// exactly as the CLI `experiment yield` mirror does).
const EXPERIMENT_YIELD_Z_95: f64 = 1.959_963_984_540_054;

/// The yield fraction and Wilson 95% interval for `(passing, samples)`,
/// mirroring [`icstudio_experiment::yield_estimate`] exactly (see
/// [`McpServer::experiment_yield_tool`] for why the counting is mirrored
/// rather than delegated): the same `z`, denominator, center, and
/// half-width, clamped to `[0, 1]`, with the degenerate ends pinned (a
/// zero lower bound when `passing == 0`, a unit upper bound when
/// `passing == samples`) and the `samples == 0` case returning a `NaN`
/// fraction with a `(0, 1)` interval. The result is returned in the
/// library's [`icstudio_experiment::YieldResult`] shape.
fn experiment_yield_outcome(passing: usize, samples: usize) -> icstudio_experiment::YieldResult {
    if samples == 0 {
        return icstudio_experiment::YieldResult {
            samples,
            passing,
            yield_fraction: f64::NAN,
            confidence_interval_95: (0.0, 1.0),
        };
    }
    let n = samples as f64;
    let p = passing as f64 / n;
    let z_squared = EXPERIMENT_YIELD_Z_95 * EXPERIMENT_YIELD_Z_95;
    let denominator = 1.0 + z_squared / n;
    let center = (p + z_squared / (2.0 * n)) / denominator;
    let half = EXPERIMENT_YIELD_Z_95 / denominator
        * (p * (1.0 - p) / n + z_squared / (4.0 * n * n)).sqrt();
    let lower = if passing == 0 {
        0.0
    } else {
        (center - half).max(0.0)
    };
    let upper = if passing == samples {
        1.0
    } else {
        (center + half).min(1.0)
    };
    icstudio_experiment::YieldResult {
        samples,
        passing,
        yield_fraction: p,
        confidence_interval_95: (lower, upper),
    }
}

/// The bounded JSON body of `experiment.yield`, with the CLI-identical
/// keys
/// `{schematic,measure,spec,seed,samples,passing,failedMeasures,yield,confidenceInterval95}`
/// (see the CLI `experiment yield` output), plus — only with
/// `persist=true` — `persistedRuns` after `confidenceInterval95`, the
/// last legacy key (the `experiment.corners`/`experiment.montecarlo`
/// placement analogue: after `failed`, the last legacy key there).
/// Numbers are rendered exactly as `experiment.corners` renders them
/// ([`experiment_corner_number`]: `0` for zero, otherwise the full
/// `Display` text), so parsed values equal the direct computation; a
/// non-finite yield fraction (only the `samples == 0` degenerate,
/// unreachable through the `1..=256` samples range) becomes `null`, as
/// JSON cannot represent it.
fn experiment_yield_json(
    schematic_name: &str,
    measure: &str,
    spec: (f64, f64),
    seed: u64,
    outcome: &icstudio_experiment::YieldResult,
    failed_measures: usize,
    persisted_runs: Option<&[Option<String>]>,
) -> String {
    let persisted_runs = experiment_persisted_runs_json(persisted_runs);
    format!(
        "{{\"schematic\":{},\"measure\":{},\"spec\":{{\"low\":{},\"high\":{}}},\"seed\":{seed},\"samples\":{},\"passing\":{},\"failedMeasures\":{failed_measures},\"yield\":{},\"confidenceInterval95\":[{},{}]{persisted_runs}}}",
        json_string(schematic_name),
        json_string(measure),
        experiment_corner_number(spec.0),
        experiment_corner_number(spec.1),
        outcome.samples,
        outcome.passing,
        experiment_corner_number(outcome.yield_fraction),
        experiment_corner_number(outcome.confidence_interval_95.0),
        experiment_corner_number(outcome.confidence_interval_95.1)
    )
}

/// The persisted re-run outcome of `experiment.optimize` with
/// `persist=true`: the stored run id, or `None` when no run was stored
/// (a null objective stores nothing; a failed re-run stores nothing
/// either). `persist_error` names the persistence failure and is set
/// only when the objective was finite but the persisted re-run failed.
/// Passed to [`experiment_optimize_json`] as an `Option`: the outer
/// `None` means `persist` was absent or false (no output keys at all).
struct ExperimentOptimizePersisted {
    run_id: Option<String>,
    persist_error: Option<String>,
}

/// The bounded JSON body of `experiment.optimize`, with the
/// CLI-identical keys
/// `{schematic,measure,target,parameters,objective,iterations,converged,history,historyLength}`
/// (see the CLI `experiment optimize` output), plus — only with
/// `persist=true` — `persistedRun` immediately after `historyLength`
/// (mirroring `experiment.corners`, where `persistedRuns` follows
/// `failed`, the last legacy key; JSON consumers do not depend on key
/// order, but the tests pin this placement), and a `persistError`
/// string after it only when a finite objective's persisted re-run
/// failed. The result's parameters
/// are the minimizer's normalized unit-box coordinates;
/// `actual_bounds` denormalizes them back to absolute base units for
/// the output. Numbers are rendered exactly as `experiment.corners`
/// renders them ([`experiment_corner_number`]: `0` for zero, otherwise
/// the full `Display` text), so parsed values equal the direct
/// computation; a non-finite objective or history entry (the objective
/// errored before any value was accepted) becomes `null`, as JSON
/// cannot represent it. `history` shows at most the first
/// [`MAX_EXPERIMENT_OPTIMIZE_HISTORY`] entries; `historyLength` is the
/// exact length.
fn experiment_optimize_json(
    schematic_name: &str,
    measure: &str,
    target: f64,
    result: &icstudio_experiment::OptimizeResult,
    actual_bounds: &BTreeMap<String, (f64, f64)>,
    persisted: Option<&ExperimentOptimizePersisted>,
) -> String {
    let parameters = result
        .parameters
        .values
        .iter()
        .map(|(name, u)| {
            let (low, high) = actual_bounds[name];
            let actual = low + u * (high - low);
            format!("{}:{}", json_string(name), experiment_corner_number(actual))
        })
        .collect::<Vec<_>>()
        .join(",");
    let objective = if result.objective.is_finite() {
        experiment_corner_number(result.objective)
    } else {
        "null".to_string()
    };
    let history = result
        .history
        .iter()
        .take(MAX_EXPERIMENT_OPTIMIZE_HISTORY)
        .map(|value| experiment_corner_number(*value))
        .collect::<Vec<_>>()
        .join(",");
    // Absent entirely (empty string) when `persist` was not given,
    // keeping the legacy output byte-identical.
    let persisted = match persisted {
        Some(outcome) => {
            let run_id = match &outcome.run_id {
                Some(run_id) => json_string(run_id),
                None => "null".to_string(),
            };
            let persist_error = match &outcome.persist_error {
                Some(error) => format!(",\"persistError\":{}", json_string(error)),
                None => String::new(),
            };
            format!(",\"persistedRun\":{run_id}{persist_error}")
        }
        None => String::new(),
    };
    format!(
        "{{\"schematic\":{},\"measure\":{},\"target\":{},\"parameters\":{{{parameters}}},\"objective\":{objective},\"iterations\":{},\"converged\":{},\"history\":[{history}],\"historyLength\":{}{persisted}}}",
        json_string(schematic_name),
        json_string(measure),
        experiment_corner_number(target),
        result.iterations,
        result.converged,
        result.history.len()
    )
}

/// The persisted nominal re-run outcome of `experiment.sensitivity`
/// with `persist=true`: the stored run id, or `None` when no run was
/// stored (a failed re-run stores nothing). `persist_error` names the
/// persistence failure and is set only when the re-run failed after
/// every gradient succeeded. Passed to
/// [`experiment_sensitivity_json`] as an `Option`: the outer `None`
/// means `persist` was absent or false (no output keys at all).
struct ExperimentSensitivityPersisted {
    run_id: Option<String>,
    persist_error: Option<String>,
}

/// The computed sensitivity workspace of one `experiment.sensitivity`
/// call, borrowed into [`experiment_sensitivity_json`]: the nominal
/// parameter values, the central-difference gradients, and the library's
/// relative sensitivities, all keyed by parameter name. Every name in
/// `sensitivities` also appears in the other two maps by construction.
struct ExperimentSensitivityValues<'a> {
    nominal_parameters: &'a BTreeMap<String, f64>,
    gradient: &'a BTreeMap<String, f64>,
    sensitivities: &'a BTreeMap<String, f64>,
}

/// The bounded JSON body of `experiment.sensitivity`, with the
/// CLI-identical keys `{schematic,measure,nominal,stepScale,sensitivities}`
/// (see the CLI `experiment sensitivity` output), plus — only with
/// `persist=true` — `persistedRun` immediately after `sensitivities`
/// (mirroring `experiment.corners`, where `persistedRuns` follows
/// `failed`, the last legacy key; JSON consumers do not depend on key
/// order, but the tests pin this placement), and a `persistError`
/// string after it only when the persisted nominal re-run failed.
/// `values.sensitivities` iterates in the library's sorted parameter
/// order; every name it reports also appears in `values.nominal_parameters`
/// and `values.gradient` by construction. Numbers are rendered exactly
/// as `experiment.corners` renders them ([`experiment_corner_number`]);
/// a non-finite sensitivity has no JSON number spelling, so it is
/// `null` with `"nonFinite":true` instead of ever printing `inf`/`NaN`,
/// and a finite one carries `"nonFinite":false`.
fn experiment_sensitivity_json(
    schematic_name: &str,
    measure: &str,
    nominal_output: f64,
    step_scale: f64,
    values: &ExperimentSensitivityValues<'_>,
    persisted: Option<&ExperimentSensitivityPersisted>,
) -> String {
    let entries = values
        .sensitivities
        .iter()
        .map(|(parameter, value)| {
            let (value_json, non_finite) = if value.is_finite() {
                (experiment_corner_number(*value), false)
            } else {
                ("null".to_string(), true)
            };
            format!(
                "{{\"parameter\":{},\"value\":{value_json},\"gradient\":{},\"nominal\":{},\"nonFinite\":{non_finite}}}",
                json_string(parameter),
                experiment_corner_number(values.gradient[parameter]),
                experiment_corner_number(values.nominal_parameters[parameter])
            )
        })
        .collect::<Vec<_>>();
    // Absent entirely (empty string) when `persist` was not given,
    // keeping the legacy output byte-identical.
    let persisted = match persisted {
        Some(outcome) => {
            let run_id = match &outcome.run_id {
                Some(run_id) => json_string(run_id),
                None => "null".to_string(),
            };
            let persist_error = match &outcome.persist_error {
                Some(error) => format!(",\"persistError\":{}", json_string(error)),
                None => String::new(),
            };
            format!(",\"persistedRun\":{run_id}{persist_error}")
        }
        None => String::new(),
    };
    format!(
        "{{\"schematic\":{},\"measure\":{},\"nominal\":{},\"stepScale\":{},\"sensitivities\":[{}]{persisted}}}",
        json_string(schematic_name),
        json_string(measure),
        experiment_corner_number(nominal_output),
        experiment_corner_number(step_scale),
        entries.join(",")
    )
}

/// The `summary` member shared by `experiment.corners` and
/// `experiment.montecarlo`: the [`icstudio_experiment::Summary`] fields,
/// or `null` when there are no successful measurements.
fn experiment_summary_json(summary: Option<&icstudio_experiment::Summary>) -> String {
    match summary {
        Some(summary) => format!(
            "{{\"count\":{},\"mean\":{},\"stddev\":{},\"min\":{},\"max\":{},\"p05\":{},\"p50\":{},\"p95\":{}}}",
            summary.count,
            experiment_corner_number(summary.mean),
            experiment_corner_number(summary.stddev),
            experiment_corner_number(summary.min),
            experiment_corner_number(summary.max),
            experiment_corner_number(summary.p05),
            experiment_corner_number(summary.p50),
            experiment_corner_number(summary.p95)
        ),
        None => "null".to_string(),
    }
}

/// Appends one experiment run-history line through the shared store,
/// best-effort: a recording failure (creating the directory, reading
/// the log to allocate `seq`, opening or writing the append) is
/// silently ignored and the tool call still succeeds with its normal
/// result and unchanged output shape.
///
/// This is the documented MCP analogue of the CLI's warn-and-succeed
/// (`warning: cannot record experiment history: ...` on stderr, exit
/// 0): this gateway has no stderr-warning or warnings-field convention
/// in any neighbour tool, so the deterministic choice here is silent
/// best-effort — the experiment outcome is never lost or re-coded
/// because the history log could not be written.
fn record_experiment_history(project: &Path, record: ExperimentHistoryRecord) {
    let _ = ExperimentStore::append_history(project, &record);
}

/// Parses a summary JSON text built by these handlers (finite numbers
/// or an explicit `null` throughout, so it always parses) into the
/// store record's summary value, preserving member order.
fn history_summary(summary_json: &str) -> JsonValue {
    parse(summary_json).expect("handler-built summary JSON is valid")
}

/// The montecarlo/yield variations of one call in the primitive form
/// the shared history descriptor builders in `icstudio-project`
/// consume, so MCP and CLI descriptors (and thus `inputHash`es) agree
/// byte-for-byte on the same parsed inputs.
fn experiment_history_variations(
    variations: &[icstudio_experiment::Variation],
) -> Vec<ExperimentHistoryVariation> {
    variations
        .iter()
        .map(|variation| match variation.distribution {
            icstudio_experiment::Distribution::Normal { mean, stddev } => {
                ExperimentHistoryVariation::Normal {
                    parameter: variation.parameter.clone(),
                    mean,
                    stddev,
                }
            }
            icstudio_experiment::Distribution::Uniform { low, high } => {
                ExperimentHistoryVariation::Uniform {
                    parameter: variation.parameter.clone(),
                    low,
                    high,
                }
            }
        })
        .collect()
}

/// Reads a required unsigned 64-bit integer member (the
/// `experiment.montecarlo` `seed`).
///
/// Unlike [`required_u64`], which routes through `i64`, the seed is
/// parsed from the number's exact source text as a `u64`, so the full
/// unsigned range the CLI accepts (`--seed` is a `u64`) is honoured;
/// floats, exponents, and negatives are refused.
fn required_seed(object: &JsonValue, key: &str) -> Result<u64, String> {
    match object.get(key) {
        Some(JsonValue::Number(raw)) => raw
            .parse::<u64>()
            .map_err(|_| format!("field '{key}' must be an unsigned 64-bit integer")),
        Some(_) => Err("JSON value is not an integer".to_string()),
        None => Err(format!("missing JSON integer field '{key}'")),
    }
}

/// Parses the `experiment.montecarlo` `variations` array (see
/// [`montecarlo_variations_for`] for the shared validation).
fn montecarlo_variations(
    arguments: &JsonValue,
) -> Result<Vec<icstudio_experiment::Variation>, String> {
    montecarlo_variations_for(arguments, "experiment.montecarlo")
}

/// Parses the `variations` array shared by `experiment.montecarlo` and
/// `experiment.yield` (in the CLI the variation parser is likewise shared).
///
/// The chosen shape (documented in the tool schema) is one object per
/// varied parameter: `{parameter, uniform:{low,high}}` or
/// `{parameter, normal:{mean,stddev}}`, with exactly one distribution
/// object and finite numbers in absolute base units. Unknown fields
/// (including a flat `kind` discriminator or an unknown distribution
/// key), a missing or empty `parameter`, both/neither distributions,
/// missing or non-finite distribution numbers, and a duplicate
/// parameter are all refused; a parameter may be varied only once,
/// because two distributions for one parameter would make the draw
/// order ambiguous to the caller. Degenerate-but-finite arguments
/// (reversed uniform bounds, a negative standard deviation) are
/// accepted; [`icstudio_experiment::MonteCarlo`] defines their
/// semantics, mirroring the CLI `--variation` grammar. `tool` names the
/// calling tool in the empty-array message only, so the shared parser
/// reports `experiment.yield` there when called from that tool while
/// keeping the `experiment.montecarlo` wording for Monte Carlo.
fn montecarlo_variations_for(
    arguments: &JsonValue,
    tool: &str,
) -> Result<Vec<icstudio_experiment::Variation>, String> {
    let member = arguments
        .get("variations")
        .ok_or_else(|| "missing JSON array field 'variations'".to_string())?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    if items.is_empty() {
        return Err(format!(
            "{tool} 'variations' requires at least one variation"
        ));
    }
    let mut variations: Vec<icstudio_experiment::Variation> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let context = format!("variation {index}");
        reject_unknown_fields(item, &["parameter", "normal", "uniform"], &context)?;
        let parameter = required_string(item, "parameter")?;
        if parameter.is_empty() {
            return Err(format!("{context}: 'parameter' must be a non-empty string"));
        }
        let distribution = match (item.get("normal"), item.get("uniform")) {
            (Some(normal), None) => {
                let dist_context = format!("{context}.normal");
                reject_unknown_fields(normal, &["mean", "stddev"], &dist_context)?;
                icstudio_experiment::Distribution::Normal {
                    mean: finite_variation_number(normal, "mean", &dist_context)?,
                    stddev: finite_variation_number(normal, "stddev", &dist_context)?,
                }
            }
            (None, Some(uniform)) => {
                let dist_context = format!("{context}.uniform");
                reject_unknown_fields(uniform, &["low", "high"], &dist_context)?;
                icstudio_experiment::Distribution::Uniform {
                    low: finite_variation_number(uniform, "low", &dist_context)?,
                    high: finite_variation_number(uniform, "high", &dist_context)?,
                }
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "{context}: exactly one of 'normal' or 'uniform' is required; got both"
                ));
            }
            (None, None) => {
                return Err(format!(
                    "{context}: exactly one of 'normal' or 'uniform' is required; got neither"
                ));
            }
        };
        if variations
            .iter()
            .any(|variation| variation.parameter == parameter)
        {
            return Err(format!(
                "duplicate variation parameter '{parameter}' in {context}; \
                 each parameter may be varied only once"
            ));
        }
        variations.push(icstudio_experiment::Variation {
            parameter,
            distribution,
        });
    }
    Ok(variations)
}

/// Reads one required finite number of a variation distribution.
fn finite_variation_number(object: &JsonValue, key: &str, context: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| format!("{context}: '{key}' must be a finite number")),
        None => Err(format!("missing JSON number field '{key}'")),
    }
}

/// Parses the `experiment.yield` `spec` object: `{low, high}` finite
/// numbers with `low <= high`, mirroring the CLI `experiment yield`
/// `--spec LOW:HIGH` grammar ([`parse_experiment_yield_spec`] in the CLI).
/// `low == high` is allowed (an exact-value pass on the measured voltage);
/// `low > high` is refused. Unknown fields, a non-object spec, missing
/// bounds, and non-finite or non-number bounds are likewise refused. The
/// bounds delimit the MEASURED node voltage, not a parameter draw (see
/// [`McpServer::experiment_yield_tool`]).
fn experiment_yield_spec(arguments: &JsonValue) -> Result<(f64, f64), String> {
    let spec = arguments
        .get("spec")
        .ok_or_else(|| "missing JSON object field 'spec'".to_string())?;
    reject_unknown_fields(spec, &["low", "high"], "spec")?;
    let low = finite_variation_number(spec, "low", "spec")?;
    let high = finite_variation_number(spec, "high", "spec")?;
    if low > high {
        return Err(format!(
            "experiment.yield 'spec' bounds must satisfy low <= high (low > high), got ({low}, {high})"
        ));
    }
    Ok((low, high))
}

/// The parsed `experiment.optimize` `parameters`: the normalized
/// unit-box vector the minimizer runs over, plus each parameter's actual
/// `(low, high)` bounds for denormalizing candidates and the best values.
struct ExperimentOptimizeParameters {
    normalized: icstudio_experiment::Parameters,
    actual_bounds: BTreeMap<String, (f64, f64)>,
    /// The `PARAM=LOW:HIGH[:START]` spec of each parameter in argument
    /// number text, for the history `inputHash` descriptor — the same
    /// spellings the CLI hashes from its `--param` texts (and, through
    /// a saved setup, from the stored number texts).
    descriptor_specs: Vec<String>,
}

/// Parses the `experiment.optimize` `parameters` array.
///
/// The chosen shape (documented in the tool schema) is one object per
/// optimized parameter: `{name, low, high, start?}` with finite `low`,
/// `high`, and optional `start` in the ABSOLUTE base units of the
/// parameter (a current value is formatted with `Display` and passed
/// verbatim as the override string, with no suffix scaling, so
/// `low` 500 to `high` 3000 for a resistor searches ohms). Unknown
/// fields, a missing or empty `name`, missing or non-finite numbers,
/// `low >= high`, and a duplicate parameter are all refused; a
/// parameter may be optimized only once, because two boxes for one
/// parameter would make the search ambiguous to the caller.
/// `start` defaults to the midpoint of the bounds (halved before
/// summing so huge finite bounds cannot overflow), mirroring the CLI
/// `PARAM=LOW:HIGH[:START]` grammar. The collected vector is built
/// through [`icstudio_experiment::Parameters::new`] with normalized
/// unit-box values `(start - low) / (high - low)` and bounds
/// `(0.0, 1.0)`, so finiteness is enforced by
/// [`icstudio_experiment::Parameters::validate`] as well; the returned
/// `actual_bounds` carries the actual `(low, high)` per parameter for
/// denormalizing candidates during the run and the best values for the
/// output.
fn experiment_optimize_parameters(
    arguments: &JsonValue,
) -> Result<ExperimentOptimizeParameters, String> {
    let member = arguments
        .get("parameters")
        .ok_or_else(|| "missing JSON array field 'parameters'".to_string())?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    if items.is_empty() {
        return Err("experiment.optimize 'parameters' requires at least one parameter".to_string());
    }
    let mut values = BTreeMap::new();
    let mut bounds = BTreeMap::new();
    let mut actual_bounds = BTreeMap::new();
    let mut descriptor_specs = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let context = format!("parameter {index}");
        reject_unknown_fields(item, &["name", "low", "high", "start"], &context)?;
        let parameter = required_string(item, "name")?;
        if parameter.is_empty() {
            return Err(format!("{context}: 'name' must be a non-empty string"));
        }
        let named_context = format!("{context} ('{parameter}')");
        let low = finite_parameter_number(item, "low", &named_context)?;
        let high = finite_parameter_number(item, "high", &named_context)?;
        if low >= high {
            return Err(format!(
                "bounds for '{parameter}' must satisfy low < high, got ({low}, {high})"
            ));
        }
        let start = match item.get("start") {
            Some(_) => finite_parameter_number(item, "start", &named_context)?,
            // The documented default start: the midpoint of the bounds
            // (halved before summing so huge finite bounds cannot
            // overflow).
            None => low / 2.0 + high / 2.0,
        };
        if values.contains_key(&parameter) {
            return Err(format!(
                "duplicate parameter '{parameter}' in {context}; \
                 each parameter may be optimized only once"
            ));
        }
        // Normalize the start into the unit box; `minimize` clamps it
        // back into [0, 1] before evaluating, as it clamped the absolute
        // start into its bounds before normalization.
        let normalized_start = (start - low) / (high - low);
        values.insert(parameter.clone(), normalized_start);
        bounds.insert(parameter.clone(), (0.0, 1.0));
        // The descriptor spec in the argument's own number text (the
        // finite checks above have already validated these numbers);
        // an absent `start` stays absent, exactly as in the CLI grammar.
        let raw_number = |key: &str| match item.get(key) {
            Some(JsonValue::Number(raw)) => raw.clone(),
            _ => unreachable!("finite_parameter_number validated '{key}' above"),
        };
        let mut spec_text = format!("{parameter}={}:{}", raw_number("low"), raw_number("high"));
        if item.get("start").is_some() {
            spec_text.push_str(&format!(":{}", raw_number("start")));
        }
        descriptor_specs.push(spec_text);
        actual_bounds.insert(parameter, (low, high));
    }
    let normalized = icstudio_experiment::Parameters::new(values, bounds)
        .map_err(|error| format!("invalid parameters for experiment.optimize: {error}"))?;
    Ok(ExperimentOptimizeParameters {
        normalized,
        actual_bounds,
        descriptor_specs,
    })
}

/// Reads one required finite number of an optimized parameter, naming
/// the parameter in `context` so a bad bound or start is attributable.
fn finite_parameter_number(object: &JsonValue, key: &str, context: &str) -> Result<f64, String> {
    match object.get(key) {
        Some(value) => value
            .as_f64()
            .filter(|number| number.is_finite())
            .ok_or_else(|| format!("{context}: '{key}' must be a finite number")),
        None => Err(format!("{context}: missing JSON number field '{key}'")),
    }
}

/// Parses the optional `inputs` object: each member is either one logic value
/// (constant from time zero) or an array of `[time, logic]` pairs.
fn digital_inputs(arguments: &JsonValue) -> Result<BTreeMap<String, Vec<(f64, Logic)>>, String> {
    let Some(member) = arguments.get("inputs") else {
        return Ok(BTreeMap::new());
    };
    let JsonValue::Object(members) = member else {
        return Err("inputs is not an object".to_string());
    };
    let mut inputs = BTreeMap::new();
    for (net, value) in members.iter() {
        let waveform = match value {
            JsonValue::String(text) => vec![(0.0, logic_value(text)?)],
            JsonValue::Array(items) => {
                let mut waveform = Vec::with_capacity(items.len());
                for item in items {
                    let pair = item
                        .as_array()
                        .ok_or_else(|| format!("inputs.{net}: event is not an array"))?;
                    if pair.len() != 2 {
                        return Err(format!("inputs.{net}: event must be [time, logic]"));
                    }
                    let time = pair[0]
                        .as_f64()
                        .ok_or_else(|| format!("inputs.{net}: event time is not a number"))?;
                    if !time.is_finite() || time < 0.0 {
                        return Err(format!(
                            "inputs.{net}: event time must be finite and non-negative"
                        ));
                    }
                    let text = pair[1]
                        .as_str()
                        .ok_or_else(|| format!("inputs.{net}: event value is not a string"))?;
                    waveform.push((time, logic_value(text)?));
                }
                waveform
            }
            _ => {
                return Err(format!(
                    "inputs.{net}: expected a logic string or an array of [time, logic] pairs"
                ));
            }
        };
        inputs.insert(net.to_string(), waveform);
    }
    Ok(inputs)
}

/// One four-state logic literal from the MCP surface.
fn logic_value(text: &str) -> Result<Logic, String> {
    Logic::parse(text)
        .ok_or_else(|| format!("unknown logic value '{text}'; expected 0, 1, x, or z"))
}

/// Default stop time: the last scheduled input event, or zero.
fn digital_default_stop(inputs: &BTreeMap<String, Vec<(f64, Logic)>>) -> f64 {
    inputs
        .values()
        .flat_map(|waveform| waveform.iter().map(|(time, _)| *time))
        .reduce(f64::max)
        .unwrap_or(0.0)
}

/// Bounded JSON summary of a digital trace: transition count, first and last
/// time per net, and at most [`MAX_DIGITAL_NETS`] nets with at most
/// [`MAX_DIGITAL_TRANSITIONS`] transitions each.
fn digital_trace_json(circuit: &DigitalCircuit, stop_time: f64, trace: &DigitalTrace) -> String {
    let mut nets = Vec::new();
    let mut nets_truncated = false;
    for (index, (net, transitions)) in trace.transitions.iter().enumerate() {
        if index >= MAX_DIGITAL_NETS {
            nets_truncated = true;
            break;
        }
        let truncated = transitions.len() > MAX_DIGITAL_TRANSITIONS;
        let shown = transitions
            .iter()
            .take(MAX_DIGITAL_TRANSITIONS)
            .map(|(time, value)| format!("[{},\"{}\"]", json_number(*time), value.name()))
            .collect::<Vec<_>>()
            .join(",");
        let first = transitions.first().map(|(time, _)| *time).unwrap_or(0.0);
        let last = transitions.last().map(|(time, _)| *time).unwrap_or(0.0);
        nets.push(format!(
            "{{\"net\":{},\"count\":{},\"first\":{},\"last\":{},\"transitions\":[{shown}],\"truncated\":{truncated}}}",
            json_string(net),
            transitions.len(),
            json_number(first),
            json_number(last)
        ));
    }
    format!(
        "{{\"circuit\":{},\"stopTime\":{},\"events\":{},\"netCount\":{},\"netsTruncated\":{nets_truncated},\"nets\":[{}]}}",
        json_string(&circuit.name),
        json_number(stop_time),
        trace.events,
        trace.transitions.len(),
        nets.join(",")
    )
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

/// Reads the `type` member of a `set_parameter_def` operation,
/// accepting `paramType`/`param_type` as aliases for the
/// [`ParameterDef`] field name. Exactly one of the three spellings
/// must be present. Mirrors the CLI patch parser.
fn parameter_def_type(json: &JsonValue) -> Result<ParameterType, String> {
    let present = ["type", "paramType", "param_type"]
        .into_iter()
        .filter(|key| json.get(key).is_some())
        .collect::<Vec<_>>();
    match present.as_slice() {
        [key] => {
            let text = required_string(json, key)?;
            ParameterType::parse(&text).map_err(|error| error.0)
        }
        [] => Err("missing JSON string field 'type'".to_string()),
        keys => Err(format!(
            "fields {} are mutually exclusive; provide only 'type'",
            keys.iter()
                .map(|key| format!("'{key}'"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Reads an optional string bound (`min`/`max`): absent or JSON
/// `null` is no bound, a string is the bound as written.
fn optional_bound_string(object: &JsonValue, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        Some(JsonValue::Null) | None => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| "JSON value is not a string".to_string()),
    }
}

/// Reads the optional `visible` member of a `set_parameter_def`
/// operation, defaulting to `true` (the `ParameterDef::new` shape).
fn optional_visible(object: &JsonValue) -> Result<bool, String> {
    match object.get("visible") {
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(_) => Err("JSON value is not a boolean".to_string()),
        None => Ok(true),
    }
}

fn optional_string_array(object: &JsonValue, key: &str) -> Result<Vec<String>, String> {
    if object.get(key).is_none() {
        return Ok(Vec::new());
    }
    string_array(object, key)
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
        "set_parameter_def" => {
            // Field names mirror the `parameterDefinitions` summary
            // members (`name`, `type`, `min`, `max`, `visible`,
            // `values`): `name` and `type` are required (`paramType`
            // and `param_type` are accepted aliases for `type`), the
            // rest default to the `ParameterDef::new` shape (no
            // bounds, no values, visible). Semantic rules (enum
            // values, bounds per type, declared name) are checked
            // when the whole patch re-validates at apply time.
            reject_unknown_fields(
                json,
                &[
                    "op",
                    "name",
                    "type",
                    "paramType",
                    "param_type",
                    "values",
                    "min",
                    "max",
                    "visible",
                ],
                &context,
            )?;
            let def = ParameterDef {
                name: required_string(json, "name")?,
                param_type: parameter_def_type(json)?,
                values: optional_string_array(json, "values")?,
                min: optional_bound_string(json, "min")?,
                max: optional_bound_string(json, "max")?,
                visible: optional_visible(json)?,
            };
            PatchOp::set_parameter_def(def).map_err(|error| error.0)
        }
        "remove_parameter_def" => {
            reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_parameter_def(required_string(json, "name")?).map_err(|error| error.0)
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

#[cfg(test)]
mod experiment_yield_tests {
    use super::experiment_yield_outcome;

    /// The `experiment.yield` Wilson mirror agrees with the library's
    /// `yield_estimate` on a synthetic analytic predicate (the divider
    /// formula on the draws), including the degenerate ends and the
    /// empty run — the same cross-check as the CLI `experiment yield`
    /// tests.
    #[test]
    pub(crate) fn experiment_yield_outcome_matches_library_yield_estimate() {
        let experiment = icstudio_experiment::MonteCarlo {
            seed: 42,
            samples: 16,
            variations: vec![icstudio_experiment::Variation {
                parameter: "rval".to_string(),
                distribution: icstudio_experiment::Distribution::Uniform {
                    low: 1000.0,
                    high: 3000.0,
                },
            }],
        };
        let analytic = |draw: &std::collections::BTreeMap<String, f64>| {
            let out = 1000.0 / (draw["rval"] + 1000.0);
            (0.3..=0.45).contains(&out)
        };
        for library in [
            icstudio_experiment::yield_estimate(analytic, &experiment),
            icstudio_experiment::yield_estimate(|_| false, &experiment),
            icstudio_experiment::yield_estimate(|_| true, &experiment),
        ] {
            let mirror = experiment_yield_outcome(library.passing, library.samples);
            assert_eq!(mirror.samples, library.samples);
            assert_eq!(mirror.passing, library.passing);
            assert!(
                (mirror.yield_fraction - library.yield_fraction).abs() <= 1e-12,
                "yield {} vs library {}",
                mirror.yield_fraction,
                library.yield_fraction
            );
            assert!(
                (mirror.confidence_interval_95.0 - library.confidence_interval_95.0).abs() <= 1e-12,
                "CI low {} vs library {}",
                mirror.confidence_interval_95.0,
                library.confidence_interval_95.0
            );
            assert!(
                (mirror.confidence_interval_95.1 - library.confidence_interval_95.1).abs() <= 1e-12,
                "CI high {} vs library {}",
                mirror.confidence_interval_95.1,
                library.confidence_interval_95.1
            );
        }
        // Degenerate ends are pinned exactly, as the library pins them.
        assert_eq!(
            experiment_yield_outcome(0, 16).confidence_interval_95.0,
            0.0
        );
        assert_eq!(
            experiment_yield_outcome(16, 16).confidence_interval_95.1,
            1.0
        );
        // The empty run mirrors the library: NaN fraction, whole interval.
        let empty_experiment = icstudio_experiment::MonteCarlo {
            seed: 42,
            samples: 0,
            variations: vec![icstudio_experiment::Variation {
                parameter: "rval".to_string(),
                distribution: icstudio_experiment::Distribution::Uniform {
                    low: 1000.0,
                    high: 3000.0,
                },
            }],
        };
        let library_empty = icstudio_experiment::yield_estimate(|_| true, &empty_experiment);
        let mirror_empty = experiment_yield_outcome(library_empty.passing, library_empty.samples);
        assert_eq!(mirror_empty.samples, 0);
        assert!(mirror_empty.yield_fraction.is_nan());
        assert_eq!(mirror_empty.confidence_interval_95, (0.0, 1.0));
        assert_eq!(
            mirror_empty.confidence_interval_95,
            library_empty.confidence_interval_95
        );
    }
}

/// CDF enforcement spot checks for `schematic.patch` /
/// `schematic.inspect`: the `set_parameter_def` /
/// `remove_parameter_def` operations, pre-save validation against
/// the stored library (commit and dry-run), and the always-present
/// bounded `parameterDefinitions` member. Mirrors the CLI
/// `schematic patch` tests.
#[cfg(test)]
mod parameter_def_patch_tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use icstudio_platform::json::JsonValue;
    use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

    use crate::McpServer;

    fn nets(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn unique_temp() -> PathBuf {
        static TEMPORARY: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-mcp-paramdefs-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn call(server: &McpServer, id: u64, tool: &str, arguments: &str) -> JsonValue {
        let request = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{arguments}}}}}\n"
        );
        let mut output = Vec::new();
        server
            .serve(&mut Cursor::new(request.into_bytes()), &mut output)
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        icstudio_platform::json::parse(text.trim()).expect("response is JSON")
    }

    fn structured(response: &JsonValue) -> &JsonValue {
        response
            .get("result")
            .unwrap_or_else(|| panic!("successful result: {response:?}"))
            .get("structuredContent")
            .expect("structured content")
    }

    fn error_code(response: &JsonValue) -> i64 {
        response
            .get("error")
            .expect("error response")
            .get("code")
            .and_then(JsonValue::as_i64)
            .expect("integer code")
    }

    fn error_message(response: &JsonValue) -> &str {
        response
            .get("error")
            .expect("error response")
            .get("message")
            .and_then(JsonValue::as_str)
            .expect("error message")
    }

    #[test]
    fn schematic_patch_parameter_defs_and_inspect_member() {
        let root = unique_temp();
        icstudio_project::ProjectStore::create(
            &root,
            "paramdefs-demo",
            icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
        )
        .unwrap();
        let child = Schematic::new("child")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_parameter("n", "5")
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "n").unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &child).unwrap();
        let top = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::subcircuit("X1", "child", nets(&["in", "out"]))
                    .unwrap()
                    .with_parameter("n", "5")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &top).unwrap();
        let top_file = root.join(".icstudio/schematics/top.icsch");
        let server = McpServer::new(root.clone(), Some(root.clone()));

        // Before any definition exists, inspect reports the
        // always-present empty `parameterDefinitions` array.
        let response = call(&server, 1, "schematic.inspect", "{\"name\":\"child\"}");
        let inspected = structured(&response);
        assert_eq!(
            inspected
                .get("parameterDefinitions")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );

        // `set_parameter_def` commits on the child.
        let response = call(
            &server,
            2,
            "schematic.patch",
            "{\"name\":\"child\",\"expectedRevision\":1,\"operations\":[\
             {\"op\":\"set_parameter_def\",\"name\":\"n\",\"type\":\"integer\",\"min\":\"1\",\"max\":\"10\"}]}",
        );
        let patched = structured(&response);
        assert_eq!(patched.get("dryRun"), Some(&JsonValue::Bool(false)));
        assert_eq!(
            patched.get("describe").and_then(|value| value.as_str()),
            Some("1 operations: set_parameter_def x1")
        );
        assert_eq!(
            patched.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );

        // Inspect now reports the definition, bounded, in stored order.
        let response = call(&server, 3, "schematic.inspect", "{\"name\":\"child\"}");
        let inspected = structured(&response);
        let defs = inspected
            .get("parameterDefinitions")
            .and_then(|value| value.as_array())
            .expect("parameterDefinitions member");
        assert_eq!(defs.len(), 1);
        assert_eq!(
            defs[0].get("name").and_then(|value| value.as_str()),
            Some("n")
        );
        assert_eq!(
            defs[0].get("type").and_then(|value| value.as_str()),
            Some("integer")
        );
        assert_eq!(
            defs[0].get("min").and_then(|value| value.as_str()),
            Some("1")
        );
        assert_eq!(
            defs[0].get("max").and_then(|value| value.as_str()),
            Some("10")
        );
        assert_eq!(defs[0].get("visible"), Some(&JsonValue::Bool(true)));
        assert_eq!(
            defs[0]
                .get("values")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );

        // An out-of-range instance value on `top` is rejected
        // pre-save (commit and dry-run alike): invalid-parameter
        // patch error naming the parameter, stored file untouched.
        let before = std::fs::read(&top_file).unwrap();
        for (id, dry_run) in [(4_u64, ""), (5, ",\"dryRun\":true")] {
            let arguments = format!(
                "{{\"name\":\"top\",\"expectedRevision\":1{dry_run},\"operations\":[\
                 {{\"op\":\"set_instance_parameter\",\"instance\":\"X1\",\"name\":\"n\",\"value\":\"99\"}}]}}"
            );
            let response = call(&server, id, "schematic.patch", &arguments);
            assert_eq!(error_code(&response), -32602, "{response:?}");
            let message = error_message(&response);
            assert!(message.contains("parameter 'n'"), "{message}");
            assert!(message.contains("'99'"), "{message}");
            assert_eq!(std::fs::read(&top_file).unwrap(), before);
        }
        assert_eq!(SchematicStore::open(&root, "top").unwrap().revision(), 1);

        // An in-range value commits.
        let response = call(
            &server,
            6,
            "schematic.patch",
            "{\"name\":\"top\",\"expectedRevision\":1,\"operations\":[\
             {\"op\":\"set_instance_parameter\",\"instance\":\"X1\",\"name\":\"n\",\"value\":\"7\"}]}",
        );
        assert_eq!(
            structured(&response)
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(2)
        );

        // Parser spot checks: unknown type and mistyped `visible`
        // are invalid parameters naming the field, writing nothing.
        for (id, arguments, needle) in [
            (
                7_u64,
                "{\"name\":\"child\",\"expectedRevision\":2,\"operations\":[\
                 {\"op\":\"set_parameter_def\",\"name\":\"n\",\"type\":\"float\"}]}",
                "unknown parameter type 'float'",
            ),
            (
                8,
                "{\"name\":\"child\",\"expectedRevision\":2,\"operations\":[\
                 {\"op\":\"set_parameter_def\",\"name\":\"n\",\"type\":\"integer\",\"visible\":\"yes\"}]}",
                "JSON value is not a boolean",
            ),
        ] {
            let response = call(&server, id, "schematic.patch", arguments);
            assert_eq!(error_code(&response), -32602, "{response:?}");
            assert!(
                error_message(&response).contains(needle),
                "{}",
                error_message(&response)
            );
        }
        assert_eq!(SchematicStore::open(&root, "child").unwrap().revision(), 2);

        // `remove_parameter_def` deletes the definition; inspect is
        // back to the empty array (the declared parameter stays).
        let response = call(
            &server,
            9,
            "schematic.patch",
            "{\"name\":\"child\",\"expectedRevision\":2,\"operations\":[\
             {\"op\":\"remove_parameter_def\",\"name\":\"n\"}]}",
        );
        assert_eq!(
            structured(&response)
                .get("describe")
                .and_then(|value| value.as_str()),
            Some("1 operations: remove_parameter_def x1")
        );
        let stored_child = SchematicStore::open(&root, "child").unwrap();
        assert!(stored_child.parameter_defs().is_empty());
        assert_eq!(
            stored_child.parameters().get("n").map(String::as_str),
            Some("5")
        );
        let response = call(&server, 10, "schematic.inspect", "{\"name\":\"child\"}");
        assert_eq!(
            structured(&response)
                .get("parameterDefinitions")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_patch_primitive_parameters_enforced_pre_save() {
        let root = unique_temp();
        icstudio_project::ProjectStore::create(
            &root,
            "primpatch-demo",
            icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
        )
        .unwrap();
        // `prim` carries an `nmos` primitive (`MN`) whose `w` the
        // structural scaffold defines as an unbounded number, a
        // value-token resistor, and the declared parameter
        // `wv=banana` the width can reference.
        let prim = Schematic::new("prim")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_parameter("wv", "banana")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "1u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &prim).unwrap();
        let prim_file = root.join(".icstudio/schematics/prim.icsch");
        let server = McpServer::new(root.clone(), Some(root.clone()));

        let inspected_mn_w = |server: &McpServer, id: u64| -> (i64, String) {
            let response = call(server, id, "schematic.inspect", "{\"name\":\"prim\"}");
            let inspected = structured(&response);
            let revision = inspected
                .get("revision")
                .and_then(|value| value.as_i64())
                .expect("revision");
            let instances = inspected
                .get("instances")
                .and_then(|value| value.as_array())
                .expect("instances");
            let mn = instances
                .iter()
                .find(|instance| {
                    instance.get("name").and_then(|value| value.as_str()) == Some("MN")
                })
                .expect("MN instance");
            let width = mn
                .get("parameters")
                .and_then(|value| value.get("w"))
                .and_then(|value| value.as_str())
                .expect("MN w")
                .to_string();
            (revision, width)
        };

        // A non-numeric `w` on the `nmos` primitive is rejected
        // pre-save (commit and dry-run alike) as `-32602`, naming
        // the instance parameter and the found value; the stored
        // file is byte-identical and inspect is unchanged. The
        // scaffold definition is an unbounded number, so what
        // fires here is the type clause (bounds are pinned only
        // through the direct bounded-package seam below).
        let before = std::fs::read(&prim_file).unwrap();
        for (id, dry_run) in [(1_u64, ""), (2, ",\"dryRun\":true")] {
            let arguments = format!(
                "{{\"name\":\"prim\",\"expectedRevision\":1{dry_run},\"operations\":[\
                 {{\"op\":\"set_instance_parameter\",\"instance\":\"MN\",\"name\":\"w\",\"value\":\"banana\"}}]}}"
            );
            let response = call(&server, id, "schematic.patch", &arguments);
            assert_eq!(error_code(&response), -32602, "{response:?}");
            let message = error_message(&response).to_string();
            assert!(
                message.contains(
                    "instance 'MN' parameter 'w': expected a finite number (SPICE value), found 'banana'"
                ),
                "{message}"
            );
            assert_eq!(std::fs::read(&prim_file).unwrap(), before);
        }
        assert_eq!(inspected_mn_w(&server, 3), (1, "1u".to_string()));
        assert_eq!(SchematicStore::open(&root, "prim").unwrap().revision(), 1);

        // A schematic-parameter reference is resolved before
        // validation: `wv` is `banana`, so the rejection names the
        // resolved value, and inspect stays unchanged.
        let response = call(
            &server,
            4,
            "schematic.patch",
            "{\"name\":\"prim\",\"expectedRevision\":1,\"operations\":[\
             {\"op\":\"set_instance_parameter\",\"instance\":\"MN\",\"name\":\"w\",\"value\":\"wv\"}]}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        let message = error_message(&response).to_string();
        assert!(message.contains("found 'banana'"), "{message}");
        assert!(!message.contains("found 'wv'"), "{message}");
        assert_eq!(std::fs::read(&prim_file).unwrap(), before);
        assert_eq!(inspected_mn_w(&server, 5), (1, "1u".to_string()));

        // A numeric width commits, and inspect shows it.
        let response = call(
            &server,
            6,
            "schematic.patch",
            "{\"name\":\"prim\",\"expectedRevision\":1,\"operations\":[\
             {\"op\":\"set_instance_parameter\",\"instance\":\"MN\",\"name\":\"w\",\"value\":\"2u\"}]}",
        );
        assert_eq!(
            structured(&response)
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(inspected_mn_w(&server, 7), (2, "2u".to_string()));

        // A value-token resistor is a lookup miss and passes
        // through untouched: even a garbage `w` commits.
        let response = call(
            &server,
            8,
            "schematic.patch",
            "{\"name\":\"prim\",\"expectedRevision\":2,\"operations\":[\
             {\"op\":\"set_instance_parameter\",\"instance\":\"R1\",\"name\":\"w\",\"value\":\"banana\"}]}",
        );
        assert_eq!(
            structured(&response)
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            SchematicStore::open(&root, "prim").unwrap().instances()["R1"]
                .parameters()
                .get("w")
                .map(String::as_str),
            Some("banana")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn patched_primitive_validation_bounds_fire_for_bounded_package() {
        // Bounds reachability, honestly: this tool threads only the
        // hardcoded `sky130_style` scaffold (unbounded `w`/`l`), so
        // no min/max clause can fire through `schematic.patch`. The
        // validator is package-parameterised, so this direct seam --
        // a hand-built package cloned from the scaffold with `w`
        // tightened to `1u..=10u`, no new production flag -- pins
        // that bounds fire in the MCP copy whenever a bounded
        // package is threaded in.
        use super::validate_patched_instance_parameters;
        use std::collections::BTreeMap;

        let scaffold = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
            .expect("default structural scaffold");
        let mut device = scaffold.device("nmos").expect("nmos scaffold").clone();
        device.parameter_defs[0].min = Some("1u".to_string());
        device.parameter_defs[0].max = Some("10u".to_string());
        let mut bounded = icstudio_schematic::DevicePackage::create(
            "bounded_test",
            scaffold.technology().clone(),
            false,
        )
        .expect("bounded package shell");
        bounded.add_device(device).expect("bounded nmos device");

        let patched = Schematic::new("prim")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "99u")
                .unwrap(),
            )
            .unwrap();
        let library: BTreeMap<String, Schematic> = BTreeMap::new();
        let error = validate_patched_instance_parameters(&patched, &library, &bounded)
            .expect_err("99u exceeds the bounded max");
        assert!(
            error.contains(
                "instance 'MN' parameter 'w': expected a number <= '10u' \
                 (max bound of parameter definition 'w'), found '99u'"
            ),
            "{error}"
        );

        let in_bounds = Schematic::new("prim")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "5u")
                .unwrap(),
            )
            .unwrap();
        validate_patched_instance_parameters(&in_bounds, &library, &bounded)
            .expect("in-bounds width passes");
    }
}

/// `simulate` structural selection: `devicePackage` (scaffold alone, or
/// a pack name with `pdkRegistry`) superseding the legacy `package`
/// selection for validation, with the schema advertisement, the
/// `-32602`-before-`-32003` argument discipline, byte-identical passing
/// runs, and a bounded pack making min/max enforcement reachable in
/// schematic mode. Mirrors the CLI `--device-package`/`--pdk-registry`
/// tests and the `pdk.importSymbols` argument discipline.
#[cfg(test)]
mod simulate_device_package_tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use icstudio_platform::json::JsonValue;
    use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

    use crate::McpServer;

    fn nets(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    fn unique_temp(label: &str) -> PathBuf {
        static TEMPORARY: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-mcp-simulate-device-package-{label}-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn serve(server: &McpServer, request: &str) -> JsonValue {
        let mut output = Vec::new();
        server
            .serve(&mut Cursor::new(request.as_bytes()), &mut output)
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        icstudio_platform::json::parse(text.trim()).expect("response is JSON")
    }

    fn call(server: &McpServer, id: u64, tool: &str, arguments: &str) -> JsonValue {
        let request = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\
             \"params\":{{\"name\":\"{tool}\",\"arguments\":{arguments}}}}}\n"
        );
        serve(server, &request)
    }

    fn structured(response: &JsonValue) -> &JsonValue {
        response
            .get("result")
            .unwrap_or_else(|| panic!("successful result: {response:?}"))
            .get("structuredContent")
            .expect("structured content")
    }

    fn error_code(response: &JsonValue) -> i64 {
        response
            .get("error")
            .expect("error response")
            .get("code")
            .and_then(JsonValue::as_i64)
            .expect("integer code")
    }

    fn error_message(response: &JsonValue) -> &str {
        response
            .get("error")
            .expect("error response")
            .get("message")
            .and_then(JsonValue::as_str)
            .expect("error message")
    }

    /// Resistor-load NMOS stage whose `M1` width resolves from the
    /// schematic parameter `pw` (mirrors the `fetdev` fixture of
    /// `tests/mcp_device_package.rs`).
    fn fetdev(pw_value: &str) -> Schematic {
        Schematic::new("fetdev")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_port("g")
            .unwrap()
            .with_parameter("pw", pw_value)
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "M1",
                    DeviceKind::Mosfet,
                    nets(&["vdd", "g", "0", "0"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "pw")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["g", "0"]), "1k").unwrap(),
            )
            .unwrap()
    }

    fn fetdev_project(label: &str, pw_value: &str) -> PathBuf {
        let root = unique_temp(label);
        icstudio_project::ProjectStore::create(
            &root,
            "simulate-device-package-demo",
            icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
        )
        .unwrap();
        let saved = SchematicStore::save(&root, 0, &fetdev(pw_value)).unwrap();
        assert_eq!(saved.revision(), 1);
        root
    }

    /// Saves the bounded pack (`nmos.w` in `[100n, 10u]`) under
    /// `<root>/pdk-registry/bounded_pack` and returns the registry
    /// argument, relative to the active project as the tool requires.
    fn save_bounded_pack(root: &std::path::Path) -> String {
        let mut pack = icstudio_pdk::PdkPack::from_device_package(
            &icstudio_pdk::DevicePackage::sky130_style(),
        )
        .expect("scaffold pack");
        pack.name = "bounded_pack".to_string();
        for device in &mut pack.devices {
            if device.name == "nmos" {
                for definition in &mut device.parameter_defs {
                    if definition.name == "w" {
                        definition.min = Some("100n".to_string());
                        definition.max = Some("10u".to_string());
                    }
                }
            }
        }
        pack.validate().expect("bounded pack is valid");
        icstudio_pdk::PdkPack::save(&root.join("pdk-registry").join("bounded_pack"), &pack)
            .expect("bounded pack saves");
        "pdk-registry".to_string()
    }

    #[test]
    fn tools_list_advertises_simulate_device_package_and_pdk_registry() {
        let server = McpServer::new(unique_temp("tools-list"), None);
        let response = serve(
            &server,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n",
        );
        let tools = response
            .get("result")
            .unwrap()
            .get("tools")
            .unwrap()
            .as_array()
            .unwrap();
        let simulate = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
            .expect("simulate listed");
        let properties = simulate
            .get("inputSchema")
            .unwrap()
            .get("properties")
            .unwrap();
        for key in ["devicePackage", "pdkRegistry"] {
            assert_eq!(
                properties
                    .get(key)
                    .and_then(|property| property.get("type"))
                    .and_then(JsonValue::as_str),
                Some("string"),
                "{key} advertised as a string property"
            );
        }
        let description = simulate
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("simulate description");
        assert!(description.contains("devicePackage"), "{description}");
        assert!(description.contains("pdkRegistry"), "{description}");
    }

    #[test]
    fn simulate_device_package_arguments_are_32602_before_the_active_project_check() {
        let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
        for arguments in [
            // Unknown scaffold name alone.
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"acme\"}",
            // Registry without the pack name it requires.
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"pdkRegistry\":\"pdk-registry\"}",
            // Wrong-typed selection arguments (including null).
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":42}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":null}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":42}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":null}",
            // Empty pack name and escaping/absolute registry paths.
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"../outside\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"/absolute/path\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\".\"}",
        ] {
            let response = call(&unconfigured, 1, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
        }

        // The unknown-scaffold message names `devicePackage` in the
        // `modelPackage` wording.
        let response = call(
            &unconfigured,
            2,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"acme\"}",
        );
        let message = error_message(&response);
        assert!(
            message.contains(
                "invalid 'devicePackage': unknown device package 'acme'; \
                 expected 'sky130_style' or 'gf180_style'"
            ),
            "{message}"
        );

        // The registry-pairing message names the missing partner.
        let response = call(
            &unconfigured,
            3,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"pdkRegistry\":\"pdk-registry\"}",
        );
        let message = error_message(&response);
        assert!(
            message.contains("pdkRegistry") && message.contains("requires devicePackage"),
            "{message}"
        );

        // Well-formed selections without an active project are `-32003`:
        // a scaffold name and the registry pair alike.
        for arguments in [
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"gf180_style\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"pdk-registry\"}",
        ] {
            let response = call(&unconfigured, 4, "simulate", arguments);
            assert_eq!(error_code(&response), -32003, "{arguments}: {response:?}");
        }
    }

    #[test]
    fn simulate_device_package_scaffold_selection_is_byte_identical_when_passing() {
        let root = fetdev_project("identical", "2u");
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let run = |arguments: &str| {
            let response = call(&server, 1, "simulate", arguments);
            structured(&response).clone()
        };
        let absent = run("{\"name\":\"fetdev\",\"analysis\":\"op\"}");
        assert!(
            absent.get("runId").and_then(JsonValue::as_str).is_some(),
            "run id present: {absent:?}"
        );
        // Explicit default scaffold through either spelling, and the
        // other scaffold: validation-only, so the summary (run id
        // included) is byte-identical to absent.
        for arguments in [
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"sky130_style\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"devicePackage\":\"gf180_style\"}",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"package\":\"sky130_style\"}",
        ] {
            assert_eq!(run(arguments), absent, "{arguments}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_bounded_pack_rejects_out_of_bounds_width_in_schematic_mode() {
        // `pw` defaults to a width far above the pack's 10u max: the
        // unbounded scaffolds pass it, the bounded pack rejects it by
        // name in schematic mode and persists nothing.
        let root = fetdev_project("bounded", "999u");
        let registry = save_bounded_pack(&root);
        let server = McpServer::new(root.clone(), Some(root.clone()));

        let response = call(
            &server,
            1,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\"}",
        );
        assert_eq!(
            structured(&response)
                .get("analysis")
                .and_then(JsonValue::as_str),
            Some("op"),
            "unbounded scaffold passes: {response:?}"
        );

        let bounded_arguments = format!(
            "{{\"name\":\"fetdev\",\"analysis\":\"op\",\"persist\":true,\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"{registry}\"}}"
        );
        let response = call(&server, 2, "simulate", &bounded_arguments);
        assert_eq!(error_code(&response), -32001, "{response:?}");
        let message = error_message(&response);
        assert!(
            message.contains(
                "instance 'M1' parameter 'w': expected a number <= '10u' \
                 (max bound of parameter definition 'w'), found '999u'"
            ),
            "{message}"
        );
        assert!(!root.join(".icstudio/results").exists());

        // Registry failures surface verbatim as `-32001` before any
        // simulation: unknown pack, then missing registry.
        let response = call(
            &server,
            3,
            "simulate",
            &format!(
                "{{\"name\":\"fetdev\",\"analysis\":\"op\",\
                 \"devicePackage\":\"nope\",\"pdkRegistry\":\"{registry}\"}}"
            ),
        );
        assert_eq!(error_code(&response), -32001, "{response:?}");
        assert_eq!(
            error_message(&response),
            "PDK pack 'nope' is not registered"
        );

        let response = call(
            &server,
            4,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"no-such-registry\"}",
        );
        assert_eq!(error_code(&response), -32001, "{response:?}");
        assert!(
            error_message(&response).starts_with("cannot read PDK pack registry directory '"),
            "{}",
            error_message(&response)
        );
        assert!(!root.join(".icstudio/results").exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_bounded_pack_type_clause_and_in_bounds_width() {
        let root = fetdev_project("bounded-type", "2u");
        let registry = save_bounded_pack(&root);
        let server = McpServer::new(root.clone(), Some(root.clone()));

        // Non-number width through the bounded pack (parameters branch):
        // the type clause fires by name and nothing is persisted.
        let response = call(
            &server,
            1,
            "simulate",
            &format!(
                "{{\"name\":\"fetdev\",\"analysis\":\"op\",\"persist\":true,\
                 \"parameters\":{{\"pw\":\"banana\"}},\
                 \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"{registry}\"}}"
            ),
        );
        assert_eq!(error_code(&response), -32001, "{response:?}");
        let message = error_message(&response);
        assert!(message.contains("parameter 'w'"), "{message}");
        assert!(message.contains("found 'banana'"), "{message}");
        assert!(!root.join(".icstudio/results").exists());

        // In-bounds width through the bounded pack runs normally.
        let response = call(
            &server,
            2,
            "simulate",
            &format!(
                "{{\"name\":\"fetdev\",\"analysis\":\"op\",\
                 \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"{registry}\"}}"
            ),
        );
        assert_eq!(
            structured(&response)
                .get("analysis")
                .and_then(JsonValue::as_str),
            Some("op"),
            "{response:?}"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    /// Stored sine-RC schematic: 1 kHz unit sine through 1 k into 1 uF
    /// (tau = 1 ms, stimulus period = tau), mirroring the `icstudio-spice`
    /// PSS end-to-end fixture.
    fn rcsine() -> Schematic {
        Schematic::new("rcsine")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                    .unwrap()
                    .with_parameter("waveform", "sine:0,1,1k,0,0")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1u")
                    .unwrap(),
            )
            .unwrap()
    }

    fn rcsine_project(label: &str) -> PathBuf {
        let root = unique_temp(label);
        icstudio_project::ProjectStore::create(
            &root,
            "simulate-pss-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let saved = SchematicStore::save(&root, 0, &rcsine()).unwrap();
        assert_eq!(saved.revision(), 1);
        root
    }

    /// Asserts the bounded `pss` summary of the sine-RC fixture against
    /// the analytic steady state. With omega*tau = 2*pi (1 kHz into
    /// tau = 1 ms) the exact output is
    /// `sin(omega*t - atan(omega*tau)) / sqrt(1 + (omega*tau)^2)`. The
    /// run uses 500 steps per period (h/tau = 2e-3): backward Euler's
    /// global error is a few times h/tau times the 0.157 gain -- far
    /// under the asserted 1e-2 band -- on top of the 1e-6-relative
    /// Newton tolerance, mirroring the `icstudio-spice` PSS derivation.
    fn assert_rcsine_pss_analytic(summary: &JsonValue) {
        assert_eq!(
            summary.get("analysis").and_then(JsonValue::as_str),
            Some("pss"),
            "{summary:?}"
        );
        let pss = summary.get("pss").expect("pss counters block");
        let period = pss
            .get("period")
            .and_then(JsonValue::as_f64)
            .expect("pss period");
        assert!((period - 1e-3).abs() <= 1e-9 * 1e-3, "period {period}");
        for key in ["shootingIterations", "periodEvaluations", "residualRatio"] {
            assert!(pss.get(key).is_some(), "pss block missing '{key}'");
        }
        let residual = pss
            .get("residualRatio")
            .and_then(JsonValue::as_f64)
            .expect("residual ratio");
        assert!(residual <= 1.0, "residual ratio {residual}");
        let signals = summary
            .get("signals")
            .and_then(JsonValue::as_array)
            .expect("signals");
        let out = signals
            .iter()
            .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some("out"))
            .expect("out signal");
        let omega = 2.0 * std::f64::consts::PI * 1e3;
        let omega_tau = omega * 1e-3;
        let gain = 1.0 / (1.0 + omega_tau * omega_tau).sqrt();
        let phase = -omega_tau.atan();
        let minimum = out.get("min").and_then(JsonValue::as_f64).expect("out min");
        let maximum = out.get("max").and_then(JsonValue::as_f64).expect("out max");
        assert!((minimum + gain).abs() <= 1e-2, "min {minimum} vs {}", -gain);
        assert!((maximum - gain).abs() <= 1e-2, "max {maximum} vs {gain}");
        let preview = out
            .get("preview")
            .and_then(JsonValue::as_array)
            .expect("out preview");
        assert!(preview.len() > 1, "preview points: {preview:?}");
        for point in preview {
            let pair = point.as_array().expect("preview [axis, value]");
            let axis = pair[0].as_f64().expect("preview axis");
            let value = pair[1].as_f64().expect("preview value");
            let exact = gain * (omega * axis + phase).sin();
            assert!(
                (value - exact).abs() <= 1e-2,
                "tau={axis:e} value={value} exact={exact}"
            );
        }
    }

    #[test]
    fn simulate_pss_sine_rc_matches_analytic_steady_state_in_all_modes() {
        let root = rcsine_project("pss-rcsine");
        std::fs::write(
            root.join("rcsine.spice"),
            "rcsine\n\
             .subckt rcsine in out\n\
             V1 in 0 0 waveform=sine:0,1,1k,0,0\n\
             R1 in out 1k\n\
             C1 out 0 1u\n\
             .ends rcsine\n",
        )
        .unwrap();
        let server = McpServer::new(root.clone(), Some(root.clone()));

        // Schematic mode: analytic steady state, pss block, stable run.
        let schematic_args =
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":2e-6}";
        let response = call(&server, 1, "simulate", schematic_args);
        let first = structured(&response).clone();
        assert_rcsine_pss_analytic(&first);
        let response = call(&server, 2, "simulate", schematic_args);
        assert_eq!(structured(&response), &first, "pss run is not stable");

        // Netlist mode runs through the same wrapper chain.
        let response = call(
            &server,
            3,
            "simulate",
            "{\"netlist\":\"rcsine.spice\",\"analysis\":\"pss\",\
             \"period\":1e-3,\"timeStep\":2e-6}",
        );
        assert_rcsine_pss_analytic(structured(&response));

        // The parameters-override (flattened netlist) branch composes too.
        let response = call(
            &server,
            4,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\
             \"timeStep\":2e-6,\"parameters\":{\"unused\":\"1\"}}",
        );
        assert_rcsine_pss_analytic(structured(&response));

        // Legacy tran carries no pss block.
        let response = call(
            &server,
            5,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"tran\",\"timeStep\":2e-6,\"stopTime\":1e-3}",
        );
        let tran = structured(&response);
        assert_eq!(
            tran.get("analysis").and_then(JsonValue::as_str),
            Some("tran"),
            "{tran:?}"
        );
        assert!(tran.get("pss").is_none(), "legacy tran gained a pss block");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_pss_arguments_are_32602_before_the_active_project_check() {
        let unconfigured = McpServer::new(unique_temp("pss-unconfigured"), None);
        // Missing period (timeStep present).
        let response = call(
            &unconfigured,
            1,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"timeStep\":2e-6}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("period"),
            "{}",
            error_message(&response)
        );
        // Invalid period shapes: string, null, zero, negative, non-finite.
        for arguments in [
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":\"1ms\",\"timeStep\":2e-6}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":null,\"timeStep\":2e-6}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":0,\"timeStep\":2e-6}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":-1,\"timeStep\":2e-6}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e999,\"timeStep\":2e-6}",
        ] {
            let response = call(&unconfigured, 2, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'period'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Missing timeStep with a valid period names timeStep (the
        // tran arm's required-number missing-field message).
        let response = call(
            &unconfigured,
            3,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("timeStep"),
            "{}",
            error_message(&response)
        );
        // Invalid timeStep shapes (string, null, zero, negative,
        // non-finite) are -32602 naming timeStep, like period and
        // like the CLI pss arm's positive validation.
        for arguments in [
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":\"2us\"}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":null}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":0}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":-1}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":1e999}",
        ] {
            let response = call(&unconfigured, 4, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'timeStep'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Adaptive stays tran-only: the existing guard rejects pss.
        let response = call(
            &unconfigured,
            5,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\
             \"timeStep\":2e-6,\"adaptive\":true}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("adaptive is only supported for tran"),
            "{}",
            error_message(&response)
        );
        // A period with a legacy analysis is refused by name (aligned
        // with the CLI's leftover-flag refusal).
        let response = call(
            &unconfigured,
            6,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"op\",\"period\":1e-3}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("'period'"),
            "{}",
            error_message(&response)
        );
        // Well-formed pss arguments without an active project are -32003.
        let response = call(
            &unconfigured,
            7,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\"timeStep\":2e-6}",
        );
        assert_eq!(error_code(&response), -32003, "{response:?}");
    }

    /// Stored three-inverter ring schematic, mirroring the
    /// `icstudio-spice` `pss_autonomous` ring fixture (the
    /// `tests/modules.rs` ring pattern via a stored schematic, the
    /// fixture shape existing MCP simulate tests use): 1.8 V rail,
    /// 10 pF loads, one-shot kick. Chosen over a hand-written netlist
    /// for this MCP test because the bounded MCP summary preview
    /// (16 points) cannot supply a crossing estimate; the estimate is
    /// computed in-test from a direct `load_circuit` transient on
    /// this same stored schematic, and the parameters-override
    /// branch below exercises the flattened-netlist wrapper.
    fn ring() -> Schematic {
        let mut schematic = Schematic::new("ring")
            .unwrap()
            .with_instance(
                Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap();
        let nodes = ["n1", "n2", "n3"];
        for index in 0..3 {
            let input = nodes[index];
            let output = nodes[(index + 1) % 3];
            schematic = schematic
                .with_instance(
                    Instance::primitive(
                        format!("MN{index}"),
                        DeviceKind::Mosfet,
                        nets(&[output, input, "0", "0"]),
                        "nmos",
                    )
                    .unwrap()
                    .with_parameter("w", "1u")
                    .unwrap()
                    .with_parameter("l", "0.15u")
                    .unwrap(),
                )
                .unwrap()
                .with_instance(
                    Instance::primitive(
                        format!("MP{index}"),
                        DeviceKind::Mosfet,
                        nets(&[output, input, "vdd", "vdd"]),
                        "pmos",
                    )
                    .unwrap()
                    .with_parameter("w", "2u")
                    .unwrap()
                    .with_parameter("l", "0.15u")
                    .unwrap(),
                )
                .unwrap()
                .with_instance(
                    Instance::primitive(
                        format!("CL{index}"),
                        DeviceKind::Capacitor,
                        nets(&[output, "0"]),
                        "10p",
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        schematic
            .with_instance(
                Instance::primitive("KICK", DeviceKind::CurrentSource, nets(&["n1", "0"]), "0")
                    .unwrap()
                    .with_parameter("waveform", "pulse:0,100u,0,0,2n,0")
                    .unwrap(),
            )
            .unwrap()
    }

    fn ring_project(label: &str) -> PathBuf {
        let root = unique_temp(label);
        icstudio_project::ProjectStore::create(
            &root,
            "simulate-pss-auto-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let saved = SchematicStore::save(&root, 0, &ring()).unwrap();
        assert_eq!(saved.revision(), 1);
        root
    }

    fn rising_crossings(times: &[f64], values: &[f64], level: f64) -> Vec<f64> {
        let mut crossings = Vec::new();
        for index in 1..values.len() {
            if values[index - 1] < level && values[index] >= level {
                let span = values[index] - values[index - 1];
                let fraction = if span > 0.0 {
                    (level - values[index - 1]) / span
                } else {
                    0.0
                };
                crossings.push(times[index - 1] + fraction * (times[index] - times[index - 1]));
            }
        }
        crossings
    }

    /// Crossing-estimated period of the stored ring from a fine
    /// fixed-step transient on the loaded circuit (the last four
    /// rising crossings of `n1` at half-rail), mirroring the spice
    /// `pss_autonomous` estimate.
    fn ring_crossing_estimate(root: &std::path::Path) -> f64 {
        let circuit = icstudio_spice::load_circuit(
            root,
            "ring",
            icstudio_spice::DEFAULT_DEVICE_PACKAGE,
            icstudio_spice::DEFAULT_MODEL_PACKAGE,
        )
        .unwrap();
        let tran = circuit.transient(5.0e-12, 2.0e-7).unwrap();
        let crossings = rising_crossings(&tran.times, tran.trace("n1").unwrap(), 0.9);
        assert!(crossings.len() >= 3, "schematic ring does not oscillate");
        let tail = &crossings[crossings.len() - 4..];
        (tail.last().unwrap() - tail.first().unwrap()) / (tail.len() - 1) as f64
    }

    fn assert_ring_pss_auto(summary: &JsonValue, estimated: f64) {
        assert_eq!(
            summary.get("analysis").and_then(JsonValue::as_str),
            Some("pss-auto"),
            "{summary:?}"
        );
        let pss = summary.get("pss").expect("pss counters block");
        let period = pss
            .get("period")
            .and_then(JsonValue::as_f64)
            .expect("pss period");
        for key in ["shootingIterations", "periodEvaluations", "residualRatio"] {
            assert!(pss.get(key).is_some(), "pss block missing '{key}'");
        }
        let residual = pss
            .get("residualRatio")
            .and_then(JsonValue::as_f64)
            .expect("residual ratio");
        assert!(residual <= 1.0, "residual ratio {residual}");
        assert!(
            ((period - estimated) / estimated).abs() < 0.2,
            "solved period {period} vs crossing estimate {estimated}"
        );
    }

    #[test]
    fn simulate_pss_auto_ring_matches_crossing_estimate_and_is_stable() {
        let root = ring_project("pss-auto-ring");
        let estimated = ring_crossing_estimate(&root);
        // 200 steps per period: timeStep = estimate / 200, so
        // round(period/timeStep) = 200 exactly.
        let time_step = estimated / 200.0;
        let server = McpServer::new(root.clone(), Some(root.clone()));

        // Schematic mode: solved period in the 20% band, pss block,
        // stable run id.
        let schematic_args = format!(
            "{{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":{estimated:e},\
             \"timeStep\":{time_step:e}}}"
        );
        let response = call(&server, 1, "simulate", &schematic_args);
        let first = structured(&response).clone();
        assert_ring_pss_auto(&first, estimated);
        let response = call(&server, 2, "simulate", &schematic_args);
        assert_eq!(structured(&response), &first, "pss-auto run is not stable");

        // The parameters-override (flattened netlist) branch composes
        // through the same analysis value.
        let response = call(
            &server,
            3,
            "simulate",
            &format!(
                "{{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":{estimated:e},\
                 \"timeStep\":{time_step:e},\"parameters\":{{\"unused\":\"1\"}}}}"
            ),
        );
        assert_ring_pss_auto(structured(&response), estimated);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_pss_auto_driven_sine_is_rejected_by_name() {
        let root = rcsine_project("pss-auto-driven");
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let response = call(
            &server,
            1,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":2e-6}",
        );
        assert_eq!(error_code(&response), -32001, "{response:?}");
        let message = error_message(&response);
        assert!(message.contains("periodic source"), "{message}");
        assert!(message.contains("V1"), "{message}");
        assert!(message.contains("driven"), "{message}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_pss_auto_arguments_are_32602_before_the_active_project_check() {
        let unconfigured = McpServer::new(unique_temp("pss-auto-unconfigured"), None);
        // Missing period (timeStep present).
        let response = call(
            &unconfigured,
            1,
            "simulate",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"timeStep\":2e-6}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("period"),
            "{}",
            error_message(&response)
        );
        // Invalid period shapes: string, null, zero, negative, non-finite.
        for arguments in [
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":\"1ms\",\"timeStep\":2e-6}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":null,\"timeStep\":2e-6}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":0,\"timeStep\":2e-6}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":-1,\"timeStep\":2e-6}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e999,\"timeStep\":2e-6}",
        ] {
            let response = call(&unconfigured, 2, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'period'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Missing timeStep with a valid period names timeStep.
        let response = call(
            &unconfigured,
            3,
            "simulate",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("timeStep"),
            "{}",
            error_message(&response)
        );
        // Invalid timeStep shapes are -32602 naming timeStep.
        for arguments in [
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":\"2us\"}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":null}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":0}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":-1}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":1e999}",
        ] {
            let response = call(&unconfigured, 4, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'timeStep'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Step count below 2: -32602 echoing both values.
        for arguments in [
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":1e-3}",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":7e-9,\"timeStep\":5e-9}",
        ] {
            let response = call(&unconfigured, 5, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            let message = error_message(&response);
            assert!(message.contains("'period'"), "{arguments}: {message}");
            assert!(message.contains("'timeStep'"), "{arguments}: {message}");
            assert!(
                message.contains("below the minimum 2"),
                "{arguments}: {message}"
            );
            assert!(
                message.contains("period=") && message.contains("timeStep="),
                "{arguments}: {message}"
            );
        }
        // Adaptive stays tran-only: the existing guard rejects pss-auto.
        let response = call(
            &unconfigured,
            6,
            "simulate",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\
             \"timeStep\":2e-6,\"adaptive\":true}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("adaptive is only supported for tran"),
            "{}",
            error_message(&response)
        );
        // A period with a legacy analysis is refused by name.
        for arguments in [
            "{\"name\":\"ring\",\"analysis\":\"op\",\"period\":1e-3}",
            "{\"name\":\"ring\",\"analysis\":\"tran\",\"period\":1e-3,\"timeStep\":2e-6,\"stopTime\":1e-3}",
        ] {
            let response = call(&unconfigured, 7, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            let message = error_message(&response);
            assert!(message.contains("'period'"), "{arguments}: {message}");
            assert!(message.contains("pss-auto"), "{arguments}: {message}");
        }
        // Well-formed pss-auto arguments without an active project are -32003.
        let response = call(
            &unconfigured,
            8,
            "simulate",
            "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\"timeStep\":2e-6}",
        );
        assert_eq!(error_code(&response), -32003, "{response:?}");
    }

    /// Asserts the bounded `hb` summary of the sine-RC fixture against
    /// the analytic fundamental. For this linear circuit the retained
    /// fundamental block is the exact steady state (harmonic balance
    /// of a linear single-tone circuit generates no harmonics), so
    /// the only error sources are the Newton acceptance tolerance
    /// (the block residual ratio is at most one on the engine's
    /// weighted scale) and the summary's six-significant-digit
    /// rounding (under 1e-7 absolute at the 0.157 gain); the asserted
    /// 1e-3 band is over 1000x the rounding bound and still 10x
    /// tighter than the backward-Euler PSS band, with the gain and
    /// phase derived in-test from omega*tau = 2*pi. The summary
    /// min/max are over the reconstruction grid (`samplesPerPeriod`
    /// intervals), so their expected values are the analytic waveform
    /// sampled on that same grid (a coarse H=1 grid legitimately
    /// misses the continuum peak), computed in-test below.
    fn assert_rcsine_hb_analytic(summary: &JsonValue, harmonics: i64) {
        assert_eq!(
            summary.get("analysis").and_then(JsonValue::as_str),
            Some("hb"),
            "{summary:?}"
        );
        let hb = summary.get("hb").expect("hb counters block");
        let period = hb
            .get("period")
            .and_then(JsonValue::as_f64)
            .expect("hb period");
        assert!((period - 1e-3).abs() <= 1e-9 * 1e-3, "period {period}");
        assert_eq!(
            hb.get("harmonics").and_then(JsonValue::as_i64),
            Some(harmonics),
            "hb block {hb:?}"
        );
        assert_eq!(
            hb.get("samplesPerPeriod").and_then(JsonValue::as_i64),
            Some(3 * (2 * harmonics + 1)),
            "hb block {hb:?}"
        );
        for key in ["newtonIterations", "residualRatio", "tailRatio"] {
            assert!(hb.get(key).is_some(), "hb block missing '{key}'");
        }
        let residual = hb
            .get("residualRatio")
            .and_then(JsonValue::as_f64)
            .expect("residual ratio");
        assert!(residual <= 1.0, "residual ratio {residual}");
        let signals = summary
            .get("signals")
            .and_then(JsonValue::as_array)
            .expect("signals");
        let out = signals
            .iter()
            .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some("out"))
            .expect("out signal");
        let omega = 2.0 * std::f64::consts::PI * 1e3;
        let omega_tau = omega * 1e-3;
        let gain = 1.0 / (1.0 + omega_tau * omega_tau).sqrt();
        let phase = -omega_tau.atan();
        let minimum = out.get("min").and_then(JsonValue::as_f64).expect("out min");
        let maximum = out.get("max").and_then(JsonValue::as_f64).expect("out max");
        // Expected sampled extrema: the analytic waveform on the
        // reconstruction grid of `samplesPerPeriod` intervals.
        let samples = hb
            .get("samplesPerPeriod")
            .and_then(JsonValue::as_i64)
            .expect("samples per period") as usize;
        let mut grid_min = f64::INFINITY;
        let mut grid_max = f64::NEG_INFINITY;
        for k in 0..=samples {
            let axis = period * k as f64 / samples as f64;
            let exact = gain * (omega * axis + phase).sin();
            grid_min = grid_min.min(exact);
            grid_max = grid_max.max(exact);
        }
        assert!(
            (minimum - grid_min).abs() <= 1e-3,
            "min {minimum} vs sampled analytic {grid_min}"
        );
        assert!(
            (maximum - grid_max).abs() <= 1e-3,
            "max {maximum} vs sampled analytic {grid_max}"
        );
        let preview = out
            .get("preview")
            .and_then(JsonValue::as_array)
            .expect("out preview");
        assert!(preview.len() > 1, "preview points: {preview:?}");
        for point in preview {
            let pair = point.as_array().expect("preview [axis, value]");
            let axis = pair[0].as_f64().expect("preview axis");
            let value = pair[1].as_f64().expect("preview value");
            let exact = gain * (omega * axis + phase).sin();
            assert!(
                (value - exact).abs() <= 1e-3,
                "tau={axis:e} value={value} exact={exact}"
            );
        }
    }

    #[test]
    fn simulate_hb_sine_rc_matches_analytic_fundamental_in_all_modes() {
        let root = rcsine_project("hb-rcsine");
        std::fs::write(
            root.join("rcsine.spice"),
            "rcsine\n\
             .subckt rcsine in out\n\
             V1 in 0 0 waveform=sine:0,1,1k,0,0\n\
             R1 in out 1k\n\
             C1 out 0 1u\n\
             .ends rcsine\n",
        )
        .unwrap();
        let server = McpServer::new(root.clone(), Some(root.clone()));

        // Schematic mode: analytic fundamental, hb block, stable run.
        let schematic_args =
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":5}";
        let response = call(&server, 1, "simulate", schematic_args);
        let first = structured(&response).clone();
        assert_rcsine_hb_analytic(&first, 5);
        let response = call(&server, 2, "simulate", schematic_args);
        assert_eq!(structured(&response), &first, "hb run is not stable");

        // Fundamental-only truncation is the same exact solution for
        // this linear circuit, with the derived sample count.
        let response = call(
            &server,
            3,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":1}",
        );
        assert_rcsine_hb_analytic(structured(&response), 1);

        // Netlist mode runs through the same wrapper chain.
        let response = call(
            &server,
            4,
            "simulate",
            "{\"netlist\":\"rcsine.spice\",\"analysis\":\"hb\",\
             \"period\":1e-3,\"harmonics\":5}",
        );
        assert_rcsine_hb_analytic(structured(&response), 5);

        // The parameters-override (flattened netlist) branch composes too.
        let response = call(
            &server,
            5,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\
             \"harmonics\":5,\"parameters\":{\"unused\":\"1\"}}",
        );
        assert_rcsine_hb_analytic(structured(&response), 5);

        // Legacy tran carries no hb block.
        let response = call(
            &server,
            6,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"tran\",\"timeStep\":2e-6,\"stopTime\":1e-3}",
        );
        let tran = structured(&response);
        assert_eq!(
            tran.get("analysis").and_then(JsonValue::as_str),
            Some("tran"),
            "{tran:?}"
        );
        assert!(tran.get("hb").is_none(), "legacy tran gained an hb block");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_hb_arguments_are_32602_before_the_active_project_check() {
        let unconfigured = McpServer::new(unique_temp("hb-unconfigured"), None);
        // Missing period (harmonics present valid) names period.
        let response = call(
            &unconfigured,
            1,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"harmonics\":5}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("period"),
            "{}",
            error_message(&response)
        );
        // Invalid period shapes: string, null, zero, negative, non-finite.
        for arguments in [
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":\"1ms\",\"harmonics\":5}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":null,\"harmonics\":5}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":0,\"harmonics\":5}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":-1,\"harmonics\":5}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e999,\"harmonics\":5}",
        ] {
            let response = call(&unconfigured, 2, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'period'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Missing harmonics with a valid period names harmonics.
        let response = call(
            &unconfigured,
            3,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("harmonics"),
            "{}",
            error_message(&response)
        );
        // Invalid harmonics shapes: out of range, non-integer, wrong type.
        for arguments in [
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":0}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":11}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":-1}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":1.5}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":\"5\"}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":true}",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":null}",
        ] {
            let response = call(&unconfigured, 4, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            assert!(
                error_message(&response).contains("'harmonics'"),
                "{arguments}: {}",
                error_message(&response)
            );
        }
        // Adaptive stays tran-only: the existing guard rejects hb
        // with the same message shape as pss.
        let response = call(
            &unconfigured,
            5,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\
             \"harmonics\":5,\"adaptive\":true}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        assert!(
            error_message(&response).contains("adaptive is only supported for tran"),
            "{}",
            error_message(&response)
        );
        // Stray harmonics on tran and on pss are refused by name,
        // mirroring the stray-period precedent (never ignored).
        for arguments in [
            "{\"name\":\"rcsine\",\"analysis\":\"tran\",\"timeStep\":2e-6,\
             \"stopTime\":1e-3,\"harmonics\":5}",
            "{\"name\":\"rcsine\",\"analysis\":\"pss\",\"period\":1e-3,\
             \"timeStep\":2e-6,\"harmonics\":5}",
        ] {
            let response = call(&unconfigured, 6, "simulate", arguments);
            assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
            let message = error_message(&response);
            assert!(message.contains("'harmonics'"), "{arguments}: {message}");
            assert!(message.contains("hb"), "{arguments}: {message}");
        }
        // A period with a legacy analysis is still refused by name,
        // and the refusal now names hb among the period analyses.
        let response = call(
            &unconfigured,
            7,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"tran\",\"period\":1e-3,\
             \"timeStep\":2e-6,\"stopTime\":1e-3}",
        );
        assert_eq!(error_code(&response), -32602, "{response:?}");
        let message = error_message(&response);
        assert!(message.contains("'period'"), "{message}");
        assert!(message.contains("hb"), "{message}");
        // Well-formed hb arguments without an active project are -32003.
        let response = call(
            &unconfigured,
            8,
            "simulate",
            "{\"name\":\"rcsine\",\"analysis\":\"hb\",\"period\":1e-3,\"harmonics\":5}",
        );
        assert_eq!(error_code(&response), -32003, "{response:?}");
    }

    #[test]
    fn tools_list_advertises_simulate_hb_harmonics_without_requiring_it() {
        let server = McpServer::new(unique_temp("tools-list-hb"), None);
        let response = serve(
            &server,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n",
        );
        let tools = response
            .get("result")
            .unwrap()
            .get("tools")
            .unwrap()
            .as_array()
            .unwrap();
        let simulate = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
            .expect("simulate listed");
        let schema = simulate.get("inputSchema").unwrap();
        let analyses: Vec<&str> = schema
            .get("properties")
            .unwrap()
            .get("analysis")
            .unwrap()
            .get("enum")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(analyses.contains(&"hb"), "analyses {analyses:?}");
        let properties = schema.get("properties").unwrap();
        let harmonics = properties
            .get("harmonics")
            .expect("harmonics property advertised");
        assert_eq!(
            harmonics.get("type").and_then(JsonValue::as_str),
            Some("integer"),
            "harmonics advertised as an integer property"
        );
        let harmonics_description = harmonics
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("harmonics description");
        assert!(
            harmonics_description.contains("hb"),
            "harmonics description {harmonics_description:?}"
        );
        // The property is listed immediately after `period`.
        let JsonValue::Object(object) = properties else {
            panic!("properties object: {properties:?}");
        };
        let keys: Vec<&str> = object.iter().map(|(key, _)| key).collect();
        let period_index = keys.iter().position(|key| *key == "period").unwrap();
        let harmonics_index = keys
            .iter()
            .position(|key| *key == "harmonics")
            .expect("harmonics listed");
        assert_eq!(harmonics_index, period_index + 1, "property order {keys:?}");
        // Neither period nor harmonics is schema-required (hb is one
        // analysis among many; requiredness is enforced per-analysis).
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .map(|items| items.iter().filter_map(JsonValue::as_str).collect())
            .unwrap_or_default();
        assert!(
            !required.contains(&"harmonics"),
            "harmonics must not be schema-required: {required:?}"
        );
        // Annotations are unchanged by the hb addition.
        let annotations = simulate.get("annotations").expect("simulate annotations");
        assert_eq!(
            annotations.get("readOnlyHint"),
            Some(&JsonValue::Bool(true))
        );
        assert_eq!(
            annotations.get("destructiveHint"),
            Some(&JsonValue::Bool(false))
        );
        assert_eq!(
            annotations.get("idempotentHint"),
            Some(&JsonValue::Bool(true))
        );
        assert_eq!(
            annotations.get("openWorldHint"),
            Some(&JsonValue::Bool(false))
        );
        let description = simulate
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("simulate description");
        assert!(description.contains("hb"), "description {description:?}");
    }

    #[test]
    fn tools_list_advertises_simulate_pss_period_without_requiring_it() {
        let server = McpServer::new(unique_temp("tools-list-pss"), None);
        let response = serve(
            &server,
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n",
        );
        let tools = response
            .get("result")
            .unwrap()
            .get("tools")
            .unwrap()
            .as_array()
            .unwrap();
        let simulate = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
            .expect("simulate listed");
        let schema = simulate.get("inputSchema").unwrap();
        let analyses: Vec<&str> = schema
            .get("properties")
            .unwrap()
            .get("analysis")
            .unwrap()
            .get("enum")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(analyses.contains(&"pss"), "analyses {analyses:?}");
        assert!(analyses.contains(&"pss-auto"), "analyses {analyses:?}");
        let properties = schema.get("properties").unwrap();
        let period_description = properties
            .get("period")
            .and_then(|property| property.get("description"))
            .and_then(JsonValue::as_str)
            .expect("period description");
        assert!(
            period_description.contains("pss-auto")
                && period_description.contains("initial period guess"),
            "period description {period_description:?}"
        );
        let time_step_description = properties
            .get("timeStep")
            .and_then(|property| property.get("description"))
            .and_then(JsonValue::as_str)
            .expect("timeStep description");
        assert!(
            time_step_description.contains("pss-auto")
                && time_step_description.contains("round(period/timeStep)"),
            "timeStep description {time_step_description:?}"
        );
        assert_eq!(
            properties
                .get("period")
                .and_then(|property| property.get("type"))
                .and_then(JsonValue::as_str),
            Some("number"),
            "period advertised as a number property"
        );
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .map(|items| items.iter().filter_map(JsonValue::as_str).collect())
            .unwrap_or_default();
        assert!(
            !required.contains(&"period"),
            "period must not be schema-required: {required:?}"
        );
    }
}

/// Diode-card run-identity spot checks for the `simulate` netlist
/// branch: decks differing only in the extracted `.model` card's
/// `IS=` must not share a run id (persisted runs would collide and
/// mislabel), while the same deck keeps one id. Mirrors the CLI
/// `simulate_netlist_diode_is_changes_persisted_run_id` test and the
/// integration coverage in `tests/mcp_simulate_diode.rs`.
#[cfg(test)]
mod diode_identity_tests {
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use icstudio_platform::json::{JsonValue, parse};

    use crate::McpServer;

    fn unique_temp() -> PathBuf {
        static TEMPORARY: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-mcp-diode-identity-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn call(server: &McpServer, id: u64, arguments: &str) -> JsonValue {
        let request = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"simulate\",\"arguments\":{arguments}}}}}\n"
        );
        let mut output = Vec::new();
        server
            .serve(&mut Cursor::new(request.into_bytes()), &mut output)
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        parse(text.trim()).expect("response is JSON")
    }

    fn run_id(response: &JsonValue) -> String {
        response
            .get("result")
            .unwrap_or_else(|| panic!("successful result: {response:?}"))
            .get("structuredContent")
            .expect("structured content")
            .get("runId")
            .and_then(JsonValue::as_str)
            .expect("run id")
            .to_string()
    }

    fn deck(is: &str) -> String {
        format!(
            "diode detector\n.model dmod D (IS={is} N=1)\n.subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n"
        )
    }

    #[test]
    fn netlist_diode_is_difference_changes_run_id() {
        let root = unique_temp();
        icstudio_project::ProjectStore::create(
            &root,
            "simulate-diode-identity-demo",
            icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
        )
        .unwrap();
        std::fs::write(root.join("diode_low.spice"), deck("1e-14")).unwrap();
        std::fs::write(root.join("diode_high.spice"), deck("1e-12")).unwrap();
        let server = McpServer::new(root.clone(), Some(root.clone()));

        let low = run_id(&call(
            &server,
            1,
            "{\"netlist\":\"diode_low.spice\",\"analysis\":\"op\",\"persist\":true}",
        ));
        let high = run_id(&call(
            &server,
            2,
            "{\"netlist\":\"diode_high.spice\",\"analysis\":\"op\",\"persist\":true}",
        ));
        assert_ne!(
            low, high,
            "an IS-only difference must fold into the MCP run identity"
        );
        for id in [&low, &high] {
            assert!(
                root.join(".icstudio/results").join(id).exists(),
                "persisted run {id} must be stored"
            );
        }

        // The same deck twice keeps one run id.
        let low_again = run_id(&call(
            &server,
            3,
            "{\"netlist\":\"diode_low.spice\",\"analysis\":\"op\"}",
        ));
        assert_eq!(low_again, low);
        let _ = std::fs::remove_dir_all(root);
    }
}

/// Unit pins for the shared typed-source resolver behind the
/// `simulate` schematic/parameters branches and the
/// `experiment.*` arms: exact wins, unique typed resolves,
/// ambiguous is named, unmatched passes through verbatim. The
/// experiment helper previously passed ambiguous names through
/// verbatim (the deliberate split this module pinned); it now
/// shares the `simulate` helper's semantics exactly, pinned by
/// the last test below.
#[cfg(test)]
mod schematic_input_source_tests {
    use super::{resolve_bound_supply_source, resolve_schematic_input_source};

    fn names(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn exact_bound_name_wins_verbatim() {
        let bound = names(&["V_APROBE", "I_IPROBE", "APROBE"]);
        assert_eq!(
            resolve_schematic_input_source(&bound, "APROBE").unwrap(),
            "APROBE"
        );
        assert_eq!(
            resolve_schematic_input_source(&bound, "V_APROBE").unwrap(),
            "V_APROBE"
        );
    }

    #[test]
    fn unique_typed_name_resolves_to_the_bound_name() {
        let bound = names(&["V_APROBE", "I_IPROBE", "V_ZLO"]);
        assert_eq!(
            resolve_schematic_input_source(&bound, "APROBE").unwrap(),
            "V_APROBE"
        );
        assert_eq!(
            resolve_schematic_input_source(&bound, "IPROBE").unwrap(),
            "I_IPROBE"
        );
        let nested = names(&["V_X1/VDD"]);
        assert_eq!(
            resolve_schematic_input_source(&nested, "X1/VDD").unwrap(),
            "V_X1/VDD"
        );
    }

    #[test]
    fn ambiguous_typed_name_is_named_with_matches() {
        let bound = names(&["V_X1/VDD", "V_X2/VDD"]);
        assert_eq!(
            resolve_schematic_input_source(&bound, "VDD").unwrap_err(),
            "ambiguous independent source 'VDD'; matches: V_X1/VDD, V_X2/VDD"
        );
    }

    #[test]
    fn unmatched_name_passes_through_verbatim() {
        let bound = names(&["V_APROBE"]);
        assert_eq!(
            resolve_schematic_input_source(&bound, "NOPE").unwrap(),
            "NOPE"
        );
    }

    #[test]
    fn experiment_helper_shares_the_simulate_ambiguity_semantics() {
        // Deliberate unification (was: the experiment helper passed
        // ambiguous names through verbatim while the `simulate`
        // helper pre-refused them): exact and unique still resolve
        // and unmatched still passes through verbatim, so every
        // previously-resolved run id is unchanged -- but an
        // ambiguous name is now the same named error both helpers
        // mint, instead of a verbatim pass-through to the core.
        let bound = names(&["V_APROBE", "APROBE"]);
        assert_eq!(
            resolve_bound_supply_source(bound.iter(), "APROBE").unwrap(),
            "APROBE"
        );
        let unique = names(&["V_APROBE"]);
        assert_eq!(
            resolve_bound_supply_source(unique.iter(), "APROBE").unwrap(),
            "V_APROBE"
        );
        assert_eq!(
            resolve_bound_supply_source(unique.iter(), "NOPE").unwrap(),
            "NOPE"
        );
        let ambiguous = names(&["V_X1/VDD", "V_X2/VDD"]);
        let experiment_error = resolve_bound_supply_source(ambiguous.iter(), "VDD").unwrap_err();
        assert_eq!(
            experiment_error,
            "ambiguous independent source 'VDD'; matches: V_X1/VDD, V_X2/VDD"
        );
        assert_eq!(
            experiment_error,
            resolve_schematic_input_source(&ambiguous, "VDD").unwrap_err(),
            "both helpers must mint the identical ambiguous error"
        );
    }
}

#[cfg(test)]
mod pnoise_flicker_description_tests {
    /// The `simulate` tool description's pnoise clause states the
    /// flicker-included reality (POST convention at the
    /// `NoiseParameters` defaults): MOSFET flicker included,
    /// resistor/diode flicker zero, capacitor/inductor/Verilog-A
    /// excluded by name, HB-trajectory experiments at the same
    /// defaults, and PSS-trajectory experiments via `pnoiseSteps`
    /// at the same defaults. The legacy "flicker excluded" and
    /// "experiments deferred" wordings must not return.
    #[test]
    fn simulate_description_states_flicker_included_at_defaults() {
        let tools = crate::TOOLS;
        for fragment in [
            "white noise plus MOSFET flicker",
            "KF=1e-25 representative not process data",
            "MOSFET thermal+flicker included",
            "resistors included with flicker zero",
            "diode shot+thermal included with diode flicker zero",
            "capacitor/inductor/Verilog-A noise excluded by name",
            "HB-trajectory experiments at the same defaults",
            "PSS-trajectory experiments via pnoiseSteps at the same defaults",
            "experiments accept pxfSteps",
        ] {
            assert!(tools.contains(fragment), "{fragment} in TOOLS");
        }
        assert!(
            !tools.contains("flicker excluded"),
            "legacy flicker-excluded wording must not return"
        );
        assert!(
            !tools.contains("experiments deferred"),
            "legacy experiments-deferred wording must not return"
        );
        assert!(
            !tools.contains("experiments HB-only"),
            "legacy experiments-HB-only wording must not return"
        );
    }
}

#[cfg(test)]
mod parity_and_default_tests {
    use crate::McpServer;
    use icstudio_platform::json::{self, JsonValue};
    use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
    use std::collections::BTreeMap;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp(label: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "icstudio-mcp-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn call(server: &McpServer, id: u64, tool: &str, arguments: &str) -> JsonValue {
        let request = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{arguments}}}}}\n"
        );
        let mut output = Vec::new();
        server
            .serve(&mut Cursor::new(request.into_bytes()), &mut output)
            .unwrap();
        let text = String::from_utf8(output).unwrap();
        json::parse(text.trim()).expect("valid JSON response")
    }

    fn structured(response: &JsonValue) -> &JsonValue {
        response
            .get("result")
            .unwrap_or_else(|| panic!("expected success response: {response:?}"))
            .get("structuredContent")
            .expect("structuredContent")
    }

    #[test]
    fn mcp_dc_source_accepts_bare_instance_names_case_insensitive() {
        let root = unique_temp("dc-source");
        icstudio_project::ProjectStore::create(
            &root,
            "mcp-dc-demo",
            icstudio_project::ObjectId::new(0x1111_2222_3333_4448, 0x5555_6666_7777_888c),
        )
        .unwrap();
        let nets = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        let top = Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "IBIAS",
                    DeviceKind::CurrentSource,
                    nets(&["out", "0"]),
                    "0.1m",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k").unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &top).unwrap();

        let server = McpServer::new(root.clone(), Some(root.clone()));
        for (req, expected) in [
            ("VIN", "V_VIN"),
            ("vin", "V_VIN"),
            ("V_VIN", "V_VIN"),
            ("IBIAS", "I_IBIAS"),
            ("ibias", "I_IBIAS"),
        ] {
            let args = format!(
                "{{\"name\":\"top\",\"analysis\":\"dc\",\"source\":\"{req}\",\"start\":0,\"stop\":1,\"step\":0.5}}"
            );
            let res = call(&server, 1, "simulate", &args);
            assert_eq!(
                structured(&res).get("source").and_then(JsonValue::as_str),
                Some(expected),
                "source={req}: {res:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mcp_netlist_expands_lib_corners_and_bsim4_version_cards() {
        let root = unique_temp("lib-bsim4");
        icstudio_project::ProjectStore::create(
            &root,
            "mcp-lib-demo",
            icstudio_project::ObjectId::new(0x1111_2222_3333_4449, 0x5555_6666_7777_888d),
        )
        .unwrap();
        std::fs::write(
            root.join("corners.lib"),
            "* Multi-corner BSIM4 test library\n\
             .lib tt\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.45 U0=400)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.45 U0=200)\n\
             .endl tt\n\
             .lib ff\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.35 U0=480)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.35 U0=240)\n\
             .endl ff\n\
             .lib ss\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.55 U0=320)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.55 U0=160)\n\
             .endl ss\n\
             .lib fs\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.35 U0=480)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.55 U0=160)\n\
             .endl fs\n\
             .lib sf\n\
             .model ncorner NMOS (LEVEL=54 VERSION=4.5 VTH0=0.55 U0=320)\n\
             .model pcorner PMOS (LEVEL=54 VERSION=4.5 VTH0=-0.35 U0=240)\n\
             .endl sf\n",
        )
        .unwrap();

        let server = McpServer::new(root.clone(), Some(root.clone()));
        let mut vouts = BTreeMap::new();
        for corner in ["tt", "ff", "ss", "fs", "sf"] {
            let name = format!("inv_{corner}.sp");
            std::fs::write(
                root.join(&name),
                format!(
                    "corner inv {corner}\n\
                     .lib corners.lib {corner}\n\
                     .subckt inv out in 0\n\
                     VDD vdd 0 1.8\n\
                     VIN in 0 0.9\n\
                     MP out in vdd vdd pcorner w=2u l=0.15u\n\
                     MN out in 0 0 ncorner w=1u l=0.15u\n\
                     .ends inv\n"
                ),
            )
            .unwrap();
            let res = call(
                &server,
                2,
                "simulate",
                &format!("{{\"netlist\":\"{name}\",\"analysis\":\"op\"}}"),
            );
            let out_v = structured(&res)
                .get("nodeVoltages")
                .and_then(JsonValue::as_array)
                .unwrap()
                .iter()
                .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some("out"))
                .and_then(|entry| entry.get("voltage"))
                .and_then(JsonValue::as_f64)
                .unwrap();
            vouts.insert(corner, out_v);
        }
        assert!(
            vouts["fs"] < vouts["tt"] && vouts["tt"] < vouts["sf"],
            "{vouts:?}"
        );
        assert!(vouts["ff"] != vouts["ss"], "{vouts:?}");

        std::fs::write(
            root.join("inv_bad.sp"),
            "bad corner\n\
             .lib corners.lib zz\n\
             .subckt inv out 0\n\
             R1 out 0 1k\n\
             .ends inv\n",
        )
        .unwrap();
        let err_res = call(
            &server,
            3,
            "simulate",
            "{\"netlist\":\"inv_bad.sp\",\"analysis\":\"op\"}",
        );
        let msg = err_res
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(JsonValue::as_str)
            .unwrap();
        assert!(msg.contains("unknown .lib section 'zz'"), "{msg}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mcp_tran_adaptive_and_solver_defaults_and_non_tran_adaptive_rules() {
        let root = unique_temp("defaults");
        icstudio_project::ProjectStore::create(
            &root,
            "mcp-defaults-demo",
            icstudio_project::ObjectId::new(0x1111_2222_3333_444a, 0x5555_6666_7777_888e),
        )
        .unwrap();
        let nets = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        let rc = Schematic::new("rc")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "1.0")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1n")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &rc).unwrap();

        let server = McpServer::new(root.clone(), Some(root.clone()));

        let tran_default = call(
            &server,
            10,
            "simulate",
            "{\"name\":\"rc\",\"analysis\":\"tran\",\"stopTime\":1e-6,\"timeStep\":1e-7}",
        );
        let tran_sc = structured(&tran_default);
        assert_eq!(
            tran_sc.get("solver").and_then(JsonValue::as_str),
            Some("sparse-lu")
        );
        let accepted = tran_sc
            .get("adaptive")
            .and_then(|v| v.get("accepted"))
            .and_then(JsonValue::as_i64);
        assert!(accepted.is_some_and(|n| n >= 1), "{tran_sc:?}");

        let tran_fixed = call(
            &server,
            11,
            "simulate",
            "{\"name\":\"rc\",\"analysis\":\"tran\",\"stopTime\":1e-6,\"timeStep\":1e-7,\"adaptive\":false}",
        );
        let fixed_sc = structured(&tran_fixed);
        assert_eq!(
            fixed_sc.get("solver").and_then(JsonValue::as_str),
            Some("sparse-lu")
        );
        assert!(fixed_sc.get("adaptive").is_none(), "{fixed_sc:?}");

        let op_default = call(
            &server,
            12,
            "simulate",
            "{\"name\":\"rc\",\"analysis\":\"op\"}",
        );
        assert_eq!(
            structured(&op_default)
                .get("solver")
                .and_then(JsonValue::as_str),
            Some("sparse-lu")
        );

        let op_bad = call(
            &server,
            13,
            "simulate",
            "{\"name\":\"rc\",\"analysis\":\"op\",\"adaptive\":true}",
        );
        assert_eq!(
            op_bad
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(JsonValue::as_i64),
            Some(-32602)
        );
        let msg = op_bad
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(JsonValue::as_str)
            .unwrap();
        assert!(msg.contains("adaptive is only supported for tran"), "{msg}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
