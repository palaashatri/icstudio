//! Headless ICStudio command-line surface.
//!
//! Every project read and mutation goes through the same transactional
//! services used by the MCP gateway and the desktop application. Errors are
//! reported on standard error with exit status 1. Rust port of
//! `dev.icstudio.cli.IcStudioCli`.

use std::io::Write;
use std::path::{Path, PathBuf};

use icstudio_command::{
    AddCell, AddLibrary, AddView, CommandError, ProjectCommand, TransactionalProjectService,
};
use icstudio_platform::{
    DependencyLicences, ProgrammeEvidence, check_dependency_licences, generate_sbom,
    json::{JsonValue, Members, escape, parse_top_level_members},
    licence::LicencePolicy,
    parse_cargo_lock,
};
use icstudio_project::{
    EXPERIMENT_SETUP_KINDS, ExperimentHistoryRecord, ExperimentHistoryVariation, ExperimentStore,
    LinkKind, ObjectId, Revision, StoredExperiment, ViewLink, ViewLinks, experiment_canonical_json,
    experiment_history_corners_descriptor, experiment_history_input_hash,
    experiment_history_montecarlo_descriptor, experiment_history_optimize_descriptor,
    experiment_history_sensitivity_descriptor, experiment_history_yield_descriptor,
    experiment_integer_value, experiment_number_value, experiment_optional_bool,
    experiment_ordered_json, experiment_required, experiment_spec_array, experiment_spec_integer,
    experiment_spec_number, experiment_spec_string, experiment_string_value,
    experiment_validate_spec,
};

pub mod tapeout;

/// Usage text (the Java-authoritative command list).
pub const USAGE: &str = "Usage: icstudio [--project-root PATH] <command> [options]\n\n\
Commands:\n\
\x20 project create --path PATH --name NAME\n\
\x20 project show --path PATH\n\
\x20 project add-library --path PATH --name NAME --expected-revision N [--request-id ID] [--actor ACTOR]\n\
\x20 project add-cell --path PATH --library LIB --name NAME --expected-revision N [--request-id ID] [--actor ACTOR]\n\
\x20 project add-view --path PATH --library LIB --cell CELL --name NAME --kind KIND --expected-revision N [--request-id ID] [--actor ACTOR]\n\
\x20 validate\n\
\x20 truth\n\
\x20 capabilities [--output PATH]\n\
\x20 checkpoint --name CP-...\n\
\x20 resume-check --checkpoint CP-...\n\
\x20 license-check [--sbom PATH]\n\
\x20 sbom [--output PATH]\n\
\x20 simulate --path PATH (--schematic NAME | --netlist PATH) --analysis op|dc|tran|ac|noise [options] [--param NAME=VALUE]... [--persist]\n\
\x20   dc: --source NAME --start V --stop V --step V [--output-node NODE]\n\
\x20   tran: --stop-time S --time-step S\n\
\x20   ac|noise: --start-frequency HZ --stop-frequency HZ --points N\n\
\x20   noise: [--output-node NODE] [--input-source SOURCE]\n\
\x20   [--package PACKAGE] [--solver dense|sparse] [--adaptive] [--temperature-celsius CELSIUS]\n\
\x20   --adaptive: adaptive LTE step control (tran only)\n\
\x20 experiment corners --path PATH --schematic NAME --param PARAM --values V1,V2,... --measure NODE [--persist]\n\
\x20 experiment montecarlo --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA) [--variation PARAM=uniform(LO,HI)]... [--persist]\n\
\x20 experiment yield --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA)|uniform(LO,HI) [--variation ...] --spec LOW:HIGH [--persist]\n\
\x20 experiment optimize --path PATH --schematic NAME --measure NODE --target NUMBER --param PARAM=LOW:HIGH[:START]... [--max-iterations N] [--tolerance F64] [--persist]\n\
\x20 experiment sensitivity --path PATH --schematic NAME --measure NODE --param PARAM [--param ...] [--step-scale F64] [--persist]\n\
\x20 experiment save --path PATH --name NAME --kind KIND --spec FILE\n\
\x20 experiment list --path PATH\n\
\x20 experiment show --path PATH --name NAME\n\
\x20 experiment delete --path PATH --name NAME\n\
\x20 experiment run --path PATH --name NAME\n\
\x20 experiment history --path PATH [--schematic NAME] [--kind KIND] [--limit N]\n\
\x20 experiment check --path PATH [--schematic NAME] [--kind KIND] [--min-yield F64] [--mean-range LOW:HIGH] [--max-objective F64]\n\
\x20 tapeout package --path PATH --design NAME\n\
\x20 tapeout verify --path PATH --design NAME\n\
\x20 help\n\
\x20 schematic list --path PATH\n\
\x20 schematic show --path PATH --name NAME\n\
\x20 schematic create --path PATH --name NAME [--port P ...]\n\
\x20 schematic import --path PATH --input FILE --format cdl|spectre\n\
\x20 schematic export --path PATH --name NAME --output FILE --format cdl|spectre\n\
\x20 layout list --path PATH\n\
\x20 layout show --path PATH --name NAME\n\
\x20 layout create --path PATH --name NAME [--top CELL] [--dbu METERS]\n\
\x20 layout export --path PATH --name NAME --output FILE --format oasis|gds|def\n\
\x20 layout import --path PATH --name NAME --input FILE --format oasis|gds|def [--lef FILE]\n\
\x20 layout route --path PATH --name LAYOUT --schematic SCHEMATIC (--net NET | --all) [--width N] [--clearance N] [--via-cost N] [--ripup N] [--grid N] [--layer LAYER[/DATATYPE]]\n\
\x20 results list --path PATH\n\
\x20 results show --path PATH --run ID\n\
\x20 results stats --path PATH --run ID\n\
\x20 results export --path PATH --run ID --output FILE [--threshold N] [--format vcd|fst] [--analog]\n\
\x20 results import --path PATH --input FILE [--format vcd|fst]\n\
\x20 lef inspect --input FILE\n\
\x20 lef emit --input FILE --output FILE\n\
\x20 lef technology --input FILE [--name NAME]\n\
\x20 technology import --path PATH --name NAME --input FILE\n\
\x20 technology list --path PATH\n\
\x20 technology show --path PATH --name NAME\n\
\x20 technology export --path PATH --name NAME --output FILE\n\
\x20 technology update --path PATH --name NAME --input FILE --expected-revision N\n\
\x20 technology attached --path PATH\n\
\x20 drc run --path PATH --layout NAME --rules FILE [--persist]\n\
\x20 lvs run --path PATH --layout NAME --schematic NAME --rules FILE [--persist]\n\
\x20 pex run --path PATH --layout NAME --rules FILE [--schematic NAME] [--persist]\n\
\x20 schematic patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]\n\
\x20 layout patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]\n\
\x20 project link-view --path PATH --library LIB --cell CELL --view VIEW --kind schematic|layout|symbol --name NAME\n\
\x20 project unlink-view --path PATH --library LIB --cell CELL --view VIEW\n\
\x20 project links --path PATH\n";

/// CLI failure: a malformed invocation or an execution error.
#[derive(Debug)]
enum CliError {
    Usage(String),
    Failure(String),
    /// The command already printed its normal output and the result
    /// itself determines the exit status (`experiment check` when at
    /// least one evaluated entry fails). No error line is written: the
    /// printed output carries the outcome, as it does for a successful
    /// command, and only the status differs.
    Status(i32),
}

fn usage(reason: impl Into<String>) -> CliError {
    CliError::Usage(reason.into())
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<CommandError> for CliError {
    fn from(error: CommandError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::ProjectStoreError> for CliError {
    fn from(error: icstudio_project::ProjectStoreError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_platform::EvidenceError> for CliError {
    fn from(error: icstudio_platform::EvidenceError) -> Self {
        CliError::Failure(error.0)
    }
}

impl From<icstudio_schematic::SchematicError> for CliError {
    fn from(error: icstudio_schematic::SchematicError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::LayoutStoreError> for CliError {
    fn from(error: icstudio_project::LayoutStoreError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::TechnologyStoreError> for CliError {
    fn from(error: icstudio_project::TechnologyStoreError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::ExperimentStoreError> for CliError {
    fn from(error: icstudio_project::ExperimentStoreError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::LefDefError> for CliError {
    fn from(error: icstudio_project::LefDefError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_schematic::SymbolError> for CliError {
    fn from(error: icstudio_schematic::SymbolError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_project::ViewLinksError> for CliError {
    fn from(error: icstudio_project::ViewLinksError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_results::ResultError> for CliError {
    fn from(error: icstudio_results::ResultError) -> Self {
        CliError::Failure(error.to_string())
    }
}

impl From<icstudio_drc::DrcError> for CliError {
    fn from(error: icstudio_drc::DrcError) -> Self {
        CliError::Failure(error.0)
    }
}

impl From<icstudio_lvs::LvsError> for CliError {
    fn from(error: icstudio_lvs::LvsError) -> Self {
        CliError::Failure(error.0)
    }
}

impl From<icstudio_pex::PexError> for CliError {
    fn from(error: icstudio_pex::PexError) -> Self {
        CliError::Failure(error.0)
    }
}

/// Runs one command. Returns the process exit status; never exits the process.
pub fn run(arguments: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match execute(arguments, out, err) {
        Ok(()) => 0,
        Err(CliError::Usage(message)) => {
            let _ = write!(err, "icstudio: {message}\n\n{USAGE}\n");
            1
        }
        Err(CliError::Failure(message)) => {
            let _ = writeln!(err, "icstudio: {message}");
            1
        }
        Err(CliError::Status(code)) => code,
    }
}

fn execute(arguments: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut args: Vec<String> = arguments.to_vec();
    let root: PathBuf = take_option(&mut args, "--project-root")?
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if args.is_empty() {
        return Err(usage("missing command"));
    }
    let command = args.remove(0);
    match command.as_str() {
        "project" => project_command(&root, &mut args, out),
        "validate" => {
            require_empty(&args)?;
            ProgrammeEvidence::validate_project_state(&root)?;
            writeln!(out, "project state: valid")?;
            Ok(())
        }
        "truth" => {
            require_empty(&args)?;
            let computed = ProgrammeEvidence::truth_score(&root)?;
            let reported = ProgrammeEvidence::reported_truth_score(&root)?;
            writeln!(out, "ICStudio truth score: {computed:.2}/100")?;
            writeln!(out, "reported score: {reported:.2}/100")?;
            writeln!(out, "assessment: score counts only accepted checkpoints")?;
            Ok(())
        }
        "capabilities" => {
            let output = take_option(&mut args, "--output")?.map(PathBuf::from);
            require_empty(&args)?;
            let report = ProgrammeEvidence::capability_report_markdown(&root)?;
            match output {
                Some(output) => {
                    let destination = root.join(output);
                    if let Some(parent) = destination.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(destination, report)?;
                }
                None => {
                    write!(out, "{report}")?;
                }
            }
            Ok(())
        }
        "checkpoint" => {
            let name = take_option(&mut args, "--name")?
                .ok_or_else(|| usage("checkpoint requires --name"))?;
            require_empty(&args)?;
            let path = ProgrammeEvidence::create_checkpoint(&root, &name)?;
            writeln!(out, "created checkpoint {}", path.display())?;
            Ok(())
        }
        "resume-check" => {
            let checkpoint = take_option(&mut args, "--checkpoint")?
                .ok_or_else(|| usage("resume-check requires --checkpoint"))?;
            require_empty(&args)?;
            ProgrammeEvidence::resume_check(&root, &checkpoint)?;
            writeln!(out, "checkpoint {checkpoint}: compatible")?;
            Ok(())
        }
        "license-check" => licence_check(&root, &mut args, out),
        "sbom" => sbom_command(&root, &mut args, out),
        "simulate" => simulate_command(&root, &mut args, out),
        "experiment" => experiment_command(&root, &mut args, out, err),
        "drc" => drc_command(&root, &mut args, out),
        "lvs" => lvs_command(&root, &mut args, out),
        "pex" => pex_command(&root, &mut args, out),
        "schematic" => schematic_command(&root, &mut args, out),
        "layout" => layout_command(&root, &mut args, out),
        "lef" => lef_command(&root, &mut args, out),
        "technology" => technology_command(&root, &mut args, out),
        "results" => results_command(&root, &mut args, out),
        "tapeout" => tapeout_command(&root, &mut args, out),
        "tapeout.package" => {
            args.insert(0, "package".to_string());
            tapeout_command(&root, &mut args, out)
        }
        "tapeout.verify" => {
            args.insert(0, "verify".to_string());
            tapeout_command(&root, &mut args, out)
        }
        "help" | "--help" | "-h" => {
            writeln!(out, "{USAGE}")?;
            Ok(())
        }
        other => Err(usage(format!("unknown command '{other}'"))),
    }
}

fn project_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("project requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("project command requires --path"))?;

    match subcommand.as_str() {
        "create" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("project create requires --name"))?;
            require_empty(args)?;
            let service = TransactionalProjectService::create(&path, name, random_object_id())?;
            writeln!(out, "{}", service.snapshot().summary_json())?;
            Ok(())
        }
        "show" => {
            require_empty(args)?;
            let service = TransactionalProjectService::open(&path)?;
            writeln!(out, "{}", service.snapshot().summary_json())?;
            Ok(())
        }
        "add-library" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("project add-library requires --name"))?;
            commit_mutation(&path, args, out, Box::new(AddLibrary { name }))
        }
        "add-cell" => {
            let library = take_option(args, "--library")?
                .ok_or_else(|| usage("project add-cell requires --library"))?;
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("project add-cell requires --name"))?;
            commit_mutation(&path, args, out, Box::new(AddCell { library, name }))
        }
        "add-view" => {
            let library = take_option(args, "--library")?
                .ok_or_else(|| usage("project add-view requires --library"))?;
            let cell = take_option(args, "--cell")?
                .ok_or_else(|| usage("project add-view requires --cell"))?;
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("project add-view requires --name"))?;
            let kind = take_option(args, "--kind")?
                .ok_or_else(|| usage("project add-view requires --kind"))?;
            commit_mutation(
                &path,
                args,
                out,
                Box::new(AddView {
                    library,
                    cell,
                    name,
                    kind,
                }),
            )
        }
        "link-view" => {
            let library = take_option(args, "--library")?
                .ok_or_else(|| usage("project link-view requires --library"))?;
            let cell = take_option(args, "--cell")?
                .ok_or_else(|| usage("project link-view requires --cell"))?;
            let view = take_option(args, "--view")?
                .ok_or_else(|| usage("project link-view requires --view"))?;
            let kind_text = take_option(args, "--kind")?
                .ok_or_else(|| usage("project link-view requires --kind"))?;
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("project link-view requires --name"))?;
            require_empty(args)?;
            let kind = LinkKind::parse(&kind_text).ok_or_else(|| {
                usage(format!(
                    "unknown link kind '{kind_text}'; expected 'schematic', 'layout', or 'symbol'"
                ))
            })?;
            let snapshot = icstudio_project::ProjectStore::open_snapshot(&path)?;
            let mut links = ViewLinks::load(&path)?;
            // Hierarchy and name validation happen here; the link is only
            // persisted once the target is known to exist, so a failed
            // target check leaves the stored links untouched.
            links.link(
                &snapshot,
                &library,
                &cell,
                &view,
                ViewLink {
                    kind,
                    name: name.clone(),
                },
            )?;
            verify_link_target(&path, kind, &name)?;
            ViewLinks::save(&path, &links)?;
            let stored = links.get(&library, &cell, &view).expect("link just stored");
            writeln!(
                out,
                "{}",
                view_link_entry_json(&library, &cell, &view, stored)
            )?;
            Ok(())
        }
        "unlink-view" => {
            let library = take_option(args, "--library")?
                .ok_or_else(|| usage("project unlink-view requires --library"))?;
            let cell = take_option(args, "--cell")?
                .ok_or_else(|| usage("project unlink-view requires --cell"))?;
            let view = take_option(args, "--view")?
                .ok_or_else(|| usage("project unlink-view requires --view"))?;
            require_empty(args)?;
            let mut links = ViewLinks::load(&path)?;
            let removed = links.unlink(&library, &cell, &view)?;
            ViewLinks::save(&path, &links)?;
            writeln!(
                out,
                "{}",
                view_link_entry_json(&library, &cell, &view, &removed)
            )?;
            Ok(())
        }
        "links" => {
            require_empty(args)?;
            let links = ViewLinks::load(&path)?;
            writeln!(out, "{}", bounded_view_links_json(&links))?;
            Ok(())
        }
        other => Err(usage(format!("unknown project command '{other}'"))),
    }
}

/// Compact JSON for one view link together with its hierarchy key.
fn view_link_entry_json(library: &str, cell: &str, view: &str, link: &ViewLink) -> String {
    icstudio_project::ViewLinkEntry {
        library: library.to_string(),
        cell: cell.to_string(),
        view: view.to_string(),
        link: link.clone(),
    }
    .to_json()
}

/// Bounded JSON array of every stored view link, sorted by
/// `(library, cell, view)` (at most [`MAX_SUMMARY_ENTRIES`] entries).
fn bounded_view_links_json(links: &ViewLinks) -> String {
    let entries = links
        .list()
        .into_iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|entry| entry.to_json())
        .collect::<Vec<_>>();
    format!("[{}]", entries.join(","))
}

/// Verifies that the artifact `name` exists (and decodes) in the store for
/// `kind`, naming the missing artifact and listing what exists.
fn verify_link_target(path: &Path, kind: LinkKind, name: &str) -> Result<(), CliError> {
    match kind {
        LinkKind::Schematic => {
            open_stored_schematic(path, name)?;
        }
        LinkKind::Layout => {
            load_stored_layout(path, name)?;
        }
        LinkKind::Symbol => {
            let available = icstudio_schematic::SymbolStore::list(path)?;
            if !available.iter().any(|candidate| candidate == name) {
                return Err(CliError::Failure(format!(
                    "unknown symbol '{name}'; available: {}",
                    bounded_names(&available)
                )));
            }
            icstudio_schematic::SymbolStore::open(path, name)?;
        }
    }
    Ok(())
}

fn commit_mutation(
    path: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    command: Box<dyn ProjectCommand>,
) -> Result<(), CliError> {
    let expected_revision = required_revision(args)?;
    let request_id = take_option(args, "--request-id")?.unwrap_or_else(|| {
        format!(
            "cli-{}-{}",
            std::process::id(),
            expected_revision.to_unsigned_string()
        )
    });
    let actor = take_option(args, "--actor")?.unwrap_or_else(|| "cli".to_string());
    require_empty(args)?;
    let mut service = TransactionalProjectService::open(path)?;
    service.commit(
        expected_revision,
        &request_id,
        &actor,
        &[command],
        icstudio_command::CommitFailpoint::None,
    )?;
    writeln!(out, "{}", service.snapshot().summary_json())?;
    Ok(())
}

/// `simulate --path <project> (--schematic NAME | --netlist PATH) --analysis op|dc|tran|ac|noise ...`
///
/// Exactly one of `--schematic` (a stored schematic) and `--netlist` (a SPICE
/// netlist file, for example the PEX back-annotated `backannotated.spice`) is
/// required; giving both or neither is a usage error. A relative `--netlist`
/// path is resolved under the `--path` project first, then under
/// `--project-root`. Netlist runs share the schematic run-manifest identity:
/// the run id is derived from the netlist's top circuit name, its canonical
/// text, the model package, the accuracy mode, and the analysis parameters,
/// so the CLI and the MCP `simulate` tool agree byte-for-byte.
///
/// Prints the shared [`icstudio_spice::SimulationSummary`] JSON that the MCP
/// `simulate` tool returns as structured content, unchanged for every analysis
/// except one DC-only addition: `--output-node NODE` appends a bounded
/// `transfer` curve for that node, read from the summary's per-node `outputs`.
/// The summary's legacy `output` block describes the swept source's positive
/// node, which `sweptNode` names explicitly.
///
/// `--package` selects the compact device-model package (default
/// [`icstudio_spice::DEFAULT_MODEL_PACKAGE`]); the structural device package is
/// the shared default because the CLI has no separate option for it.
/// `--solver dense|sparse` selects the real linear solver (default dense) and
/// `--adaptive` enables adaptive LTE step control for a transient analysis
/// only; using it with any other analysis is a usage error. Both are part of
/// the shared run identity, so a non-default configuration gets its own id.
///
/// `--temperature-celsius CELSIUS` selects the simulation (device)
/// temperature for the run, converted to kelvin (`CELSIUS + 273.15`) for the
/// shared spice hook; the value must be finite and strictly above -273.15
/// (kelvin > 0), checked before any simulation as a named usage error
/// echoing the input. Absent is `temperature_k: None` everywhere -- the
/// schematic request, the netlist entry point, and the `--param` overridden
/// netlist run alike -- so default run ids and outputs are byte-identical
/// to the pre-temperature behaviour. When present, the temperature is
/// folded into the shared run identity (`Some(k)`), so the run id changes;
/// the summary JSON shape is unchanged and gains no temperature field (the
/// shared `SimulationSummary` carries no temperature member -- the run id
/// is the surface record of the corner, as it is for solver/adaptive).
/// Only evaluators that consume a temperature respond (BSIM4-subset cards,
/// Verilog-A, noise thermal terms); Level-1 and diode evaluations are
/// unaffected by construction (see `Circuit::set_temperature_k`).
///
/// Analysis parameters: `--source/--start/--stop/--step` (dc; `--source`
/// accepts either the schematic instance name or the netlisted name),
/// `--stop-time/--time-step` (tran), `--start-frequency/--stop-frequency/
/// --points` (ac and noise), and `--output-node/--input-source` (noise; the
/// defaults are the first non-ground node and the first independent source).
///
/// `--param NAME=VALUE` (repeatable, stored-schematic runs only) overrides a
/// schematic parameter for this run only: the stored schematic is loaded, the
/// overrides are applied to an in-memory copy (see
/// [`apply_parameter_overrides`]), and the overridden schematic is flattened
/// and run through the netlist entry point that shares the same run identity
/// and result persistence, so the stored schematic file is never modified.
/// A name the schematic does not declare is added as a parameter; because
/// the netlister only substitutes parameters that are referenced, an unused
/// new parameter leaves the result unchanged.
fn simulate_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("simulate requires --path"))?;
    let schematic = take_option(args, "--schematic")?;
    let netlist_arg = take_option(args, "--netlist")?;
    let netlist_path = match (&schematic, &netlist_arg) {
        (Some(_), Some(_)) => {
            return Err(usage(
                "simulate accepts either --schematic or --netlist, not both",
            ));
        }
        (None, None) => {
            return Err(usage(
                "simulate requires --schematic NAME or --netlist PATH",
            ));
        }
        (_, Some(value)) => Some(resolve_netlist_path(root, &path, value)),
        _ => None,
    };
    let analysis_name =
        take_option(args, "--analysis")?.ok_or_else(|| usage("simulate requires --analysis"))?;
    let package = take_option(args, "--package")?
        .unwrap_or_else(|| icstudio_spice::DEFAULT_MODEL_PACKAGE.to_string());
    let solver = match take_option(args, "--solver")? {
        Some(name) => icstudio_spice::SolverKind::parse(&name).ok_or_else(|| {
            usage(format!(
                "unknown solver '{name}'; expected 'dense' or 'sparse'"
            ))
        })?,
        None => icstudio_spice::SolverKind::Dense,
    };
    let adaptive = take_flag(args, "--adaptive");
    // Parsed (and validated) here, before any analysis construction or
    // simulation, so an invalid temperature is a usage error that never
    // starts a run. `None` when absent: every run path below then keeps
    // its historical `temperature_k: None`.
    let temperature_k = optional_temperature_k(args)?;
    let persist = take_flag(args, "--persist");
    let param_specs = take_all_options(args, "--param")?;
    let param_overrides = parse_param_overrides(&param_specs)?;
    if !param_overrides.is_empty() && schematic.is_none() {
        return Err(usage(
            "simulate --param requires --schematic; it cannot be used with --netlist",
        ));
    }
    let mut dc_context: Option<DcContext> = None;
    let analysis = match analysis_name.as_str() {
        "op" => icstudio_spice::Analysis::Op,
        "dc" => {
            let requested = take_option(args, "--source")?
                .ok_or_else(|| usage("simulate --analysis dc requires --source"))?;
            let output_node = take_option(args, "--output-node")?;
            let start = required_number(args, "--start")?;
            let stop = required_number(args, "--stop")?;
            let step = required_number(args, "--step")?;
            let mut circuit = source_circuit(
                &path,
                schematic.as_deref(),
                netlist_path.as_deref(),
                netlist_arg.as_deref(),
                &package,
                &param_overrides,
            )?;
            circuit.set_solver(solver);
            let (source, swept_node) = resolve_independent_source(&circuit, &requested)?;
            dc_context = Some(DcContext {
                circuit,
                source: source.clone(),
                swept_node,
                output_node,
                start,
                stop,
                step,
            });
            icstudio_spice::Analysis::Dc {
                source,
                start,
                stop,
                step,
            }
        }
        "tran" => icstudio_spice::Analysis::Tran {
            stop_time: required_number(args, "--stop-time")?,
            time_step: required_number(args, "--time-step")?,
        },
        "ac" => icstudio_spice::Analysis::Ac {
            start_frequency: required_number(args, "--start-frequency")?,
            stop_frequency: required_number(args, "--stop-frequency")?,
            points: required_usize(args, "--points")?,
        },
        "noise" => {
            let output_node = take_option(args, "--output-node")?;
            let input_source = match take_option(args, "--input-source")? {
                Some(requested) => {
                    let circuit = source_circuit(
                        &path,
                        schematic.as_deref(),
                        netlist_path.as_deref(),
                        netlist_arg.as_deref(),
                        &package,
                        &param_overrides,
                    )?;
                    Some(resolve_independent_source(&circuit, &requested)?.0)
                }
                None => None,
            };
            icstudio_spice::Analysis::Noise {
                start_frequency: required_number(args, "--start-frequency")?,
                stop_frequency: required_number(args, "--stop-frequency")?,
                points: required_usize(args, "--points")?,
                output_node,
                input_source,
            }
        }
        other => {
            return Err(usage(format!(
                "unsupported analysis '{other}'; expected 'op', 'dc', 'tran', 'ac', or 'noise'"
            )));
        }
    };
    if adaptive && analysis_name != "tran" {
        return Err(usage("adaptive is only supported for tran analysis"));
    }
    require_empty(args)?;
    let summary = match (&schematic, &netlist_path, &netlist_arg) {
        (Some(name), None, None) if !param_overrides.is_empty() => {
            // Stored schematic with `--param` overrides: flatten the
            // overridden in-memory schematic (the stored file is untouched)
            // and run the shared netlist entry point, which derives the same
            // run identity and result persistence as the schematic entry
            // point below. The overrides were already applied when the
            // DC/noise source circuit was resolved above, so every analysis
            // honours them identically.
            let flattened = overridden_flattened(&path, name, &param_overrides, &package)?;
            let models = icstudio_spice::device_model_package(&package).ok_or_else(|| {
                CliError::Failure(format!(
                    "unknown model package '{package}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ))
            })?;
            icstudio_spice::run_netlist_simulation_with_temperature(
                &path,
                &flattened,
                name,
                &models,
                &analysis,
                icstudio_spice::AccuracyMode::Moderate,
                persist,
                solver,
                adaptive,
                temperature_k,
            )
        }
        (Some(name), None, None) => {
            let request = icstudio_spice::SimulationRequest {
                schematic_name: name.clone(),
                analysis,
                device_package: icstudio_spice::DEFAULT_DEVICE_PACKAGE.to_string(),
                model_package: package,
                persist,
                solver,
                adaptive,
                temperature_k: None,
            }
            .with_temperature_k(temperature_k);
            icstudio_spice::run_simulation(&path, &request)
        }
        (None, Some(netlist_file), Some(display)) => {
            let netlist = load_netlist_file(netlist_file, display)?;
            let models = icstudio_spice::device_model_package(&package).ok_or_else(|| {
                CliError::Failure(format!(
                    "unknown model package '{package}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ))
            })?;
            let top = netlist.top().to_string();
            icstudio_spice::run_netlist_simulation_with_temperature(
                &path,
                &netlist,
                &top,
                &models,
                &analysis,
                icstudio_spice::AccuracyMode::Moderate,
                persist,
                solver,
                adaptive,
                temperature_k,
            )
        }
        _ => {
            return Err(usage(
                "simulate accepts either --schematic or --netlist, not both",
            ));
        }
    };
    match summary {
        Ok(summary) => {
            let text = summary.to_json();
            match &dc_context {
                Some(context) => writeln!(out, "{}", dc_summary_json(&text, context)?)?,
                None => writeln!(out, "{text}")?,
            }
            Ok(())
        }
        Err(error) => Err(CliError::Failure(error.message().to_string())),
    }
}

/// Maximum values swept by one `experiment corners` invocation.
const MAX_EXPERIMENT_CORNER_VALUES: usize = 64;

/// Maximum samples drawn by one `experiment montecarlo` invocation. The
/// output shows every requested sample, so this also bounds the JSON line.
const MAX_EXPERIMENT_MONTECARLO_SAMPLES: usize = 256;

/// `experiment corners --path PATH --schematic NAME --param PARAM --values V1,V2,... --measure NODE [--persist]`.
///
/// Sweeps one schematic parameter over literal values: for each value, in
/// input order, an in-memory copy of the stored schematic with that one
/// parameter overridden is flattened over the project schematics and run at
/// an operating point, and the voltage of `--measure NODE` is read from the
/// run summary. Corners are measured with
/// [`icstudio_experiment::run_corners_checked`], so a failing corner (for
/// example an unknown measure node) is reported in its own slot and does not
/// abort the sweep.
///
/// `--values` is a non-empty comma-separated list of at most
/// [`MAX_EXPERIMENT_CORNER_VALUES`] schematic parameter strings (mirroring
/// [`MAX_SUMMARY_ENTRIES`]); empty entries and longer lists are usage
/// errors. Each value is passed verbatim to
/// [`icstudio_schematic::Schematic::with_overridden_parameters`]. `--param`
/// must be declared on the stored schematic: sweeping an undeclared
/// parameter is a usage-style error naming the parameter and the declared
/// ones, reported before any simulation, rather than silently sweeping a
/// parameter the netlister would ignore.
///
/// Each corner is an [`icstudio_experiment::Corner`] named
/// `format!("{PARAM}={value}")`. Its `temperature_celsius` (27.0) and
/// `supply_volts` (0.0) are carried at those defaults because the engine has
/// no temperature/supply hooks and the swept variable is the named schematic
/// parameter, not temperature or supply; `model_overrides` is empty. The
/// operating-point run uses the same netlist entry point as the
/// `simulate --param` path
/// ([`icstudio_spice::run_netlist_simulation_with_solver`]) at
/// [`icstudio_spice::AccuracyMode::Moderate`] accuracy with the dense
/// solver. Without `--persist` there is no persistence (the default, and
/// the legacy behaviour byte-for-byte), so no simulation result is stored;
/// the stored schematic is never modified either way. One history line is
/// appended after the output (see `record_experiment_history`); history
/// recording is unchanged by `--persist` (it still records only the
/// experiment summary, never the persisted run ids: the persisted runs
/// are ordinary result-store runs, readable via `results list|show|stats`).
///
/// `--persist` stores each successfully measured corner through that same
/// netlist entry point with `persist=true` — the path `simulate --persist`
/// uses, with no separate store writer here. Run identity is verified in
/// `icstudio-spice` (`run_bound`): the run id hashes the canonical SPICE
/// text of the flattened netlist (plus model package, accuracy, solver,
/// adaptive flag, and analysis parameters), so a referenced parameter
/// override is part of the canonical text and distinct corner values get
/// distinct run ids (duplicate values, or a declared-but-unreferenced
/// parameter the netlister does not substitute, share one id and one
/// identical result set, exactly as `simulate --param` does). The measure
/// is taken from a first non-persisted run and only a successful measure
/// is re-run persisted, so a failing corner (for example an unknown
/// measure node) stores no run. When `--persist` is given the output
/// gains `"persistedRuns":[runId|null,...]` in corner order (one entry
/// per corner, `null` where the corner failed — a persistence failure on
/// an otherwise measured corner fails that corner); without the flag the
/// key is absent and the output is byte-identical to the legacy shape.
///
/// Prints one bounded JSON line:
/// `{"schematic":NAME,"parameter":PARAM,"measure":NODE,"corners":[{"name":...,"value":number|null,"error":string|null}...],"summary":{...}|null,"failed":N[,"persistedRuns":[runId|null,...]]}`
/// where `summary` is the [`icstudio_experiment::Summary`] fields (`count`,
/// `mean`, `stddev`, `min`, `max`, `p05`, `p50`, `p95`) computed by
/// `Summary::from_measurements` over the successful corner values only, and
/// `null` when no corner succeeds. The command exits 0 in that case too
/// (with `summary: null` and `failed` counting every corner): structured
/// partial results are the contract, matching the per-corner non-aborting
/// semantics of `run_corners_checked`, and automation reads the outcome
/// from the JSON rather than from the exit status. Usage and execution
/// failures before the sweep (missing options, an unknown schematic, an
/// undeclared `--param`) still exit 1 with a named error.
fn experiment_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("experiment requires a subcommand"));
    }
    let subcommand = args.remove(0);
    match subcommand.as_str() {
        "corners" => experiment_corners_command(root, args, out, err, None),
        "montecarlo" => experiment_montecarlo_command(root, args, out, err, None),
        "yield" => experiment_yield_command(root, args, out, err, None),
        "optimize" => experiment_optimize_command(root, args, out, err, None),
        "sensitivity" => experiment_sensitivity_command(root, args, out, err, None),
        "save" => experiment_save_command(root, args, out),
        "list" => experiment_list_command(root, args, out),
        "show" => experiment_show_command(root, args, out),
        "delete" => experiment_delete_command(root, args, out),
        "run" => experiment_run_command(root, args, out, err),
        "history" => experiment_history_command(root, args, out),
        "check" => experiment_check_command(root, args, out),
        other => Err(usage(format!("unknown experiment command '{other}'"))),
    }
}

fn experiment_corners_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    setup: Option<&str>,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment corners requires --path"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("experiment corners requires --schematic"))?;
    let parameter = take_option(args, "--param")?
        .ok_or_else(|| usage("experiment corners requires --param"))?;
    let values_text = take_option(args, "--values")?
        .ok_or_else(|| usage("experiment corners requires --values"))?;
    let measure = take_option(args, "--measure")?
        .ok_or_else(|| usage("experiment corners requires --measure"))?;
    let persist = take_flag(args, "--persist");
    require_empty(args)?;
    if schematic_name.is_empty() {
        return Err(usage(
            "experiment corners requires a non-empty --schematic value",
        ));
    }
    if parameter.is_empty() {
        return Err(usage(
            "experiment corners requires a non-empty --param value",
        ));
    }
    if measure.is_empty() {
        return Err(usage(
            "experiment corners requires a non-empty --measure value",
        ));
    }
    let values = parse_experiment_corner_values(&values_text)?;
    // The existing named error for a missing schematic, before the
    // declared-parameter check and any simulation.
    let stored = open_stored_schematic(&path, &schematic_name)?;
    if !stored.parameters().contains_key(&parameter) {
        let declared: Vec<String> = stored.parameters().keys().cloned().collect();
        return Err(usage(format!(
            "experiment corners --param '{parameter}' is not declared on schematic \
             '{schematic_name}'; declared parameters: {}",
            bounded_names(&declared)
        )));
    }
    // One corner per value, in input order. Temperature and supply are
    // carried at their defaults (27.0 C, 0.0 V) because the engine has no
    // temperature/supply hooks; the swept variable is the named schematic
    // parameter, so there are no model overrides either.
    let corners: Vec<icstudio_experiment::Corner> = values
        .iter()
        .map(|value| icstudio_experiment::Corner {
            name: format!("{parameter}={value}"),
            temperature_celsius: 27.0,
            supply_volts: 0.0,
            model_overrides: std::collections::BTreeMap::new(),
        })
        .collect();
    let models = icstudio_spice::device_model_package(icstudio_spice::DEFAULT_MODEL_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown model package '{}'; expected 'open_demo_level1' or 'open_demo_bsim4'",
                icstudio_spice::DEFAULT_MODEL_PACKAGE
            ))
        })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let base_library = icstudio_spice::schematic_library(&path)?;
    // Persisted run id per corner, in corner order (`None` for a failed
    // corner), collected beside the checked results `run_corners_checked`
    // returns. The closure pushes exactly one entry per corner, including
    // on early failures, so the two lists stay aligned position by
    // position. Only read (and only printed) when `--persist` was given.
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
            // swept parameter changes), mirroring `overridden_flattened`.
            let overrides =
                std::collections::BTreeMap::from([(parameter.clone(), value.to_string())]);
            let top = stored
                .with_overridden_parameters(&overrides)
                .map_err(|error| error.to_string())?;
            let mut library = base_library.clone();
            library.insert(top.name().to_string(), top.clone());
            let flattened =
                icstudio_schematic::netlist(&top, &library).map_err(|error| error.to_string())?;
            let top_circuit = flattened
                .circuits()
                .get(flattened.top())
                .ok_or_else(|| "netlist top circuit is missing".to_string())?;
            for instance in top_circuit.instances().values() {
                if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
                    continue;
                }
                if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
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
            // The same netlist entry point as `simulate --param`, at
            // Moderate accuracy with the dense solver. This first run
            // never persists: it reproduces the legacy measure exactly,
            // and only a successful measure is persisted below, so a
            // failing corner stores no run.
            let measured = (|| {
                let run_summary = icstudio_spice::run_netlist_simulation_with_solver(
                    &path,
                    &flattened,
                    &schematic_name,
                    &models,
                    &icstudio_spice::Analysis::Op,
                    icstudio_spice::AccuracyMode::Moderate,
                    false,
                    icstudio_spice::SolverKind::Dense,
                    false,
                )
                .map_err(|error| error.message().to_string())?;
                match run_summary
                    .node_voltages()
                    .iter()
                    .find(|(node, _)| node == &measure)
                {
                    Some((_, voltage)) if voltage.is_finite() => Ok(*voltage),
                    Some((_, voltage)) => Err(format!(
                        "node '{measure}' produced a non-finite voltage {voltage} in schematic \
                         '{schematic_name}'"
                    )),
                    None => Err(format!(
                        "unknown measure node '{measure}' in schematic '{schematic_name}'; \
                         available: {}",
                        bounded_names(
                            &run_summary
                                .node_voltages()
                                .iter()
                                .map(|(node, _)| node.clone())
                                .collect::<Vec<_>>()
                        )
                    )),
                }
            })();
            match measured {
                Ok(voltage) if persist => {
                    // The same entry point with `persist=true` — the path
                    // `simulate --persist` uses. The run id is derived
                    // inside `icstudio-spice` from the canonical text of
                    // this overridden flattened netlist (see the command
                    // docs), so distinct referenced overrides store
                    // distinct runs. A persistence failure fails this
                    // corner rather than reporting an unstored value.
                    let persisted = icstudio_spice::run_netlist_simulation_with_solver(
                        &path,
                        &flattened,
                        &schematic_name,
                        &models,
                        &icstudio_spice::Analysis::Op,
                        icstudio_spice::AccuracyMode::Moderate,
                        true,
                        icstudio_spice::SolverKind::Dense,
                        false,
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
    let successful: Vec<f64> = results
        .iter()
        .filter_map(|(_, result)| result.as_ref().ok().copied())
        .collect();
    let failed = results.iter().filter(|(_, result)| result.is_err()).count();
    // Summary over the successful corners only; null when none succeed.
    // The sweep still exits 0 (see the command docs): the per-corner
    // errors in the JSON carry what failed.
    let summary = if successful.is_empty() {
        None
    } else {
        Some(
            icstudio_experiment::Summary::from_measurements(&successful)
                .map_err(CliError::Failure)?,
        )
    };
    let persisted_runs = persisted_runs.borrow();
    writeln!(
        out,
        "{}",
        experiment_corners_json(
            &schematic_name,
            &parameter,
            &measure,
            &results,
            summary.as_ref(),
            failed,
            persist.then_some(persisted_runs.as_slice())
        )
    )?;
    // Record exactly one history line after the normal output (including
    // the all-failed structured result above); a recording failure only
    // warns on stderr and never fails this command. See
    // `record_experiment_history`.
    let descriptor =
        experiment_history_corners_descriptor(&schematic_name, &parameter, &values, &measure);
    record_experiment_history(
        &path,
        "corners",
        &schematic_name,
        &measure,
        setup,
        &format!(
            "{{\"failed\":{failed},\"summary\":{}}}",
            experiment_summary_json(summary.as_ref())
        ),
        &descriptor,
        err,
    );
    Ok(())
}

/// Parses the `--values` list of `experiment corners`.
///
/// The text must be a non-empty comma-separated list with no empty entries
/// and at most [`MAX_EXPERIMENT_CORNER_VALUES`] values; violations are usage
/// errors echoing the text. Entries are returned verbatim (no trimming):
/// schematic-parameter validation happens per corner when the override is
/// applied.
fn parse_experiment_corner_values(text: &str) -> Result<Vec<String>, CliError> {
    if text.is_empty() {
        return Err(usage(
            "experiment corners --values requires a non-empty comma-separated list",
        ));
    }
    let values: Vec<String> = text.split(',').map(str::to_string).collect();
    if values.iter().any(|value| value.is_empty()) {
        return Err(usage(format!(
            "invalid --values '{text}'; every value must be non-empty"
        )));
    }
    if values.len() > MAX_EXPERIMENT_CORNER_VALUES {
        return Err(usage(format!(
            "experiment corners --values accepts at most {MAX_EXPERIMENT_CORNER_VALUES} values; got {}",
            values.len()
        )));
    }
    Ok(values)
}

/// The `,"persistedRuns":[...]` output member shared by
/// `experiment corners --persist` and `experiment montecarlo --persist`:
/// one entry per corner/sample in input order, the stored run id for a
/// measured-and-persisted entry and `null` for a failed one. Absent
/// entirely (empty string) when `--persist` was not given, keeping the
/// legacy output byte-identical. The list length is bounded by the
/// corner/sample bounds ([`MAX_EXPERIMENT_CORNER_VALUES`] /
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

/// Outcome of the single persisted re-run of `experiment optimize
/// --persist` / `experiment sensitivity --persist`: the stored run id
/// (`None` when the re-run stored nothing), plus the persistence error
/// when a finite result's re-run failed (`Some` only with `run_id: None`).
struct ExperimentPersistedOutcome {
    run_id: Option<String>,
    persist_error: Option<String>,
}

/// The `,"persistedRun":...` output member shared by `experiment optimize
/// --persist` and `experiment sensitivity --persist`, appended after the
/// last legacy key (`historyLength` / `sensitivities` respectively — the
/// same append-last placement `experiment corners` uses for
/// `persistedRuns` after `failed`). Absent entirely (empty string) when
/// `--persist` was not given, keeping the legacy output byte-identical.
/// A `persistError` string follows `persistedRun` only when the persisted
/// re-run failed after an otherwise successful result (see the command
/// docs for why that case still succeeds).
fn experiment_persisted_run_json(persisted: Option<&ExperimentPersistedOutcome>) -> String {
    match persisted {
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
    }
}

/// The one bounded JSON line printed by `experiment corners` (see
/// [`experiment_command`] for the documented shape).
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
                json_number(*value)
            ),
            Err(error) => format!(
                "{{\"name\":{},\"value\":null,\"error\":{}}}",
                json_string(name),
                json_string(error)
            ),
        })
        .collect::<Vec<_>>();
    let summary = experiment_summary_json(summary);
    let persisted_runs = experiment_persisted_runs_json(persisted_runs);
    format!(
        "{{\"schematic\":{},\"parameter\":{},\"measure\":{},\"corners\":[{}],\"summary\":{summary},\"failed\":{failed}{persisted_runs}}}",
        json_string(schematic_name),
        json_string(parameter),
        json_string(measure),
        corners.join(",")
    )
}

/// The `summary` member shared by `experiment corners` and
/// `experiment montecarlo`: the [`icstudio_experiment::Summary`] fields, or
/// `null` when there are no successful measurements.
fn experiment_summary_json(summary: Option<&icstudio_experiment::Summary>) -> String {
    match summary {
        Some(summary) => format!(
            "{{\"count\":{},\"mean\":{},\"stddev\":{},\"min\":{},\"max\":{},\"p05\":{},\"p50\":{},\"p95\":{}}}",
            summary.count,
            json_number(summary.mean),
            json_number(summary.stddev),
            json_number(summary.min),
            json_number(summary.max),
            json_number(summary.p05),
            json_number(summary.p50),
            json_number(summary.p95)
        ),
        None => "null".to_string(),
    }
}

/// `experiment montecarlo --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA) [--variation PARAM=uniform(LO,HI)]... [--persist]`.
///
/// Draws `--samples` deterministic samples with
/// [`icstudio_experiment::MonteCarlo`] (algorithm
/// [`icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION`]): for each sample,
/// in draw order, an in-memory copy of the stored schematic with every
/// varied parameter overridden by its drawn value is flattened over the
/// project schematics, run at an operating point with the same netlist entry
/// point as `experiment corners`
/// ([`icstudio_spice::run_netlist_simulation_with_solver`]) at
/// [`icstudio_spice::AccuracyMode::Moderate`] accuracy with the dense solver,
/// and the voltage of `--measure NODE` is read from the run summary. The
/// stored schematic is never modified. One history line is appended after
/// the output (see `record_experiment_history`); history recording is
/// unchanged by `--persist` (it still records only the experiment summary,
/// never the persisted run ids).
///
/// `--persist` (default off, the legacy behaviour byte-for-byte: no result
/// stored and no extra output key) stores each successfully measured sample
/// through that same entry point with `persist=true` — the path
/// `simulate --persist` uses, with no separate store writer here. Run
/// identity is the verified `icstudio-spice` one (see
/// `experiment corners`): the canonical text of the flattened netlist with
/// this sample's drawn overrides is hashed, so distinct draws of a
/// referenced parameter store distinct runs, while repeated draws (for
/// example a degenerate distribution) or a declared-but-unreferenced
/// varied parameter share one id and one identical result set. The measure
/// is taken from a first non-persisted run and only a successful measure
/// is re-run persisted, so a failing sample stores no run. When given, the
/// output gains `"persistedRuns":[runId|null,...]` in sample order (one
/// entry per sample, `null` where the sample failed — a persistence
/// failure on an otherwise measured sample fails that sample); without the
/// flag the key is absent.
///
/// `--variation` is repeatable and required at least once. Each spec is
/// exactly `PARAM=normal(MU,SIGMA)` or `PARAM=uniform(LO,HI)` with finite
/// `f64` arguments (see [`parse_experiment_montecarlo_variations`]); a
/// parameter may be varied only once, so a duplicate parameter in two
/// `--variation` specs is a usage error naming the duplicate. Distributions
/// are in the ABSOLUTE base units of the parameter: a drawn `f64` is
/// formatted with `{}` Display and passed verbatim as the override string,
/// with no suffix scaling, so `uniform(1000,3000)` for a resistor draws
/// values between 1000 and 3000 ohms. Degenerate distributions keep the
/// `MonteCarlo` semantics (reversed uniform bounds swap, a negative
/// standard deviation uses its magnitude). `--samples` is required and must
/// be an integer in `1..=256`
/// ([`MAX_EXPERIMENT_MONTECARLO_SAMPLES`]); `--seed` is required and must be
/// a `u64`. Every varied parameter must be declared on the stored
/// schematic: varying an undeclared parameter is a usage-style error naming
/// the parameter and the declared ones, reported before any simulation,
/// mirroring `experiment corners`.
///
/// Samples are measured with the same non-aborting checked semantics as
/// `experiment corners` (`run_corners_checked`), but iterated manually over
/// the draws rather than through synthesized `sample-<index>` corners: a
/// Monte Carlo sample carries no temperature/supply corner state, and
/// iterating the draws directly keeps each draw beside its `Result` for the
/// output. Every sample is attempted, in order; a failing sample (for
/// example an unknown or non-finite `--measure` node) is reported in its
/// own slot and does not abort the run.
///
/// Prints one bounded JSON line:
/// `{"schematic":NAME,"measure":NODE,"seed":U64,"algorithm":"splitmix64-boxmuller-v1","samples":[{"index":I,"parameters":{PARAM:number,...},"value":number|null,"error":string|null}...],"summary":{...}|null,"failed":N[,"persistedRuns":[runId|null,...]]}`
/// where `algorithm` is [`icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION`],
/// each sample's `parameters` are its drawn values as numbers, `summary` is
/// the [`icstudio_experiment::Summary`] fields computed by
/// `Summary::from_measurements` over the successful measures only, and
/// `null` when none succeed. Displayed samples are capped at `--samples`
/// itself (at most 256, so every sample is shown). The command exits 0 in
/// the all-failed case too (with `summary: null` and `failed` counting every
/// sample): structured partial results are the contract, matching the
/// per-sample non-aborting semantics above, and automation reads the outcome
/// from the JSON rather than from the exit status. Usage and execution
/// failures before the run (missing options, an unknown schematic, an
/// undeclared varied parameter) still exit 1 with a named error.
fn experiment_montecarlo_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    setup: Option<&str>,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment montecarlo requires --path"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("experiment montecarlo requires --schematic"))?;
    let measure = take_option(args, "--measure")?
        .ok_or_else(|| usage("experiment montecarlo requires --measure"))?;
    let seed_text = take_option(args, "--seed")?
        .ok_or_else(|| usage("experiment montecarlo requires --seed"))?;
    let samples_text = take_option(args, "--samples")?
        .ok_or_else(|| usage("experiment montecarlo requires --samples"))?;
    let variation_specs = take_all_options(args, "--variation")?;
    let persist = take_flag(args, "--persist");
    require_empty(args)?;
    if schematic_name.is_empty() {
        return Err(usage(
            "experiment montecarlo requires a non-empty --schematic value",
        ));
    }
    if measure.is_empty() {
        return Err(usage(
            "experiment montecarlo requires a non-empty --measure value",
        ));
    }
    let seed: u64 = seed_text.parse().map_err(|_| {
        usage(format!(
            "experiment montecarlo --seed requires an unsigned 64-bit integer, found '{seed_text}'"
        ))
    })?;
    let samples_count: usize = samples_text.parse().map_err(|_| {
        usage(format!(
            "experiment montecarlo --samples requires an integer between 1 and \
             {MAX_EXPERIMENT_MONTECARLO_SAMPLES}, found '{samples_text}'"
        ))
    })?;
    if !(1..=MAX_EXPERIMENT_MONTECARLO_SAMPLES).contains(&samples_count) {
        return Err(usage(format!(
            "experiment montecarlo --samples must be between 1 and \
             {MAX_EXPERIMENT_MONTECARLO_SAMPLES}, found '{samples_text}'"
        )));
    }
    if variation_specs.is_empty() {
        return Err(usage(
            "experiment montecarlo requires at least one --variation \
             PARAM=normal(MU,SIGMA)|PARAM=uniform(LO,HI)",
        ));
    }
    let variations = parse_experiment_montecarlo_variations(&variation_specs)?;
    // The existing named error for a missing schematic, before the
    // declared-parameter check and any simulation.
    let stored = open_stored_schematic(&path, &schematic_name)?;
    let declared: Vec<String> = stored.parameters().keys().cloned().collect();
    for variation in &variations {
        if !stored.parameters().contains_key(&variation.parameter) {
            return Err(usage(format!(
                "experiment montecarlo --variation '{}' is not declared on schematic \
                 '{schematic_name}'; declared parameters: {}",
                variation.parameter,
                bounded_names(&declared)
            )));
        }
    }
    let descriptor = experiment_history_montecarlo_descriptor(
        &schematic_name,
        &measure,
        seed,
        samples_count,
        &experiment_history_variations(&variations),
    );
    let experiment = icstudio_experiment::MonteCarlo {
        seed,
        samples: samples_count,
        variations,
    };
    let draws = experiment.samples();
    let models = icstudio_spice::device_model_package(icstudio_spice::DEFAULT_MODEL_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown model package '{}'; expected 'open_demo_level1' or 'open_demo_bsim4'",
                icstudio_spice::DEFAULT_MODEL_PACKAGE
            ))
        })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let base_library = icstudio_spice::schematic_library(&path)?;
    // Measure one sample, mirroring the per-corner closure of
    // `experiment_corners_command`: the overridden copy, flattened over the
    // project library with the named schematic replaced by its overridden
    // copy, at an operating point (Moderate accuracy, dense solver), with
    // the measure node's voltage read from the summary. Alongside the
    // voltage it returns the persisted run id when `--persist` stored this
    // sample (`None` without the flag).
    let measure_sample = |overrides: &std::collections::BTreeMap<String, String>| -> Result<
        (f64, Option<String>),
        String,
    > {
            let top = stored
                .with_overridden_parameters(overrides)
                .map_err(|error| error.to_string())?;
            let mut library = base_library.clone();
            library.insert(top.name().to_string(), top.clone());
            let flattened =
                icstudio_schematic::netlist(&top, &library).map_err(|error| error.to_string())?;
            let top_circuit = flattened
                .circuits()
                .get(flattened.top())
                .ok_or_else(|| "netlist top circuit is missing".to_string())?;
            for instance in top_circuit.instances().values() {
                if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
                    continue;
                }
                if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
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
            // exactly, and only a successful measure is persisted below,
            // so a failing sample stores no run (see the command docs).
            let measured = (|| {
                let run_summary = icstudio_spice::run_netlist_simulation_with_solver(
                    &path,
                    &flattened,
                    &schematic_name,
                    &models,
                    &icstudio_spice::Analysis::Op,
                    icstudio_spice::AccuracyMode::Moderate,
                    false,
                    icstudio_spice::SolverKind::Dense,
                    false,
                )
                .map_err(|error| error.message().to_string())?;
                match run_summary
                    .node_voltages()
                    .iter()
                    .find(|(node, _)| node == &measure)
                {
                    Some((_, voltage)) if voltage.is_finite() => Ok(*voltage),
                    Some((_, voltage)) => Err(format!(
                        "node '{measure}' produced a non-finite voltage {voltage} in schematic \
                         '{schematic_name}'"
                    )),
                    None => Err(format!(
                        "unknown measure node '{measure}' in schematic '{schematic_name}'; \
                         available: {}",
                        bounded_names(
                            &run_summary
                                .node_voltages()
                                .iter()
                                .map(|(node, _)| node.clone())
                                .collect::<Vec<_>>()
                        )
                    )),
                }
            })();
            match measured {
                Ok(voltage) if persist => {
                    // The same entry point with `persist=true` — the path
                    // `simulate --persist` uses. A persistence failure
                    // fails this sample rather than reporting an unstored
                    // value.
                    let persisted = icstudio_spice::run_netlist_simulation_with_solver(
                        &path,
                        &flattened,
                        &schematic_name,
                        &models,
                        &icstudio_spice::Analysis::Op,
                        icstudio_spice::AccuracyMode::Moderate,
                        true,
                        icstudio_spice::SolverKind::Dense,
                        false,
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
    // Manual checked iteration (see the command docs): every sample is
    // attempted in draw order; a per-sample failure is kept in its slot and
    // does not abort the run.
    let mut results: Vec<MonteCarloSampleOutcome> = Vec::with_capacity(draws.len());
    for draw in &draws {
        // Drawn values are absolute base units: the `{}` Display text is the
        // override string (no suffix scaling).
        let overrides: std::collections::BTreeMap<String, String> = draw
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
    let successful: Vec<f64> = results
        .iter()
        .filter_map(|sample| sample.result.as_ref().ok().copied())
        .collect();
    let failed = results
        .iter()
        .filter(|sample| sample.result.is_err())
        .count();
    // Summary over the successful samples only; null when none succeed. The
    // run still exits 0 (see the command docs): the per-sample errors in the
    // JSON carry what failed.
    let summary = if successful.is_empty() {
        None
    } else {
        Some(
            icstudio_experiment::Summary::from_measurements(&successful)
                .map_err(CliError::Failure)?,
        )
    };
    let persisted_runs: Vec<Option<String>> = results
        .iter()
        .map(|sample| sample.persisted_run.clone())
        .collect();
    writeln!(
        out,
        "{}",
        experiment_montecarlo_json(
            &schematic_name,
            &measure,
            seed,
            &results,
            summary.as_ref(),
            failed,
            persist.then_some(persisted_runs.as_slice())
        )
    )?;
    // Record exactly one history line after the normal output (including
    // the all-failed structured result above); see
    // `record_experiment_history`.
    record_experiment_history(
        &path,
        "montecarlo",
        &schematic_name,
        &measure,
        setup,
        &format!(
            "{{\"failed\":{failed},\"summary\":{}}}",
            experiment_summary_json(summary.as_ref())
        ),
        &descriptor,
        err,
    );
    Ok(())
}

/// Parses the `--variation` specs of `experiment montecarlo`.
///
/// Each spec is exactly `PARAM=normal(MU,SIGMA)` or `PARAM=uniform(LO,HI)`:
/// the parameter name before the first `=` must be non-empty, the
/// distribution is `normal(...)` or `uniform(...)` with its closing
/// parenthesis, and the two arguments are finite `f64`s. Every parse
/// failure is a usage error echoing the offending spec. A parameter may
/// appear in only one variation: a duplicate parameter is a usage error
/// naming the parameter and the spec, because two distributions for one
/// parameter would make the draw order ambiguous to the caller.
/// Degenerate-but-finite arguments (reversed uniform bounds, a negative
/// standard deviation) are accepted; [`icstudio_experiment::MonteCarlo`]
/// defines their semantics.
fn parse_experiment_montecarlo_variations(
    specs: &[String],
) -> Result<Vec<icstudio_experiment::Variation>, CliError> {
    let mut variations: Vec<icstudio_experiment::Variation> = Vec::new();
    for spec in specs {
        let invalid = |reason: &str| {
            usage(format!(
                "invalid --variation '{spec}': {reason}; expected \
                 PARAM=normal(MU,SIGMA) or PARAM=uniform(LO,HI)"
            ))
        };
        let finite_arg = |text: &str| -> Result<f64, CliError> {
            let text = text.trim();
            text.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid("arguments must be finite numbers"))
        };
        let Some((parameter, distribution_text)) = spec.split_once('=') else {
            return Err(invalid("missing '='"));
        };
        if parameter.is_empty() {
            return Err(invalid("parameter name is empty"));
        }
        let (is_normal, args_text) = if let Some(inner) = distribution_text.strip_prefix("normal(")
        {
            (true, inner)
        } else if let Some(inner) = distribution_text.strip_prefix("uniform(") {
            (false, inner)
        } else {
            return Err(invalid("distribution must be normal(...) or uniform(...)"));
        };
        let Some(args_text) = args_text.strip_suffix(')') else {
            return Err(invalid("missing closing ')'"));
        };
        let mut args = args_text.split(',');
        let first_text = args.next().unwrap_or_default();
        let Some(second_text) = args.next() else {
            return Err(invalid("expected exactly two arguments"));
        };
        if args.next().is_some() {
            return Err(invalid("expected exactly two arguments"));
        }
        let first = finite_arg(first_text)?;
        let second = finite_arg(second_text)?;
        let distribution = if is_normal {
            icstudio_experiment::Distribution::Normal {
                mean: first,
                stddev: second,
            }
        } else {
            icstudio_experiment::Distribution::Uniform {
                low: first,
                high: second,
            }
        };
        if variations
            .iter()
            .any(|variation| variation.parameter == parameter)
        {
            return Err(usage(format!(
                "duplicate --variation parameter '{parameter}' in '{spec}'; \
                 each parameter may be varied only once"
            )));
        }
        variations.push(icstudio_experiment::Variation {
            parameter: parameter.to_string(),
            distribution,
        });
    }
    Ok(variations)
}

/// One measured Monte Carlo sample: its drawn parameters beside its
/// measurement `Result` (the unit of the manual checked iteration in
/// `experiment_montecarlo_command`), and the run id stored for it under
/// `--persist` (`None` without the flag or when the sample failed).
struct MonteCarloSampleOutcome {
    parameters: std::collections::BTreeMap<String, f64>,
    result: Result<f64, String>,
    persisted_run: Option<String>,
}

/// The one bounded JSON line printed by `experiment montecarlo` (see
/// [`experiment_montecarlo_command`] for the documented shape).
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
                .map(|(name, value)| format!("{}:{}", json_string(name), json_number(*value)))
                .collect::<Vec<_>>()
                .join(",");
            match &sample.result {
                Ok(value) => format!(
                    "{{\"index\":{index},\"parameters\":{{{parameters}}},\"value\":{},\"error\":null}}",
                    json_number(*value)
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

/// `experiment yield --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA)|uniform(LO,HI) [--variation ...] --spec LOW:HIGH [--persist]`.
///
/// Draws deterministic Monte Carlo samples exactly as
/// `experiment montecarlo` does (same `--variation` grammar parsed by
/// [`parse_experiment_montecarlo_variations`], the same declared-parameter
/// check, and the same `--seed`/`--samples` discipline: a required `u64`
/// seed and a required `--samples` count in `1..=256`
/// ([`MAX_EXPERIMENT_MONTECARLO_SAMPLES`])). For each draw, in draw order,
/// an in-memory copy of the stored schematic with every varied parameter
/// overridden by its drawn value (formatted with `{}` Display, in absolute
/// base units) is flattened over the project schematics, run at an
/// operating point with the same netlist entry point as
/// `experiment montecarlo`
/// ([`icstudio_spice::run_netlist_simulation_with_solver`]) at
/// [`icstudio_spice::AccuracyMode::Moderate`] accuracy with the dense
/// solver, and the voltage of `--measure NODE` is read from the run
/// summary. The stored schematic is never modified. One history line is
/// appended after the output (see `record_experiment_history`); history
/// recording is unchanged by `--persist` (it still records only the
/// experiment summary, never the persisted run ids).
///
/// `--persist` (default off, the legacy behaviour byte-for-byte: no result
/// stored and no extra output key) stores each successfully measured
/// sample exactly as `experiment montecarlo --persist` does: each measure
/// is taken from a first non-persisted run and only a successful measure
/// is re-run persisted through the same netlist entry point with
/// `persist=true`, so a failed measure stores no run and a persistence
/// failure fails that sample (counted in `failedMeasures`). Run identity
/// is the verified `icstudio-spice` one (see `experiment corners`).
/// Without the flag this command stores nothing. A saved `yield` spec
/// with `"persist":true` synthesizes this flag through
/// `experiment_setup_argv` (see there).
///
/// # Spec and adaptation of the library yield estimate
///
/// `--spec LOW:HIGH` is required: exactly one `:` separating two finite
/// `f64` bounds on the MEASURED node voltage, with `low <= high`
/// ([`parse_experiment_yield_spec`]). `low == high` is allowed and means an
/// exact-value pass: a sample passes only when its measured voltage equals
/// that bound exactly. Passing is inclusive: a measured value in
/// `[LOW, HIGH]` passes.
///
/// In the library, [`icstudio_experiment::yield_estimate`] applies its
/// spec predicate to the parameter DRAWS of a Monte Carlo run. This
/// command adapts that draw-predicate to a measured-output predicate: the
/// spec bounds are on the simulated `--measure` voltage, which is an
/// outcome of a draw rather than a draw itself, so counting is computed
/// over the measured outcomes (mirroring the manual per-sample iteration
/// of `experiment montecarlo`), not by calling `yield_estimate` with a
/// predicate over the draws. The Wilson 95% interval and the yield
/// fraction are nevertheless computed exactly as the library's
/// [`icstudio_experiment::YieldResult`] computes them over
/// `(passing, samples)`: [`experiment_yield_outcome`] mirrors the
/// library formula (including the `samples == 0` degenerate `NaN` fraction
/// with a `(0, 1)` interval, which the CLI's `1..=256` `--samples` range
/// makes unreachable here, and the exact pinning of the lower bound to
/// `0.0` when nothing passes and the upper bound to `1.0` when everything
/// passes). The tests cross-check this mirror against `yield_estimate`
/// itself on a synthetic analytic predicate.
///
/// A failed measure (an unknown or non-finite `--measure` node, or any
/// other per-sample operating-point failure) counts as NOT passing and is
/// counted in `failedMeasures`; the denominator is always the total
/// number of draws (`samples`), never the number of successful measures.
///
/// Prints one bounded JSON line:
/// `{"schematic":NAME,"measure":NODE,"spec":{"low":NUMBER,"high":NUMBER},"seed":U64,"samples":N,"passing":N,"failedMeasures":N,"yield":FRACTION,"confidenceInterval95":[LOWER,UPPER][,"persistedRuns":[runId|null,...]]}`
/// where `yield` is `passing / samples` and `confidenceInterval95` is the
/// Wilson interval above; `persistedRuns` appears only with `--persist`,
/// appended last (after `confidenceInterval95`, the last legacy key), one
/// entry per sample in draw order and `null` where the measure failed.
/// The command exits 0 even when no sample passes
/// or every measure fails (with `passing: 0`, `yield: 0`, and
/// `failedMeasures` counting every failed measure): structured results
/// are the contract, matching the non-aborting semantics of
/// `experiment montecarlo`, and automation reads the outcome from the
/// JSON rather than from the exit status. Usage and execution failures
/// before the run (missing options, a malformed `--spec`, an unknown
/// schematic, an undeclared varied parameter) still exit 1 with a named
/// error.
fn experiment_yield_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    setup: Option<&str>,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment yield requires --path"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("experiment yield requires --schematic"))?;
    let measure = take_option(args, "--measure")?
        .ok_or_else(|| usage("experiment yield requires --measure"))?;
    let seed_text =
        take_option(args, "--seed")?.ok_or_else(|| usage("experiment yield requires --seed"))?;
    let samples_text = take_option(args, "--samples")?
        .ok_or_else(|| usage("experiment yield requires --samples"))?;
    let spec_text =
        take_option(args, "--spec")?.ok_or_else(|| usage("experiment yield requires --spec"))?;
    let variation_specs = take_all_options(args, "--variation")?;
    let persist = take_flag(args, "--persist");
    require_empty(args)?;
    if schematic_name.is_empty() {
        return Err(usage(
            "experiment yield requires a non-empty --schematic value",
        ));
    }
    if measure.is_empty() {
        return Err(usage(
            "experiment yield requires a non-empty --measure value",
        ));
    }
    let seed: u64 = seed_text.parse().map_err(|_| {
        usage(format!(
            "experiment yield --seed requires an unsigned 64-bit integer, found '{seed_text}'"
        ))
    })?;
    let samples_count: usize = samples_text.parse().map_err(|_| {
        usage(format!(
            "experiment yield --samples requires an integer between 1 and \
             {MAX_EXPERIMENT_MONTECARLO_SAMPLES}, found '{samples_text}'"
        ))
    })?;
    if !(1..=MAX_EXPERIMENT_MONTECARLO_SAMPLES).contains(&samples_count) {
        return Err(usage(format!(
            "experiment yield --samples must be between 1 and \
             {MAX_EXPERIMENT_MONTECARLO_SAMPLES}, found '{samples_text}'"
        )));
    }
    if variation_specs.is_empty() {
        return Err(usage(
            "experiment yield requires at least one --variation \
             PARAM=normal(MU,SIGMA)|PARAM=uniform(LO,HI)",
        ));
    }
    let variations = parse_experiment_montecarlo_variations(&variation_specs)?;
    let (spec_low, spec_high) = parse_experiment_yield_spec(&spec_text)?;
    // The existing named error for a missing schematic, before the
    // declared-parameter check and any simulation.
    let stored = open_stored_schematic(&path, &schematic_name)?;
    let declared: Vec<String> = stored.parameters().keys().cloned().collect();
    for variation in &variations {
        if !stored.parameters().contains_key(&variation.parameter) {
            return Err(usage(format!(
                "experiment yield --variation '{}' is not declared on schematic \
                 '{schematic_name}'; declared parameters: {}",
                variation.parameter,
                bounded_names(&declared)
            )));
        }
    }
    let descriptor = experiment_history_yield_descriptor(
        &schematic_name,
        &measure,
        seed,
        samples_count,
        &experiment_history_variations(&variations),
        spec_low,
        spec_high,
    );
    let experiment = icstudio_experiment::MonteCarlo {
        seed,
        samples: samples_count,
        variations,
    };
    let draws = experiment.samples();
    let models = icstudio_spice::device_model_package(icstudio_spice::DEFAULT_MODEL_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown model package '{}'; expected 'open_demo_level1' or 'open_demo_bsim4'",
                icstudio_spice::DEFAULT_MODEL_PACKAGE
            ))
        })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let base_library = icstudio_spice::schematic_library(&path)?;
    // Measure one sample, mirroring the per-sample closure of
    // `experiment_montecarlo_command`: the overridden copy, flattened over
    // the project library with the named schematic replaced by its
    // overridden copy, at an operating point (Moderate accuracy, dense
    // solver), with the measure node's voltage read from the summary.
    // Alongside the voltage it returns the persisted run id when
    // `--persist` stored this sample (`None` without the flag).
    let measure_sample = |overrides: &std::collections::BTreeMap<String, String>| -> Result<
        (f64, Option<String>),
        String,
    > {
            let top = stored
                .with_overridden_parameters(overrides)
                .map_err(|error| error.to_string())?;
            let mut library = base_library.clone();
            library.insert(top.name().to_string(), top.clone());
            let flattened =
                icstudio_schematic::netlist(&top, &library).map_err(|error| error.to_string())?;
            let top_circuit = flattened
                .circuits()
                .get(flattened.top())
                .ok_or_else(|| "netlist top circuit is missing".to_string())?;
            for instance in top_circuit.instances().values() {
                if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
                    continue;
                }
                if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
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
            // exactly, and only a successful measure is persisted below,
            // so a failing sample stores no run (see the command docs).
            let measured = (|| {
                let run_summary = icstudio_spice::run_netlist_simulation_with_solver(
                    &path,
                    &flattened,
                    &schematic_name,
                    &models,
                    &icstudio_spice::Analysis::Op,
                    icstudio_spice::AccuracyMode::Moderate,
                    false,
                    icstudio_spice::SolverKind::Dense,
                    false,
                )
                .map_err(|error| error.message().to_string())?;
                match run_summary
                    .node_voltages()
                    .iter()
                    .find(|(node, _)| node == &measure)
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
            })();
            match measured {
                Ok(voltage) if persist => {
                    // The same entry point with `persist=true` — the path
                    // `simulate --persist` uses, exactly as in
                    // `experiment_montecarlo_command`. A persistence
                    // failure fails this sample (counted in
                    // `failedMeasures`) rather than reporting an unstored
                    // value.
                    let persisted = icstudio_spice::run_netlist_simulation_with_solver(
                        &path,
                        &flattened,
                        &schematic_name,
                        &models,
                        &icstudio_spice::Analysis::Op,
                        icstudio_spice::AccuracyMode::Moderate,
                        true,
                        icstudio_spice::SolverKind::Dense,
                        false,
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
    // Count over measured outcomes (see the command docs): a finite
    // measured voltage inside the inclusive spec passes; a finite voltage
    // outside it does not; every failed measure counts as not passing and
    // is tallied in `failedMeasures`, with the total number of draws as
    // the denominator.
    let mut passing = 0usize;
    let mut failed_measures = 0usize;
    // Persisted run id per sample, in draw order (`None` for a failed
    // measure), collected beside the counting below so the two stay
    // aligned position by position. Only read (and only printed) when
    // `--persist` was given.
    let mut persisted_runs: Vec<Option<String>> = Vec::with_capacity(draws.len());
    for draw in &draws {
        // Drawn values are absolute base units: the `{}` Display text is
        // the override string (no suffix scaling).
        let overrides: std::collections::BTreeMap<String, String> = draw
            .iter()
            .map(|(name, value)| (name.clone(), format!("{value}")))
            .collect();
        let (result, persisted_run) = match measure_sample(&overrides) {
            Ok((value, run_id)) => (Ok(value), run_id),
            Err(error) => (Err(error), None),
        };
        persisted_runs.push(persisted_run);
        match result {
            Ok(value) if value.is_finite() && (spec_low..=spec_high).contains(&value) => {
                passing += 1;
            }
            Ok(value) if value.is_finite() => {}
            Ok(_) | Err(_) => {
                failed_measures += 1;
            }
        }
    }
    let outcome = experiment_yield_outcome(passing, draws.len());
    writeln!(
        out,
        "{}",
        experiment_yield_json(
            &schematic_name,
            &measure,
            (spec_low, spec_high),
            seed,
            &outcome,
            failed_measures,
            persist.then_some(persisted_runs.as_slice())
        )
    )?;
    // Record exactly one history line after the normal output (including
    // the zero-passing structured result above); see
    // `record_experiment_history`.
    let yield_json = if outcome.yield_fraction.is_finite() {
        json_number(outcome.yield_fraction)
    } else {
        "null".to_string()
    };
    record_experiment_history(
        &path,
        "yield",
        &schematic_name,
        &measure,
        setup,
        &format!(
            "{{\"passing\":{},\"samples\":{},\"yield\":{yield_json},\"failedMeasures\":{failed_measures}}}",
            outcome.passing, outcome.samples
        ),
        &descriptor,
        err,
    );
    Ok(())
}

/// Parses the `--spec LOW:HIGH` of `experiment yield`.
///
/// The text must be exactly two finite `f64` bounds separated by one `:`,
/// with `low <= high`. `low == high` is allowed (an exact-value pass on
/// the measured voltage; see [`experiment_yield_command`]); `low > high`
/// is a usage error. A missing or extra `:`, an unparseable bound, and a
/// non-finite bound (`inf`/`NaN`) are likewise usage errors echoing the
/// offending text.
fn parse_experiment_yield_spec(text: &str) -> Result<(f64, f64), CliError> {
    let invalid = |reason: String| {
        usage(format!(
            "invalid --spec '{text}': {reason}; expected LOW:HIGH"
        ))
    };
    let finite_arg = |part: &str, what: &str| -> Result<f64, CliError> {
        let part = part.trim();
        part.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| invalid(format!("{what} must be a finite number")))
    };
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() != 2 {
        return Err(invalid(format!(
            "expected exactly one ':' separating LOW and HIGH, found {} part(s)",
            parts.len()
        )));
    }
    let low = finite_arg(parts[0], "low bound")?;
    let high = finite_arg(parts[1], "high bound")?;
    if low > high {
        return Err(invalid(format!(
            "bounds must satisfy low <= high (low > high), got ({low}, {high})"
        )));
    }
    Ok((low, high))
}

/// Two-sided standard normal quantile for a 95% interval; the same
/// constant [`icstudio_experiment::yield_estimate`] uses (it is not
/// exported, so the mirror in [`experiment_yield_outcome`] restates it).
const EXPERIMENT_YIELD_Z_95: f64 = 1.959_963_984_540_054;

/// The yield fraction and Wilson 95% interval for `(passing, samples)`,
/// mirroring [`icstudio_experiment::yield_estimate`] exactly (see
/// [`experiment_yield_command`] for why the counting is mirrored rather
/// than delegated): the same `z`, denominator, center, and half-width,
/// clamped to `[0, 1]`, with the degenerate ends pinned (a zero lower
/// bound when `passing == 0`, a unit upper bound when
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

/// The one bounded JSON line printed by `experiment yield` (see
/// [`experiment_yield_command`] for the documented shape). A non-finite
/// yield fraction (only the `samples == 0` degenerate, unreachable through
/// the CLI's `--samples` range) has no JSON number spelling and prints as
/// `null`, the same convention as `experiment optimize`'s objective; the
/// spec bounds and interval ends are always finite here.
fn experiment_yield_json(
    schematic_name: &str,
    measure: &str,
    spec: (f64, f64),
    seed: u64,
    outcome: &icstudio_experiment::YieldResult,
    failed_measures: usize,
    persisted_runs: Option<&[Option<String>]>,
) -> String {
    let yield_json = if outcome.yield_fraction.is_finite() {
        json_number(outcome.yield_fraction)
    } else {
        "null".to_string()
    };
    let persisted_runs = experiment_persisted_runs_json(persisted_runs);
    format!(
        "{{\"schematic\":{},\"measure\":{},\"spec\":{{\"low\":{},\"high\":{}}},\"seed\":{seed},\"samples\":{},\"passing\":{},\"failedMeasures\":{failed_measures},\"yield\":{yield_json},\"confidenceInterval95\":[{},{}]{persisted_runs}}}",
        json_string(schematic_name),
        json_string(measure),
        json_number(spec.0),
        json_number(spec.1),
        outcome.samples,
        outcome.passing,
        json_number(outcome.confidence_interval_95.0),
        json_number(outcome.confidence_interval_95.1)
    )
}

/// Maximum objective-history entries shown by one `experiment optimize`
/// invocation. The exact history length is always reported separately.
const MAX_EXPERIMENT_OPTIMIZE_HISTORY: usize = 64;

/// `experiment optimize --path PATH --schematic NAME --measure NODE --target NUMBER --param PARAM=LOW:HIGH[:START]... [--max-iterations N] [--tolerance F64] [--persist]`.
///
/// Minimizes the squared error between the operating-point voltage of
/// `--measure NODE` and `--target` over one or more bounded schematic
/// parameters, using [`icstudio_experiment::minimize`] (projected
/// steepest descent with an Armijo backtracking line search; see that
/// crate's module documentation for the algorithm). Every objective
/// evaluation takes an in-memory copy of the stored schematic with every
/// optimized parameter overridden by its current (denormalized) value,
/// flattens it over the project schematics, runs it at an operating point
/// with the same netlist entry point as `experiment corners`
/// ([`icstudio_spice::run_netlist_simulation_with_solver`]) at
/// [`icstudio_spice::AccuracyMode::Moderate`] accuracy with the dense
/// solver, and reads the measure node's voltage from the run summary.
/// The objective is `(voltage - target)^2`, so a perfect match scores 0.
/// The stored schematic is never modified. One history line is appended
/// after the output (see `record_experiment_history`); history recording
/// is unchanged by `--persist` (it still records only the experiment
/// summary, never the persisted run id).
///
/// `--persist` (default off, the legacy behaviour byte-for-byte: no
/// result stored and no extra output key) never persists a minimization
/// evaluation: after `minimize` returns, and only when the objective is
/// finite, the identical operating point is re-run once with the best
/// (denormalized) parameters persisted through that same netlist entry
/// point with `persist=true` — the path `simulate --persist` uses — and
/// the stored run id from `persisted_run()` is captured, mirroring the
/// measure-first re-run of `experiment corners`/`experiment montecarlo`
/// (there every evaluation is already a non-persisted probe, so only
/// this one re-run stores). Run identity is the verified
/// `icstudio-spice` one (see `experiment corners`): the canonical text
/// of the flattened netlist with the best overrides is hashed. When
/// `--persist` is given the output gains `"persistedRun":runId|null`
/// immediately after `historyLength` (the last legacy key, mirroring
/// the MCP `experiment.optimize` placement); a null objective reports
/// `"persistedRun":null` and stores nothing, still exiting 0. A
/// persisted re-run failure after a finite objective instead succeeds
/// with `"persistedRun":null` plus a `"persistError"` string naming the
/// failure — the documented MCP choice for this command, deliberately
/// unlike `experiment corners` (where a persistence failure fails that
/// corner): discarding a valid optimum for a storage failure would lose
/// the result, so the optimum is reported and the storage failure is
/// named beside it. A saved `optimize` spec with `"persist":true`
/// synthesizes this flag through `experiment_setup_argv` (see there).
///
/// # Normalized coordinates
///
/// The library minimizer takes raw `-gradient` descent steps (the Armijo
/// backtracking line search starts at step 1.0 and only halves), so its
/// steps are in whatever units the parameters carry. In absolute schematic
/// units that progress is negligible: for a 1k/1k divider targeting 1/3
/// at the 1000-ohm start, the objective gradient with respect to ohms is
/// only about -8.3e-5, so steps are ~1e-4 ohms and even the default 1000
/// iterations move the value by well under an ohm. The CLI therefore runs
/// the minimizer over normalized unit-box coordinates
/// `u = (actual - low) / (high - low)` with bounds `(0.0, 1.0)`, converting
/// each candidate back with `actual = low + u * (high - low)` for the
/// simulation override, and denormalizing the best values for the output.
/// The library's semantics and tests are unchanged; only the coordinates
/// the CLI feeds it differ. `--tolerance` consequently applies in
/// normalized coordinates (gradient and step sizes over the unit box),
/// while `objective`, `iterations`, `converged`, and `history` keep their
/// usual meanings.
///
/// `--param` is repeatable and required at least once. Each spec is
/// `PARAM=LOW:HIGH` or `PARAM=LOW:HIGH:START` with finite `f64` bounds and
/// start in the ABSOLUTE base units of the parameter: a current value is
/// formatted with `{}` Display and passed verbatim as the override string,
/// with no suffix scaling, so `rval=500:3000:1000` searches resistor values
/// between 500 and 3000 ohms. `START` defaults to the midpoint of the
/// bounds; a start outside the bounds is clamped into them by
/// [`icstudio_experiment::minimize`], which only ever evaluates clamped
/// parameter vectors. Bounds must satisfy `low < high`, enforced through
/// [`icstudio_experiment::Parameters::validate`]. A parameter may be
/// optimized only once, so a duplicate parameter in two `--param` specs is
/// a usage error naming the duplicate. Every optimized parameter must be
/// declared on the stored schematic: optimizing an undeclared parameter is
/// a usage-style error naming the parameter and the declared ones,
/// reported before any simulation, mirroring `experiment corners`.
///
/// `--target` is required and must be a finite number. `--max-iterations`
/// is an optional positive integer (default
/// [`icstudio_experiment::OptimizeOptions::default`]'s `max_iterations`,
/// 1000) and `--tolerance` an optional positive finite number (default
/// likewise, 1e-8, in the normalized coordinates described above). The
/// finite-difference `step_scale` stays at its default (1.0); there is
/// deliberately no CLI flag for it in this slice.
///
/// Objective failures (for example an unknown or non-finite `--measure`
/// node, named with the available nodes) stop the minimization following
/// the library semantics, keeping the accepted parameters and history.
///
/// Prints one bounded JSON line:
/// `{"schematic":NAME,"measure":NODE,"target":NUMBER,"parameters":{PARAM:number,...},"objective":number|null,"iterations":N,"converged":bool,"history":[number,...],"historyLength":N[,"persistedRun":runId|null[,"persistError":string]]}`
/// where `parameters` are the best accepted values denormalized back to
/// the parameters' absolute base units, `objective` is the
/// squared error at them, `history` shows at most the first
/// [`MAX_EXPERIMENT_OPTIMIZE_HISTORY`] accepted objective values (the
/// initial value, then one per accepted step), and `historyLength` is the
/// exact history length. A totally failed run (the objective errored on
/// its first evaluation, so the library reports a `NaN` objective) prints
/// `"objective":null` with `converged:false` and still exits 0: structured
/// results are the contract, matching the structured-partial choice of
/// `experiment corners`/`experiment montecarlo`, and automation reads the
/// outcome from the JSON rather than from the exit status. Usage and
/// execution failures before the run (missing options, an unknown
/// schematic, an undeclared `--param`, malformed specs) still exit 1 with
/// a named error.
fn experiment_optimize_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    setup: Option<&str>,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment optimize requires --path"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("experiment optimize requires --schematic"))?;
    let measure = take_option(args, "--measure")?
        .ok_or_else(|| usage("experiment optimize requires --measure"))?;
    let target_text = take_option(args, "--target")?
        .ok_or_else(|| usage("experiment optimize requires --target"))?;
    let max_iterations_text = take_option(args, "--max-iterations")?;
    let tolerance_text = take_option(args, "--tolerance")?;
    let param_specs = take_all_options(args, "--param")?;
    let persist = take_flag(args, "--persist");
    require_empty(args)?;
    if schematic_name.is_empty() {
        return Err(usage(
            "experiment optimize requires a non-empty --schematic value",
        ));
    }
    if measure.is_empty() {
        return Err(usage(
            "experiment optimize requires a non-empty --measure value",
        ));
    }
    let target: f64 = target_text.parse().map_err(|_| {
        usage(format!(
            "experiment optimize --target requires a finite number, found '{target_text}'"
        ))
    })?;
    if !target.is_finite() {
        return Err(usage(format!(
            "experiment optimize --target requires a finite number, found '{target_text}'"
        )));
    }
    let defaults = icstudio_experiment::OptimizeOptions::default();
    let max_iterations = match &max_iterations_text {
        Some(text) => {
            let value: usize = text.parse().map_err(|_| {
                usage(format!(
                    "experiment optimize --max-iterations requires a positive integer, \
                     found '{text}'"
                ))
            })?;
            if value == 0 {
                return Err(usage(format!(
                    "experiment optimize --max-iterations requires a positive integer, \
                     found '{text}'"
                )));
            }
            value
        }
        None => defaults.max_iterations,
    };
    let tolerance = match &tolerance_text {
        Some(text) => {
            let value: f64 = text.parse().map_err(|_| {
                usage(format!(
                    "experiment optimize --tolerance requires a positive finite number, \
                     found '{text}'"
                ))
            })?;
            if !value.is_finite() || value <= 0.0 {
                return Err(usage(format!(
                    "experiment optimize --tolerance requires a positive finite number, \
                     found '{text}'"
                )));
            }
            value
        }
        None => defaults.tolerance,
    };
    if param_specs.is_empty() {
        return Err(usage(
            "experiment optimize requires at least one --param \
             PARAM=LOW:HIGH[:START]",
        ));
    }
    let ExperimentOptimizeParameters {
        normalized: initial,
        actual_bounds,
    } = parse_experiment_optimize_parameters(&param_specs)?;
    // The existing named error for a missing schematic, before the
    // declared-parameter check and any simulation.
    let stored = open_stored_schematic(&path, &schematic_name)?;
    let declared: Vec<String> = stored.parameters().keys().cloned().collect();
    for name in actual_bounds.keys() {
        if !stored.parameters().contains_key(name) {
            return Err(usage(format!(
                "experiment optimize --param '{name}' is not declared on schematic \
                 '{schematic_name}'; declared parameters: {}",
                bounded_names(&declared)
            )));
        }
    }
    // Canonical descriptor for the history `inputHash`: the `--param`
    // specs in sorted order (the run itself is order-independent over the
    // bounded parameters), plus the target and tuning values actually run.
    let descriptor = experiment_history_optimize_descriptor(
        &schematic_name,
        &measure,
        target,
        &param_specs,
        max_iterations,
        tolerance,
    );
    let models = icstudio_spice::device_model_package(icstudio_spice::DEFAULT_MODEL_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown model package '{}'; expected 'open_demo_level1' or 'open_demo_bsim4'",
                icstudio_spice::DEFAULT_MODEL_PACKAGE
            ))
        })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let base_library = icstudio_spice::schematic_library(&path)?;
    // The measure: override every optimized parameter on an in-memory
    // copy, flatten over the project library with the named schematic
    // replaced by its overridden copy, run one operating point (Moderate
    // accuracy, dense solver), read the measure node's voltage, and
    // square its error against the target. It returns the objective
    // beside the persisted run id when this call persisted (`None`
    // without persistence, exactly the flag the caller passes).
    // Minimization only ever calls it with `persist_run=false`
    // (evaluations never persist, see the command docs); the single
    // persisted re-run of the best parameters after minimization calls
    // it with `true`. A missing or non-finite node is an `Err`, so
    // `minimize` stops the run keeping the accepted state, exactly as
    // the library documents.
    let measure_candidate = |parameters: &icstudio_experiment::Parameters,
                             persist_run: bool|
     -> Result<(f64, Option<String>), String> {
        // The minimizer works in normalized unit-box coordinates (see the
        // command docs): denormalize each coordinate back to the
        // parameter's absolute base units, whose `{}` Display text is the
        // override string (no suffix scaling).
        let overrides: std::collections::BTreeMap<String, String> = parameters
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
        let flattened =
            icstudio_schematic::netlist(&top, &library).map_err(|error| error.to_string())?;
        let top_circuit = flattened
            .circuits()
            .get(flattened.top())
            .ok_or_else(|| "netlist top circuit is missing".to_string())?;
        for instance in top_circuit.instances().values() {
            if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
                continue;
            }
            if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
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
        let run_summary = icstudio_spice::run_netlist_simulation_with_solver(
            &path,
            &flattened,
            &schematic_name,
            &models,
            &icstudio_spice::Analysis::Op,
            icstudio_spice::AccuracyMode::Moderate,
            persist_run,
            icstudio_spice::SolverKind::Dense,
            false,
        )
        .map_err(|error| error.message().to_string())?;
        let voltage = match run_summary
            .node_voltages()
            .iter()
            .find(|(node, _)| node == &measure)
        {
            Some((_, voltage)) if voltage.is_finite() => *voltage,
            Some((_, voltage)) => {
                return Err(format!(
                    "node '{measure}' produced a non-finite voltage {voltage} in schematic \
                     '{schematic_name}'"
                ));
            }
            None => {
                return Err(format!(
                    "unknown measure node '{measure}' in schematic '{schematic_name}'; \
                     available: {}",
                    bounded_names(
                        &run_summary
                            .node_voltages()
                            .iter()
                            .map(|(node, _)| node.clone())
                            .collect::<Vec<_>>()
                    )
                ));
            }
        };
        let error = voltage - target;
        // Only the post-minimization re-run passes `persist_run=true`;
        // minimization evaluations return no run id here. A persisted
        // run that produced no id is a persistence failure, exactly as
        // in `experiment_corners_command`.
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
    // `initial` is the normalized unit-box vector built by the parser;
    // the library minimizes over it unchanged.
    let result = icstudio_experiment::minimize(
        objective,
        initial,
        icstudio_experiment::OptimizeOptions {
            max_iterations,
            tolerance,
            // `step_scale` stays at the library default; see the command
            // docs above.
            step_scale: defaults.step_scale,
        },
    );
    // A failed run reports a `NaN` objective and still exits 0 (see the
    // command docs): the structured JSON carries the outcome.
    //
    // With `--persist`, re-run the identical operating point once with
    // the best (already normalized, so denormalizing inside the measure
    // reproduces the best absolute parameters) vector and persistence
    // on — the corners/montecarlo measure-first pattern: the
    // evaluations above never persisted, and only this successful
    // finite-objective re-run stores a run. A null objective stores
    // nothing and reports `persistedRun` null with no `persistError`.
    // A re-run failure after a finite objective still succeeds (see the
    // command docs for why): `persistedRun` null plus a `persistError`
    // naming the failure, with the objective and best parameters still
    // reported.
    let persisted = if persist {
        if result.objective.is_finite() {
            match measure_candidate(&result.parameters, true) {
                Ok((_, Some(run_id))) => Some(ExperimentPersistedOutcome {
                    run_id: Some(run_id),
                    persist_error: None,
                }),
                Ok((_, None)) => Some(ExperimentPersistedOutcome {
                    run_id: None,
                    persist_error: Some("simulation produced no persisted run".to_string()),
                }),
                Err(error) => Some(ExperimentPersistedOutcome {
                    run_id: None,
                    persist_error: Some(error),
                }),
            }
        } else {
            Some(ExperimentPersistedOutcome {
                run_id: None,
                persist_error: None,
            })
        }
    } else {
        None
    };
    writeln!(
        out,
        "{}",
        experiment_optimize_json(
            &schematic_name,
            &measure,
            target,
            &result,
            &actual_bounds,
            persisted.as_ref()
        )
    )?;
    // Record exactly one history line after the normal output (including
    // the null-objective structured result above); see
    // `record_experiment_history`.
    let objective_json = if result.objective.is_finite() {
        json_number(result.objective)
    } else {
        "null".to_string()
    };
    record_experiment_history(
        &path,
        "optimize",
        &schematic_name,
        &measure,
        setup,
        &format!(
            "{{\"objective\":{objective_json},\"iterations\":{},\"converged\":{}}}",
            result.iterations, result.converged
        ),
        &descriptor,
        err,
    );
    Ok(())
}

/// The parsed `--param` specs of `experiment optimize`: the normalized
/// unit-box vector the minimizer runs over, plus each parameter's actual
/// `(low, high)` bounds for denormalizing candidates and the best values.
struct ExperimentOptimizeParameters {
    normalized: icstudio_experiment::Parameters,
    actual_bounds: std::collections::BTreeMap<String, (f64, f64)>,
}

/// Parses the `--param PARAM=LOW:HIGH[:START]` specs of `experiment optimize`.
///
/// Each spec is exactly `PARAM=LOW:HIGH` or `PARAM=LOW:HIGH:START`: the
/// parameter name before the first `=` must be non-empty, and the bounds
/// and the optional start are finite `f64`s. `START` defaults to the
/// midpoint of the bounds. Every parse failure is a usage error echoing
/// the offending spec. A parameter may be optimized only once: a duplicate
/// parameter is a usage error naming the parameter and the spec, because
/// two boxes for one parameter would make the search ambiguous to the
/// caller. The collected vector is built through
/// [`icstudio_experiment::Parameters::new`], so `low < high` and finiteness
/// are enforced by [`icstudio_experiment::Parameters::validate`] and its
/// error is surfaced; the per-spec `low < high` check below only runs
/// first so that the usage error can echo the offending spec alongside the
/// validator's wording.
///
/// The returned [`icstudio_experiment::Parameters`] is in the normalized
/// unit-box coordinates the CLI minimizes over (see
/// [`experiment_optimize_command`]): each value is
/// `(start - low) / (high - low)` and each bound is `(0.0, 1.0)`. The
/// `actual_bounds` field carries the actual `(low, high)` bounds per
/// parameter, for denormalizing candidates during the run and the best
/// values for the output.
fn parse_experiment_optimize_parameters(
    specs: &[String],
) -> Result<ExperimentOptimizeParameters, CliError> {
    let mut values = std::collections::BTreeMap::new();
    let mut bounds = std::collections::BTreeMap::new();
    let mut actual_bounds = std::collections::BTreeMap::new();
    for spec in specs {
        let invalid = |reason: String| {
            usage(format!(
                "invalid --param '{spec}': {reason}; expected \
                 PARAM=LOW:HIGH[:START]"
            ))
        };
        let finite_arg = |text: &str, what: &str| -> Result<f64, CliError> {
            let text = text.trim();
            text.parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or_else(|| invalid(format!("{what} must be a finite number")))
        };
        let Some((parameter, range_text)) = spec.split_once('=') else {
            return Err(invalid("missing '='".to_string()));
        };
        if parameter.is_empty() {
            return Err(invalid("parameter name is empty".to_string()));
        }
        let parts: Vec<&str> = range_text.split(':').collect();
        if parts.len() != 2 && parts.len() != 3 {
            return Err(invalid(format!(
                "expected LOW:HIGH or LOW:HIGH:START, found {} part(s)",
                parts.len()
            )));
        }
        let low = finite_arg(parts[0], "low bound")?;
        let high = finite_arg(parts[1], "high bound")?;
        if low >= high {
            return Err(invalid(format!(
                "bounds for {parameter:?} must satisfy low < high, got ({low}, {high})"
            )));
        }
        let start = match parts.get(2) {
            Some(text) => finite_arg(text, "start value")?,
            // The documented default start: the midpoint of the bounds
            // (halved before summing so huge finite bounds cannot overflow).
            None => low / 2.0 + high / 2.0,
        };
        if values.contains_key(parameter) {
            return Err(usage(format!(
                "duplicate --param '{parameter}' in '{spec}'; \
                 each parameter may be optimized only once"
            )));
        }
        // Normalize the start into the unit box; `minimize` clamps it back
        // into [0, 1] before evaluating, as it clamped the absolute start
        // into its bounds before this change.
        let normalized_start = (start - low) / (high - low);
        values.insert(parameter.to_string(), normalized_start);
        bounds.insert(parameter.to_string(), (0.0, 1.0));
        actual_bounds.insert(parameter.to_string(), (low, high));
    }
    let normalized = icstudio_experiment::Parameters::new(values, bounds).map_err(|error| {
        usage(format!(
            "invalid --param specs for experiment optimize: {error}"
        ))
    })?;
    Ok(ExperimentOptimizeParameters {
        normalized,
        actual_bounds,
    })
}

/// The one bounded JSON line printed by `experiment optimize` (see
/// [`experiment_optimize_command`] for the documented shape). The result's
/// parameters are the minimizer's normalized unit-box coordinates;
/// `actual_bounds` denormalizes them back to absolute base units for the
/// output. `persisted`, when present, is appended after `historyLength`.
fn experiment_optimize_json(
    schematic_name: &str,
    measure: &str,
    target: f64,
    result: &icstudio_experiment::OptimizeResult,
    actual_bounds: &std::collections::BTreeMap<String, (f64, f64)>,
    persisted: Option<&ExperimentPersistedOutcome>,
) -> String {
    let parameters = result
        .parameters
        .values
        .iter()
        .map(|(name, u)| {
            let (low, high) = actual_bounds[name];
            let actual = low + u * (high - low);
            format!("{}:{}", json_string(name), json_number(actual))
        })
        .collect::<Vec<_>>()
        .join(",");
    // A `NaN` objective (the objective errored before any value was
    // accepted) has no JSON number spelling, so it prints as `null`, the
    // same structured-partial convention as the other experiment commands.
    let objective = if result.objective.is_finite() {
        json_number(result.objective)
    } else {
        "null".to_string()
    };
    let history = result
        .history
        .iter()
        .take(MAX_EXPERIMENT_OPTIMIZE_HISTORY)
        .map(|value| {
            if value.is_finite() {
                json_number(*value)
            } else {
                "null".to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(",");
    // Absent entirely (empty string) when `--persist` was not given,
    // keeping the legacy output byte-identical.
    let persisted = experiment_persisted_run_json(persisted);
    format!(
        "{{\"schematic\":{},\"measure\":{},\"target\":{},\"parameters\":{{{parameters}}},\"objective\":{objective},\"iterations\":{},\"converged\":{},\"history\":[{history}],\"historyLength\":{}{persisted}}}",
        json_string(schematic_name),
        json_string(measure),
        json_number(target),
        result.iterations,
        result.converged,
        result.history.len()
    )
}

/// `experiment sensitivity --path PATH --schematic NAME --measure NODE --param PARAM [--param ...] [--step-scale F64] [--persist]`.
///
/// Computes the relative sensitivity `d(output)/d(param) * param / output`
/// of the operating-point voltage of `--measure NODE` with respect to each
/// requested schematic parameter, at the parameters' declared nominal
/// values, using [`icstudio_experiment::optimize::sensitivity`] for the
/// normalization. The gradient of the measure with respect to each
/// parameter is a CENTRAL finite difference
/// `(f(x+h) - f(x-h)) / (2h)`, where each evaluation takes an in-memory
/// copy of the stored schematic with that one parameter overridden,
/// flattens it over the project schematics, runs it at an operating
/// point with the same netlist entry point as `experiment corners`
/// ([`icstudio_spice::run_netlist_simulation_with_solver`]) at Moderate
/// accuracy with the dense solver, and reads the measure node's voltage
/// from the run summary. The nominal output `f(x)` is measured the same
/// way, with no overrides. The stored schematic is never modified. One
/// history line is appended after a successful output (see
/// `record_experiment_history`); history recording is unchanged by
/// `--persist` (it still records only the experiment summary, never the
/// persisted run id).
///
/// `--persist` (default off, the legacy behaviour byte-for-byte: no
/// result stored and no extra output key) persists ONLY the nominal run:
/// the nominal and perturbed evaluations above never persist, and only
/// after every gradient has been computed successfully is the identical
/// nominal operating point re-run once (no overrides, the stored
/// schematic itself) through that same netlist entry point with
/// `persist=true`, capturing `persisted_run()` — the measure-first
/// pattern of `experiment corners`, reduced to the one nominal point.
/// Run identity is the verified `icstudio-spice` one (see
/// `experiment corners`); a nominal/perturbed failure still fails the
/// whole command before any persisted re-run, so nothing is stored in
/// that case. When given, the output gains `"persistedRun":runId|null`
/// after `sensitivities` (the last legacy key). A persisted re-run
/// failure after a successful nominal and gradients instead succeeds
/// with `"persistedRun":null` plus a `"persistError"` string naming the
/// failure — the documented choice for this command: the sensitivities
/// are the result, and discarding them for a storage failure would lose
/// the answer (the optimization result is deliberately unlike the
/// per-corner semantics of `experiment corners`, where each corner is
/// only its own slot). A saved `sensitivity` spec with
/// `"persist":true` synthesizes this flag through
/// `experiment_setup_argv` (see there).
///
/// `--param` is repeatable and required at least once; a duplicate
/// parameter is a usage error naming it, because reporting one parameter
/// twice would make the output ambiguous to the caller. Every requested
/// parameter must be declared on the stored schematic: an undeclared
/// parameter is a usage-style error naming the parameter and the
/// declared ones, reported before any simulation, mirroring
/// `experiment corners`.
///
/// Nominal values are the declared parameter strings parsed as SPICE
/// literals with [`icstudio_spice::parse_spice_value`] (so `"1k"` is
/// 1000.0); a declared value that does not parse is a named error naming
/// the parameter and its string, reported before any simulation. The
/// perturbation follows the library finite-difference convention in
/// `icstudio_experiment::optimize`:
/// `h = step_scale * 1e-6 * (1 + |x|)`, with `--step-scale` an optional
/// positive finite flag (default 1.0; anything else is a usage error).
/// Perturbed values are formatted with `{}` Display and passed verbatim
/// as override strings, with no suffix scaling, mirroring the other
/// experiment commands.
///
/// There are no bounds in this command: declared values are perturbed
/// freely and may go negative (for example a resistor nominal of 0
/// perturbed below zero). A negative resistance or similar may make a
/// perturbed simulation fail; like every evaluation failure here (a
/// missing or non-finite measure node at the nominal point or at a
/// perturbed point, a non-finite perturbed value, or a non-finite
/// gradient), it fails the WHOLE command with a named error and exit
/// status 1. There are deliberately no partial sensitivities: unlike
/// `experiment corners`/`experiment montecarlo`, automation must not
/// mistake a subset of the requested parameters for the full answer.
///
/// Prints one bounded JSON line:
/// `{"schematic":NAME,"measure":NODE,"nominal":OUTPUT,"stepScale":F64,"sensitivities":[{"parameter":PARAM,"value":number|null,"gradient":number,"nominal":number,"nonFinite":bool}...][,"persistedRun":runId|null[,"persistError":string]]}`
/// where the top-level `nominal` is the nominal output `f(x)`, each
/// entry's `nominal` is that parameter's nominal value `x`, `gradient`
/// is the central-difference `d(output)/d(param)` at `x`, and `value`
/// is the relative sensitivity `gradient * x / nominal output` from
/// [`icstudio_experiment::optimize::sensitivity`]. Entries are in the
/// library's sorted parameter order (not `--param` order).
///
/// Non-finite sensitivities use exactly one representation: the library
/// does not special-case a zero nominal output, so IEEE division yields
/// an infinity or `NaN` there (and `0 * x / 0` is `NaN` in general).
/// JSON has no spelling for those, so a non-finite `value` is emitted
/// as `null` with `"nonFinite":true`; a finite `value` is emitted as a
/// number with `"nonFinite":false`. The `nonFinite` member is always
/// present, so consumers never have to guess which case they are in,
/// and no invalid JSON number (`inf`/`NaN`) is ever printed.
fn experiment_sensitivity_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    setup: Option<&str>,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment sensitivity requires --path"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("experiment sensitivity requires --schematic"))?;
    let measure = take_option(args, "--measure")?
        .ok_or_else(|| usage("experiment sensitivity requires --measure"))?;
    let step_scale_text = take_option(args, "--step-scale")?;
    let param_names = take_all_options(args, "--param")?;
    let persist = take_flag(args, "--persist");
    require_empty(args)?;
    if schematic_name.is_empty() {
        return Err(usage(
            "experiment sensitivity requires a non-empty --schematic value",
        ));
    }
    if measure.is_empty() {
        return Err(usage(
            "experiment sensitivity requires a non-empty --measure value",
        ));
    }
    let step_scale = match &step_scale_text {
        Some(text) => {
            let value: f64 = text.parse().map_err(|_| {
                usage(format!(
                    "experiment sensitivity --step-scale requires a positive finite number, \
                     found '{text}'"
                ))
            })?;
            if !value.is_finite() || value <= 0.0 {
                return Err(usage(format!(
                    "experiment sensitivity --step-scale requires a positive finite number, \
                     found '{text}'"
                )));
            }
            value
        }
        None => 1.0,
    };
    if param_names.is_empty() {
        return Err(usage(
            "experiment sensitivity requires at least one --param PARAM",
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(param_names.len());
    for parameter in &param_names {
        if parameter.is_empty() {
            return Err(usage(
                "experiment sensitivity requires a non-empty --param value",
            ));
        }
        if seen.contains(&parameter.as_str()) {
            return Err(usage(format!(
                "duplicate --param '{parameter}'; \
                 each parameter may be measured only once"
            )));
        }
        seen.push(parameter.as_str());
    }
    // The existing named error for a missing schematic, before the
    // declared-parameter check and any simulation.
    let stored = open_stored_schematic(&path, &schematic_name)?;
    let declared: Vec<String> = stored.parameters().keys().cloned().collect();
    for parameter in &param_names {
        if !stored.parameters().contains_key(parameter) {
            return Err(usage(format!(
                "experiment sensitivity --param '{parameter}' is not declared on schematic \
                 '{schematic_name}'; declared parameters: {}",
                bounded_names(&declared)
            )));
        }
    }
    // Nominal values: the declared strings, parsed as SPICE literals so
    // suffixes such as `1k` scale correctly. An unparseable declared
    // value is a named error before any simulation, because there is
    // no nominal point to perturb around without silently inventing one.
    let mut nominal_parameters: std::collections::BTreeMap<String, f64> =
        std::collections::BTreeMap::new();
    for parameter in &param_names {
        let declared_text = &stored.parameters()[parameter];
        let value = icstudio_spice::parse_spice_value(declared_text).map_err(|error| {
            CliError::Failure(format!(
                "experiment sensitivity: declared parameter '{parameter}' on schematic \
                 '{schematic_name}' has unparseable nominal value '{declared_text}': {error}"
            ))
        })?;
        nominal_parameters.insert(parameter.clone(), value);
    }
    // Canonical descriptor for the history `inputHash`: the measured
    // parameters (in the map's sorted order) at their nominal values,
    // plus the step scale actually run.
    let descriptor = experiment_history_sensitivity_descriptor(
        &schematic_name,
        &measure,
        &nominal_parameters,
        step_scale,
    );
    let models = icstudio_spice::device_model_package(icstudio_spice::DEFAULT_MODEL_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown model package '{}'; expected 'open_demo_level1' or 'open_demo_bsim4'",
                icstudio_spice::DEFAULT_MODEL_PACKAGE
            ))
        })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let base_library = icstudio_spice::schematic_library(&path)?;
    // Measure one evaluation, mirroring the per-corner closure of
    // `experiment_corners_command`: the overridden copy, flattened over
    // the project library with the named schematic replaced by its
    // overridden copy, at an operating point (Moderate accuracy, dense
    // solver), with the measure node's voltage read from the run
    // summary. Alongside the voltage it returns the persisted run id
    // when this call persisted (`None` without persistence, exactly the
    // flag the caller passes). The nominal and perturbed evaluations
    // only ever call it with `persist_run=false`; the single persisted
    // re-run of the nominal point after the gradients calls it with
    // `true` (see the command docs).
    let measure_evaluation = |overrides: &std::collections::BTreeMap<String, String>,
                              persist_run: bool|
     -> Result<(f64, Option<String>), String> {
        let top = stored
            .with_overridden_parameters(overrides)
            .map_err(|error| error.to_string())?;
        let mut library = base_library.clone();
        library.insert(top.name().to_string(), top.clone());
        let flattened =
            icstudio_schematic::netlist(&top, &library).map_err(|error| error.to_string())?;
        let top_circuit = flattened
            .circuits()
            .get(flattened.top())
            .ok_or_else(|| "netlist top circuit is missing".to_string())?;
        for instance in top_circuit.instances().values() {
            if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
                continue;
            }
            if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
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
        let run_summary = icstudio_spice::run_netlist_simulation_with_solver(
            &path,
            &flattened,
            &schematic_name,
            &models,
            &icstudio_spice::Analysis::Op,
            icstudio_spice::AccuracyMode::Moderate,
            persist_run,
            icstudio_spice::SolverKind::Dense,
            false,
        )
        .map_err(|error| error.message().to_string())?;
        let voltage = match run_summary
            .node_voltages()
            .iter()
            .find(|(node, _)| node == &measure)
        {
            Some((_, voltage)) if voltage.is_finite() => *voltage,
            Some((_, voltage)) => {
                return Err(format!(
                    "node '{measure}' produced a non-finite voltage {voltage} in schematic \
                         '{schematic_name}'"
                ));
            }
            None => {
                return Err(format!(
                    "unknown measure node '{measure}' in schematic '{schematic_name}'; \
                         available: {}",
                    bounded_names(
                        &run_summary
                            .node_voltages()
                            .iter()
                            .map(|(node, _)| node.clone())
                            .collect::<Vec<_>>()
                    )
                ));
            }
        };
        // Only the post-gradient nominal re-run passes
        // `persist_run=true`; the nominal and perturbed evaluations
        // return no run id here. A persisted run that produced no
        // id is a persistence failure, exactly as in
        // `experiment_corners_command`.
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
    // non-finite there, the whole command fails named before any
    // perturbed evaluation is attempted.
    let nominal_output = measure_evaluation(&std::collections::BTreeMap::new(), false)
        .map(|(value, _)| value)
        .map_err(|error| {
            CliError::Failure(format!(
                "experiment sensitivity: nominal evaluation failed for schematic \
             '{schematic_name}' measuring '{measure}': {error}"
            ))
        })?;
    // Central-difference gradient per parameter, in the BTreeMap's
    // sorted order. Any perturbed failure aborts the whole command (see
    // the command docs): no partial sensitivities are ever printed.
    let mut gradient: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
    for (parameter, &nominal) in &nominal_parameters {
        let h = step_scale * 1e-6 * (1.0 + nominal.abs());
        if !h.is_finite() || h <= 0.0 {
            return Err(CliError::Failure(format!(
                "experiment sensitivity: perturbation step for parameter '{parameter}' \
                 at nominal {nominal} with --step-scale {step_scale} is not a positive \
                 finite number (h = {h})"
            )));
        }
        let mut perturbed_values = Vec::with_capacity(2);
        for perturbed in [nominal + h, nominal - h] {
            if !perturbed.is_finite() {
                return Err(CliError::Failure(format!(
                    "experiment sensitivity: perturbed value {perturbed} for parameter \
                     '{parameter}' at nominal {nominal} (h = {h}) is not finite"
                )));
            }
            let overrides =
                std::collections::BTreeMap::from([(parameter.clone(), format!("{perturbed}"))]);
            let value = measure_evaluation(&overrides, false)
                .map(|(value, _)| value)
                .map_err(|error| {
                    CliError::Failure(format!(
                        "experiment sensitivity: perturbed evaluation failed for parameter \
                     '{parameter}' at {perturbed} (nominal {nominal}, h = {h}) measuring \
                     '{measure}' in schematic '{schematic_name}': {error}"
                    ))
                })?;
            perturbed_values.push(value);
        }
        let component = (perturbed_values[0] - perturbed_values[1]) / (2.0 * h);
        if !component.is_finite() {
            return Err(CliError::Failure(format!(
                "experiment sensitivity: gradient for parameter '{parameter}' at nominal \
                 {nominal} measuring '{measure}' in schematic '{schematic_name}' is \
                 non-finite ({component})"
            )));
        }
        gradient.insert(parameter.clone(), component);
    }
    let sensitivities =
        icstudio_experiment::optimize::sensitivity(&gradient, &nominal_parameters, nominal_output);
    // With `--persist`, re-run only the nominal operating point once,
    // persisted (empty overrides: the stored schematic itself, exactly
    // the nominal probe above), now that every gradient succeeded —
    // the perturbed evaluations never persist. A failure of this
    // re-run after a successful nominal and gradients still succeeds
    // (see the command docs for why): `persistedRun` null plus a
    // `persistError` naming the failure, with the sensitivities still
    // reported. Without the flag nothing is stored and no key appears.
    let persisted = if persist {
        match measure_evaluation(&std::collections::BTreeMap::new(), true) {
            Ok((_, Some(run_id))) => Some(ExperimentPersistedOutcome {
                run_id: Some(run_id),
                persist_error: None,
            }),
            Ok((_, None)) => Some(ExperimentPersistedOutcome {
                run_id: None,
                persist_error: Some("simulation produced no persisted run".to_string()),
            }),
            Err(error) => Some(ExperimentPersistedOutcome {
                run_id: None,
                persist_error: Some(error),
            }),
        }
    } else {
        None
    };
    writeln!(
        out,
        "{}",
        experiment_sensitivity_json(
            &schematic_name,
            &measure,
            nominal_output,
            step_scale,
            &nominal_parameters,
            &gradient,
            &sensitivities,
            persisted.as_ref(),
        )
    )?;
    // Record exactly one history line after the normal output. Unlike the
    // other four arms, sensitivity has no structured-partial success: an
    // evaluation failure above exits 1 before anything is printed, and
    // (like every usage/validation failure) records nothing. See
    // `record_experiment_history`.
    record_experiment_history(
        &path,
        "sensitivity",
        &schematic_name,
        &measure,
        setup,
        &format!("{{\"nominal\":{}}}", json_number(nominal_output)),
        &descriptor,
        err,
    );
    Ok(())
}

/// The one bounded JSON line printed by `experiment sensitivity` (see
/// [`experiment_sensitivity_command`] for the documented shape and the
/// non-finite representation). `sensitivities` iterates in the library's
/// sorted parameter order; every name it reports also appears in
/// `nominal_parameters` and `gradient` by construction. `persisted`, when
/// present, is appended after `sensitivities`.
#[allow(clippy::too_many_arguments)]
fn experiment_sensitivity_json(
    schematic_name: &str,
    measure: &str,
    nominal_output: f64,
    step_scale: f64,
    nominal_parameters: &std::collections::BTreeMap<String, f64>,
    gradient: &std::collections::BTreeMap<String, f64>,
    sensitivities: &std::collections::BTreeMap<String, f64>,
    persisted: Option<&ExperimentPersistedOutcome>,
) -> String {
    let entries = sensitivities
        .iter()
        .map(|(parameter, value)| {
            // A non-finite sensitivity (a zero nominal output divides by
            // zero in the library) has no JSON number spelling: emit
            // `null` with `"nonFinite":true` instead of ever printing
            // `inf`/`NaN`. Finite entries carry `"nonFinite":false`.
            let (value_json, non_finite) = if value.is_finite() {
                (json_number(*value), false)
            } else {
                ("null".to_string(), true)
            };
            format!(
                "{{\"parameter\":{},\"value\":{value_json},\"gradient\":{},\"nominal\":{},\"nonFinite\":{non_finite}}}",
                json_string(parameter),
                json_number(gradient[parameter]),
                json_number(nominal_parameters[parameter])
            )
        })
        .collect::<Vec<_>>();
    // Absent entirely (empty string) when `--persist` was not given,
    // keeping the legacy output byte-identical.
    let persisted = experiment_persisted_run_json(persisted);
    format!(
        "{{\"schematic\":{},\"measure\":{},\"nominal\":{},\"stepScale\":{},\"sensitivities\":[{}]{persisted}}}",
        json_string(schematic_name),
        json_string(measure),
        json_number(nominal_output),
        json_number(step_scale),
        entries.join(",")
    )
}

/// Maximum bytes of a saved experiment setup: the `--spec` file at save
/// time is capped here in the CLI, and the shared store applies the same
/// bound to the canonical stored document and to the stored file at read
/// time. Specs are small by construction (the one-shot experiment commands
/// are themselves bounded), so 64 KiB is generous headroom, not a tight
/// bound.
const MAX_EXPERIMENT_SETUP_BYTES: usize = icstudio_project::MAX_EXPERIMENT_SETUP_BYTES;

/// Saved experiment setups: `experiment save|list|show|delete|run`.
///
/// Storage is the shared [`ExperimentStore`] in `icstudio-project` (the
/// same store the MCP `experiment.save|list|show|delete|run` tools use):
/// each setup lives at `<project>/.icstudio/experiments/<name>.json`,
/// names are validated exactly as the technology store validates them,
/// saves are create-only, and publishing is temp-file-plus-sync-plus-rename.
/// The stored document is `{"kind":KIND,"spec":{...}}` with `spec` using
/// the MCP tool argument names per kind; save-time validation is the
/// store's shallow [`experiment_validate_spec`], the stored bytes are its
/// canonical re-emission (sorted keys, exact number text), and corrupt
/// stored files fail the whole `list`/`show`/`run` command with a named
/// `invalid experiment '<name>': ...` error. See `ExperimentStore` in
/// `icstudio-project` for the full contract; this module keeps only the
/// CLI-specific pieces: reading the `--spec` file, the usage-shaped
/// unknown-kind error, and the argv synthesis that re-runs a saved setup
/// through the one-shot arms.
fn experiment_unknown_kind(kind: &str) -> CliError {
    usage(format!(
        "unknown experiment kind '{kind}'; expected 'corners', 'montecarlo', \
         'optimize', 'sensitivity', or 'yield'"
    ))
}

/// `experiment save --path PATH --name NAME --kind KIND --spec FILE`:
/// reads the spec JSON file, shallow-validates it for `KIND` (see the
/// saved-setup docs), stores the canonical document create-only, and
/// prints `{"name":NAME,"kind":KIND}`. Nothing is stored on any error
/// path (an unreadable or oversized spec file, malformed JSON, an
/// unknown kind, a shallow-validation failure, or a refused clobber).
fn experiment_save_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment save requires --path"))?;
    let name =
        take_option(args, "--name")?.ok_or_else(|| usage("experiment save requires --name"))?;
    let kind =
        take_option(args, "--kind")?.ok_or_else(|| usage("experiment save requires --kind"))?;
    let spec_display =
        take_option(args, "--spec")?.ok_or_else(|| usage("experiment save requires --spec"))?;
    require_empty(args)?;
    let checked = ExperimentStore::checked_name(&name)?;
    if !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str()) {
        return Err(experiment_unknown_kind(&kind));
    }
    let spec_file = resolve_input_path(root, &path, &spec_display);
    let bytes = std::fs::read(&spec_file).map_err(|error| {
        CliError::Failure(format!(
            "cannot read experiment spec '{spec_display}': {error}"
        ))
    })?;
    if bytes.len() > MAX_EXPERIMENT_SETUP_BYTES {
        return Err(CliError::Failure(format!(
            "experiment spec '{spec_display}' exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes (got {} bytes)",
            bytes.len()
        )));
    }
    let text = String::from_utf8(bytes).map_err(|error| {
        CliError::Failure(format!(
            "invalid experiment spec '{spec_display}': not valid UTF-8: {error}"
        ))
    })?;
    let spec = icstudio_platform::json::parse(&text).map_err(|error| {
        CliError::Failure(format!("invalid experiment spec '{spec_display}': {error}"))
    })?;
    // Pre-validate here so the failure names the spec file; the store
    // re-validates identically before publishing the canonical document.
    experiment_validate_spec(&kind, &spec).map_err(|reason| {
        CliError::Failure(format!(
            "invalid experiment spec '{spec_display}' for kind '{kind}': {reason}"
        ))
    })?;
    ExperimentStore::save_new(&path, &checked, &kind, &spec)?;
    writeln!(
        out,
        "{{\"name\":{},\"kind\":{}}}",
        json_string(&checked),
        json_string(&kind)
    )?;
    Ok(())
}

/// `experiment list --path PATH`: `{"experiments":[{"name":..,"kind":..}...]}`
/// sorted by name (kind read from each stored file). A corrupt stored file
/// fails the whole command with a named error (see the saved-setup docs);
/// a missing experiments directory lists empty.
fn experiment_list_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment list requires --path"))?;
    require_empty(args)?;
    let listed: Vec<String> = ExperimentStore::list(&path)?
        .iter()
        .map(|stored| {
            format!(
                "{{\"name\":{},\"kind\":{}}}",
                json_string(&stored.name),
                json_string(&stored.kind)
            )
        })
        .collect();
    writeln!(out, "{{\"experiments\":[{}]}}", listed.join(","))?;
    Ok(())
}

/// `experiment show --path PATH --name NAME`: prints the stored document
/// JSON (the canonical re-emission). The stored file is size-capped and
/// shallow-validated exactly as for `run` (see the saved-setup docs).
fn experiment_show_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment show requires --path"))?;
    let name =
        take_option(args, "--name")?.ok_or_else(|| usage("experiment show requires --name"))?;
    require_empty(args)?;
    let checked = ExperimentStore::checked_name(&name)?;
    let stored = ExperimentStore::open(&path, &checked)?;
    writeln!(out, "{}", experiment_canonical_json(&stored.document))?;
    Ok(())
}

/// `experiment delete --path PATH --name NAME`: removes the stored setup
/// and prints `{"name":NAME,"deleted":true}`; a missing setup is the named
/// error `unknown experiment '<name>'`.
fn experiment_delete_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment delete requires --path"))?;
    let name =
        take_option(args, "--name")?.ok_or_else(|| usage("experiment delete requires --name"))?;
    require_empty(args)?;
    let checked = ExperimentStore::delete(&path, &name)?;
    writeln!(
        out,
        "{{\"name\":{},\"deleted\":true}}",
        json_string(&checked)
    )?;
    Ok(())
}

fn experiment_push_arg(argv: &mut Vec<String>, flag: &str, value: String) {
    argv.push(flag.to_string());
    argv.push(value);
}

/// One montecarlo/yield variation entry as a `--variation` argv value:
/// `PARAM=uniform(LOW,HIGH)` or `PARAM=normal(MEAN,STDDEV)`, numbers in
/// their exact stored source text (full precision, no rounding).
fn experiment_variation_arg(entry: &JsonValue) -> Result<String, String> {
    let parameter = experiment_string_value(
        experiment_required(entry, "parameter", "variations[].parameter")?,
        "variations[].parameter",
    )?;
    if let Some(uniform) = entry.get("uniform") {
        let low = experiment_number_value(
            experiment_required(uniform, "low", "uniform.low")?,
            "uniform.low",
        )?;
        let high = experiment_number_value(
            experiment_required(uniform, "high", "uniform.high")?,
            "uniform.high",
        )?;
        Ok(format!("{parameter}=uniform({low},{high})"))
    } else if let Some(normal) = entry.get("normal") {
        let mean = experiment_number_value(
            experiment_required(normal, "mean", "normal.mean")?,
            "normal.mean",
        )?;
        let stddev = experiment_number_value(
            experiment_required(normal, "stddev", "normal.stddev")?,
            "normal.stddev",
        )?;
        Ok(format!("{parameter}=normal({mean},{stddev})"))
    } else {
        Err("'variations[]' must contain exactly one of 'uniform' or 'normal'".to_string())
    }
}

/// Converts a validated stored spec into the argv of the corresponding
/// one-shot `experiment` arm (without the subcommand; the arm consumes
/// `--path` and the rest), preserving semantics exactly: numbers keep
/// their stored source text (full precision), integer fields are
/// canonicalized through `u64`, variations are rebuilt in the
/// `--variation PARAM=normal(MU,SIGMA)|uniform(LO,HI)` grammar, optimize
/// parameters become `--param NAME=LOW:HIGH[:START]`, sensitivity
/// parameters become repeated `--param`, and a yield spec becomes
/// `--spec LOW:HIGH`. A spec of any kind with `"persist":true`
/// synthesizes `--persist` (so a saved run reports its persisted
/// run(s) and stores runs exactly as the direct `--persist` arm does);
/// `false` or absent synthesizes no flag and the output is
/// byte-identical to a direct run without the flag. A wrong-typed
/// `persist` is refused by name here too (`'persist' must be a
/// boolean`, mirroring the store validator): the store's shallow
/// validation already refuses it at save and at read, and
/// `experiment run` opens (validates) the stored setup before
/// synthesis, so this is the same named refusal if a spec ever reaches
/// synthesis unvalidated.
fn experiment_setup_argv(
    project: &Path,
    name: &str,
    stored: &StoredExperiment,
) -> Result<Vec<String>, CliError> {
    let invalid = |reason: String| {
        CliError::Failure(format!(
            "invalid experiment '{name}': invalid spec for kind '{}': {reason}",
            stored.kind
        ))
    };
    let spec = &stored.spec;
    // Canonicalize so the synthesized `--path` stays absolute when the
    // one-shot arm resolves it under `--project-root` again (a relative
    // resolved path would otherwise be prefixed twice). The setup was
    // just read from this directory, so canonicalization succeeds; the
    // unresolved path is the fallback.
    let project_text = std::fs::canonicalize(project)
        .unwrap_or_else(|_| project.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut argv = vec!["--path".to_string(), project_text];
    let schematic = || {
        experiment_spec_string(spec, "schematic")
            .map(str::to_string)
            .map_err(invalid)
    };
    let measure = || {
        experiment_spec_string(spec, "measure")
            .map(str::to_string)
            .map_err(invalid)
    };
    match stored.kind.as_str() {
        "corners" => {
            let parameter = experiment_spec_string(spec, "param")
                .map(str::to_string)
                .map_err(invalid)?;
            let values = experiment_spec_array(spec, "values").map_err(invalid)?;
            let mut texts = Vec::with_capacity(values.len());
            for (index, value) in values.iter().enumerate() {
                let text =
                    experiment_string_value(value, &format!("values[{index}]")).map_err(invalid)?;
                if text.contains(',') {
                    return Err(invalid(format!(
                        "'values[{index}]' must not contain ','; corner values are joined with ',' for --values"
                    )));
                }
                texts.push(text.to_string());
            }
            experiment_push_arg(&mut argv, "--schematic", schematic()?);
            experiment_push_arg(&mut argv, "--param", parameter);
            experiment_push_arg(&mut argv, "--values", texts.join(","));
            experiment_push_arg(&mut argv, "--measure", measure()?);
            if experiment_optional_bool(spec, "persist").map_err(invalid)? == Some(true) {
                argv.push("--persist".to_string());
            }
        }
        "montecarlo" | "yield" => {
            let seed = experiment_spec_integer(spec, "seed").map_err(invalid)?;
            let samples = experiment_spec_integer(spec, "samples").map_err(invalid)?;
            let variations = experiment_spec_array(spec, "variations").map_err(invalid)?;
            let mut variation_args = Vec::with_capacity(variations.len());
            for entry in variations {
                variation_args.push(experiment_variation_arg(entry).map_err(invalid)?);
            }
            experiment_push_arg(&mut argv, "--schematic", schematic()?);
            experiment_push_arg(&mut argv, "--measure", measure()?);
            experiment_push_arg(&mut argv, "--seed", seed.to_string());
            experiment_push_arg(&mut argv, "--samples", samples.to_string());
            for variation in variation_args {
                experiment_push_arg(&mut argv, "--variation", variation);
            }
            let persist = experiment_optional_bool(spec, "persist").map_err(invalid)?;
            if stored.kind == "yield" {
                let yield_spec = experiment_required(spec, "spec", "spec").map_err(invalid)?;
                let low = experiment_number_value(
                    experiment_required(yield_spec, "low", "spec.low").map_err(invalid)?,
                    "spec.low",
                )
                .map_err(invalid)?;
                let high = experiment_number_value(
                    experiment_required(yield_spec, "high", "spec.high").map_err(invalid)?,
                    "spec.high",
                )
                .map_err(invalid)?;
                experiment_push_arg(&mut argv, "--spec", format!("{low}:{high}"));
            }
            if persist == Some(true) {
                argv.push("--persist".to_string());
            }
        }
        "optimize" => {
            let target = experiment_spec_number(spec, "target")
                .map(str::to_string)
                .map_err(invalid)?;
            let parameters = experiment_spec_array(spec, "parameters").map_err(invalid)?;
            let mut parameter_args = Vec::with_capacity(parameters.len());
            for (index, entry) in parameters.iter().enumerate() {
                let label = format!("parameters[{index}]");
                let parameter_name = experiment_string_value(
                    experiment_required(entry, "name", &format!("{label}.name"))
                        .map_err(invalid)?,
                    &format!("{label}.name"),
                )
                .map_err(invalid)?;
                let low = experiment_number_value(
                    experiment_required(entry, "low", &format!("{label}.low")).map_err(invalid)?,
                    &format!("{label}.low"),
                )
                .map_err(invalid)?;
                let high = experiment_number_value(
                    experiment_required(entry, "high", &format!("{label}.high"))
                        .map_err(invalid)?,
                    &format!("{label}.high"),
                )
                .map_err(invalid)?;
                let mut text = format!("{parameter_name}={low}:{high}");
                if let Some(start) = entry.get("start") {
                    let start = experiment_number_value(start, &format!("{label}.start"))
                        .map_err(invalid)?;
                    text.push_str(&format!(":{start}"));
                }
                parameter_args.push(text);
            }
            experiment_push_arg(&mut argv, "--schematic", schematic()?);
            experiment_push_arg(&mut argv, "--measure", measure()?);
            experiment_push_arg(&mut argv, "--target", target);
            for parameter in parameter_args {
                experiment_push_arg(&mut argv, "--param", parameter);
            }
            if let Some(max_iterations) = spec.get("maxIterations") {
                let value =
                    experiment_integer_value(max_iterations, "maxIterations").map_err(invalid)?;
                experiment_push_arg(&mut argv, "--max-iterations", value.to_string());
            }
            if let Some(tolerance) = spec.get("tolerance") {
                let value = experiment_number_value(tolerance, "tolerance").map_err(invalid)?;
                experiment_push_arg(&mut argv, "--tolerance", value.to_string());
            }
            if experiment_optional_bool(spec, "persist").map_err(invalid)? == Some(true) {
                argv.push("--persist".to_string());
            }
        }
        "sensitivity" => {
            let parameters = experiment_spec_array(spec, "parameters").map_err(invalid)?;
            let mut parameter_args = Vec::with_capacity(parameters.len());
            for (index, value) in parameters.iter().enumerate() {
                parameter_args.push(
                    experiment_string_value(value, &format!("parameters[{index}]"))
                        .map(str::to_string)
                        .map_err(invalid)?,
                );
            }
            experiment_push_arg(&mut argv, "--schematic", schematic()?);
            experiment_push_arg(&mut argv, "--measure", measure()?);
            for parameter in parameter_args {
                experiment_push_arg(&mut argv, "--param", parameter);
            }
            if let Some(step_scale) = spec.get("stepScale") {
                let value = experiment_number_value(step_scale, "stepScale").map_err(invalid)?;
                experiment_push_arg(&mut argv, "--step-scale", value.to_string());
            }
            if experiment_optional_bool(spec, "persist").map_err(invalid)? == Some(true) {
                argv.push("--persist".to_string());
            }
        }
        _ => {
            return Err(CliError::Failure(format!(
                "invalid experiment '{name}': unknown kind '{}'",
                stored.kind
            )));
        }
    }
    Ok(argv)
}

/// `experiment run --path PATH --name NAME`: loads the stored setup,
/// synthesizes the corresponding one-shot subcommand argv (see
/// `experiment_setup_argv`), and executes that arm unchanged, printing
/// its normal output. A run through this command records its history
/// entry with `setup` set to the setup's (validated) name; a direct
/// one-shot arm records `setup: null` (see `record_experiment_history`).
fn experiment_run_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment run requires --path"))?;
    let name =
        take_option(args, "--name")?.ok_or_else(|| usage("experiment run requires --name"))?;
    require_empty(args)?;
    let checked = ExperimentStore::checked_name(&name)?;
    let stored = ExperimentStore::open(&path, &checked)?;
    let mut argv = experiment_setup_argv(&path, &checked, &stored)?;
    match stored.kind.as_str() {
        "corners" => experiment_corners_command(root, &mut argv, out, err, Some(&checked)),
        "montecarlo" => experiment_montecarlo_command(root, &mut argv, out, err, Some(&checked)),
        "yield" => experiment_yield_command(root, &mut argv, out, err, Some(&checked)),
        "optimize" => experiment_optimize_command(root, &mut argv, out, err, Some(&checked)),
        "sensitivity" => experiment_sensitivity_command(root, &mut argv, out, err, Some(&checked)),
        _ => Err(CliError::Failure(format!(
            "invalid experiment '{checked}': unknown kind '{}'",
            stored.kind
        ))),
    }
}

/// The montecarlo/yield variations of one arm in the primitive form the
/// shared history descriptor builders in `icstudio-project` consume;
/// distribution numbers keep their parsed values, so the descriptor
/// depends on the parsed values rather than the argv text.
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

/// Appends exactly one run-history line for a completed experiment arm;
/// never fails the arm's command.
///
/// # History log contract
///
/// The log is append-only JSON Lines at
/// `<project>/.icstudio/experiments/history.jsonl`. It carries no
/// wall-clock timestamps (the deterministic ethos): each line is one JSON
/// object
/// `{"seq":N,"kind":KIND,"schematic":NAME,"measure":NODE,"setup":NAME|null,"summary":{...},"inputHash":"HEX"}`
/// where `seq` starts at 1 and increases by one per appended line,
/// `setup` is the saved setup's name for `experiment run` and `null` for
/// a direct one-shot arm, `summary` copies the kind-specific outcome
/// fields from the arm's printed output JSON (corners/montecarlo:
/// `{"failed":N,"summary":{...}|null}`; optimize:
/// `{"objective":number|null,"iterations":N,"converged":bool}`;
/// sensitivity: `{"nominal":NUMBER}`; yield: `{"passing":N,"samples":N,
/// "yield":FRACTION,"failedMeasures":N}`), and `inputHash` is the
/// platform FNV-1a 64-bit hash (16 lowercase hex digits, as
/// [`icstudio_platform::evidence::fnv1a64`]) of the arm's canonical input
/// descriptor: a compact JSON object in fixed field order naming the
/// kind and every input the arm ran with (numbers in the shared
/// [`json_number`] spelling; variations in input order; optimize
/// `--param` specs sorted; sensitivity parameters in sorted order at
/// their nominal values). The log itself, its `seq` allocation, and the
/// descriptor builders live in `icstudio-project`'s
/// [`ExperimentStore`], shared with the MCP experiment tools; this
/// function only adapts one arm's summary/descriptor strings onto it.
///
/// Every arm calls this only after its normal output has been printed,
/// so every successful structured-partial completion appends exactly one
/// line — including the total-failure structured results of corners,
/// montecarlo, optimize (a null objective), and yield (zero passing).
/// Usage and validation failures before execution print nothing and
/// record nothing; sensitivity has no structured-partial success (its
/// evaluation failures exit 1 before printing) and likewise records
/// nothing on failure.
///
/// A recording failure (creating the directory, reading the existing
/// log to allocate `seq`, opening or writing the append) must not fail
/// the experiment command: the result has already been printed normally,
/// the command still exits 0, and a `warning: cannot record experiment
/// history: ...` line is written to standard error instead. This
/// function therefore takes the error writer and returns `()`.
#[allow(clippy::too_many_arguments)]
fn record_experiment_history(
    project: &Path,
    kind: &str,
    schematic: &str,
    measure: &str,
    setup: Option<&str>,
    summary_json: &str,
    descriptor: &str,
    err: &mut dyn Write,
) {
    // The summary JSON is built by this module from finite numbers (or
    // an explicit `null`), so it always parses; a parse failure here
    // would be an internal bug, surfaced on the same warning path
    // rather than failing the already-printed command.
    let summary = match icstudio_platform::json::parse(summary_json) {
        Ok(summary) => summary,
        Err(error) => {
            let _ = writeln!(err, "warning: cannot record experiment history: {error}");
            return;
        }
    };
    let record = ExperimentHistoryRecord {
        kind: kind.to_string(),
        schematic: schematic.to_string(),
        measure: measure.to_string(),
        setup: setup.map(str::to_string),
        summary,
        input_hash: experiment_history_input_hash(descriptor),
    };
    if let Err(error) = ExperimentStore::append_history(project, &record) {
        let _ = writeln!(err, "warning: cannot record experiment history: {error}");
    }
}

/// `experiment history --path PATH [--schematic NAME] [--kind KIND] [--limit N]`.
///
/// Prints one bounded JSON line
/// `{"entries":[...],"total":N,"shown":N}`: `entries` are the stored
/// history records verbatim (re-emitted from the parsed log lines in
/// their stored member order and number text, so a writer-produced log
/// round-trips byte-for-byte), in log order; `total` is the exact number
/// of records matching the filters; `shown` is the number of entries
/// actually printed.
/// `--schematic` and `--kind` filter by exact match on the record's
/// fields; an unknown `--kind` is a usage error listing the kinds.
/// `--limit N` shows only the last N matching records; N must be a
/// positive integer (a usage error otherwise) and defaults to showing
/// every matching record. A missing history file is an empty history
/// (`{"entries":[],"total":0,"shown":0}`), not an error — see
/// [`record_experiment_history`] for the log contract. Blank lines in
/// the log are ignored. Any other line that is not a valid history
/// record (unparseable JSON, a non-object, a missing/invalid `seq`, or
/// a missing/non-string `kind`/`schematic`) is corrupt: the whole
/// command fails with a named error naming the physical line number.
/// A history path that exists but cannot be read (for example it is a
/// directory) is likewise a named failure.
fn experiment_history_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment history requires --path"))?;
    let schematic_filter = take_option(args, "--schematic")?;
    let kind_filter = take_option(args, "--kind")?;
    let limit_text = take_option(args, "--limit")?;
    require_empty(args)?;
    if let Some(kind) = &kind_filter
        && !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str())
    {
        return Err(experiment_unknown_kind(kind));
    }
    let limit: Option<usize> = match &limit_text {
        Some(text) => {
            let value: usize = text.parse().map_err(|_| {
                usage(format!(
                    "experiment history --limit requires a positive integer, found '{text}'"
                ))
            })?;
            if value == 0 {
                return Err(usage(format!(
                    "experiment history --limit requires a positive integer, found '{text}'"
                )));
            }
            Some(value)
        }
        None => None,
    };
    // The store owns the log path, the missing-file rule, and every
    // corrupt-line validation (with the same named errors); this
    // command only filters and bounds what the store read.
    let records = ExperimentStore::read_history(&path)?;
    let mut matching: Vec<String> = Vec::new();
    for record in &records {
        if let Some(schematic) = &schematic_filter
            && record.get("schematic").and_then(JsonValue::as_str) != Some(schematic.as_str())
        {
            continue;
        }
        if let Some(kind) = &kind_filter
            && record.get("kind").and_then(JsonValue::as_str) != Some(kind.as_str())
        {
            continue;
        }
        matching.push(experiment_ordered_json(record));
    }
    let total = matching.len();
    let shown_entries: &[String] = match limit {
        Some(limit) if matching.len() > limit => &matching[matching.len() - limit..],
        _ => &matching,
    };
    writeln!(
        out,
        "{{\"entries\":[{}],\"total\":{total},\"shown\":{}}}",
        shown_entries.join(","),
        shown_entries.len()
    )?;
    Ok(())
}

/// The spec bounds of `experiment check`: at least one must be given
/// (see [`experiment_check_command`]).
struct ExperimentCheckBounds {
    /// Minimum recorded `yield` fraction a yield entry must reach.
    min_yield: Option<f64>,
    /// Inclusive `[LOW, HIGH]` range a corners/montecarlo summary mean
    /// or a sensitivity nominal output must lie in.
    mean_range: Option<(f64, f64)>,
    /// Maximum recorded `objective` an optimize entry must not exceed.
    max_objective: Option<f64>,
}

/// `experiment check --path PATH [--schematic NAME] [--kind KIND] [--min-yield F64] [--mean-range LOW:HIGH] [--max-objective F64]`.
///
/// Evaluates the recorded run history (read through
/// [`ExperimentStore::read_history`], exactly as `experiment history`
/// reads it) against caller-supplied spec bounds. `--schematic` and
/// `--kind` filter by exact match on the record's fields, as in
/// `experiment history`; an unknown `--kind` is a usage error listing
/// the kinds. At least one spec bound is required — giving none is a
/// usage error listing the three spec options — and each bound must be
/// finite (see [`parse_experiment_check_mean_range`] for the range
/// grammar). A missing history file is an empty history, not an error:
/// the command succeeds with every count zero. Blank lines are
/// ignored, and any other corrupt line fails the whole command with
/// the store's named line error, exactly as `experiment history`.
///
/// Per-entry evaluation, by recorded `kind` (the recorded summary
/// shapes are documented at [`record_experiment_history`]):
///
/// - `yield`: pass iff the recorded `yield` is a finite number and
///   `>= --min-yield`.
/// - `corners`/`montecarlo`: pass iff the recorded inner `summary` is
///   present with a finite `mean` and `--mean-range` is given and the
///   mean lies in `[LOW, HIGH]` inclusive. A `null` (or mean-less)
///   summary fails with the distinct reason `no successful
///   corners/samples`, so "nothing succeeded" is never confused with
///   "succeeded but out of range".
/// - `optimize`: pass iff the recorded `objective` is a finite number
///   and `<= --max-objective`.
/// - `sensitivity`: pass iff the recorded `nominal` lies in
///   `--mean-range` when given. The sensitivity `nominal` is a
///   measured output voltage, so it deliberately reuses the
///   `--mean-range` bound and its inclusive-range semantics rather
///   than having a separate option.
/// - An entry whose kind has no corresponding bound — or whose kind
///   is not one of the five recorded kinds at all — is `skipped` with
///   a reason naming the missing bound option (the missing-bound
///   check comes first, so a null-summary corners entry with no
///   `--mean-range` is skipped, not failed). A bound that applies
///   but whose recorded metric is absent, `null`, or non-finite is a
///   `fail` with a `no recorded ...` reason, never a pass.
///
/// Prints one bounded JSON line:
/// `{"total":N,"evaluated":N,"passed":N,"failed":N,"skipped":N,"entries":[{"seq":..,"kind":..,"schematic":..,"status":"pass"|"fail"|"skipped","reason":...}...]}`
/// where `total` counts every record matching the filters,
/// `evaluated` is `passed + failed`, and entries are in `seq` order.
/// Every matching entry is shown — there is deliberately no cap,
/// mirroring the `experiment history` default of showing every
/// matching record: history logs are CLI-scale (one short line per
/// completed arm), and an uncapped listing keeps
/// `entries.len() == total == evaluated + skipped` an invariant a
/// reader can check at a glance. Every entry carries a `reason`
/// string: passes name the satisfied bound, failures name the
/// violated one (or the missing measurement), and skips name the
/// bound that was not given.
///
/// Exit status: `0` when no evaluated entry fails, `1` when at least
/// one does; skipped entries never fail the command. The JSON line is
/// printed first either way (via [`CliError::Status`], so a failing
/// check writes nothing to standard error). Usage, validation, and
/// corrupt-history failures follow the existing conventions (exit 1
/// with a named error, plus the usage text for usage errors).
fn experiment_check_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("experiment check requires --path"))?;
    let schematic_filter = take_option(args, "--schematic")?;
    let kind_filter = take_option(args, "--kind")?;
    let min_yield_text = take_option(args, "--min-yield")?;
    let mean_range_text = take_option(args, "--mean-range")?;
    let max_objective_text = take_option(args, "--max-objective")?;
    require_empty(args)?;
    if let Some(kind) = &kind_filter
        && !EXPERIMENT_SETUP_KINDS.contains(&kind.as_str())
    {
        return Err(experiment_unknown_kind(kind));
    }
    if min_yield_text.is_none() && mean_range_text.is_none() && max_objective_text.is_none() {
        return Err(usage(
            "experiment check requires at least one spec bound: --min-yield F64, \
             --mean-range LOW:HIGH, or --max-objective F64",
        ));
    }
    let bounds = ExperimentCheckBounds {
        min_yield: match &min_yield_text {
            Some(text) => Some(parse_experiment_check_bound(text, "--min-yield")?),
            None => None,
        },
        mean_range: match &mean_range_text {
            Some(text) => Some(parse_experiment_check_mean_range(text)?),
            None => None,
        },
        max_objective: match &max_objective_text {
            Some(text) => Some(parse_experiment_check_bound(text, "--max-objective")?),
            None => None,
        },
    };
    // The store owns the log path, the missing-file rule, and every
    // corrupt-line validation (with the same named errors as
    // `experiment history`); this command only filters and evaluates
    // what the store read.
    let mut records = ExperimentStore::read_history(&path)?;
    // Entries are reported in `seq` order. Writer-produced logs are
    // already in that order; the stable sort only matters for a
    // hand-edited log whose lines were renumbered out of order.
    records.sort_by_key(experiment_check_seq);
    let mut entries: Vec<String> = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    for record in &records {
        if let Some(schematic) = &schematic_filter
            && record.get("schematic").and_then(JsonValue::as_str) != Some(schematic.as_str())
        {
            continue;
        }
        if let Some(kind) = &kind_filter
            && record.get("kind").and_then(JsonValue::as_str) != Some(kind.as_str())
        {
            continue;
        }
        let kind = record
            .get("kind")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let schematic = record
            .get("schematic")
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        let (status, reason) = experiment_check_entry(record, kind, &bounds);
        match status {
            "pass" => passed += 1,
            "fail" => failed += 1,
            _ => skipped += 1,
        }
        entries.push(format!(
            "{{\"seq\":{},\"kind\":{},\"schematic\":{},\"status\":{},\"reason\":{}}}",
            experiment_check_seq(record),
            json_string(kind),
            json_string(schematic),
            json_string(status),
            json_string(&reason)
        ));
    }
    let total = entries.len();
    writeln!(
        out,
        "{{\"total\":{total},\"evaluated\":{},\"passed\":{passed},\"failed\":{failed},\"skipped\":{skipped},\"entries\":[{}]}}",
        passed + failed,
        entries.join(",")
    )?;
    if failed > 0 {
        Err(CliError::Status(1))
    } else {
        Ok(())
    }
}

/// Evaluates one history `record` of the given `kind` against
/// `bounds`, returning the entry status (`"pass"`, `"fail"`, or
/// `"skipped"`) and its reason (see [`experiment_check_command`] for
/// the per-kind rules and reason wordings).
fn experiment_check_entry(
    record: &JsonValue,
    kind: &str,
    bounds: &ExperimentCheckBounds,
) -> (&'static str, String) {
    // The recorded per-kind summary object, if the record carries one
    // at all; a missing/non-object summary simply yields no metric
    // below, which is a `fail` (when a bound applies), not a crash.
    let summary = record.get("summary");
    let metric = |field: &str| experiment_check_number(summary.and_then(|value| value.get(field)));
    match kind {
        "yield" => match bounds.min_yield {
            None => (
                "skipped",
                "no --min-yield bound given for yield entries".to_string(),
            ),
            Some(min_yield) => match metric("yield") {
                Some(value) if value >= min_yield => (
                    "pass",
                    format!(
                        "yield {} >= --min-yield {}",
                        json_number(value),
                        json_number(min_yield)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "yield {} below --min-yield {}",
                        json_number(value),
                        json_number(min_yield)
                    ),
                ),
                None => ("fail", "no recorded yield".to_string()),
            },
        },
        "corners" | "montecarlo" => match bounds.mean_range {
            None => (
                "skipped",
                format!("no --mean-range bound given for {kind} entries"),
            ),
            Some((low, high)) => {
                let mean = experiment_check_number(
                    summary
                        .and_then(|value| value.get("summary"))
                        .and_then(|value| value.get("mean")),
                );
                match mean {
                    Some(mean) if (low..=high).contains(&mean) => (
                        "pass",
                        format!(
                            "mean {} within --mean-range {}:{}",
                            json_number(mean),
                            json_number(low),
                            json_number(high)
                        ),
                    ),
                    Some(mean) => (
                        "fail",
                        format!(
                            "mean {} outside --mean-range {}:{}",
                            json_number(mean),
                            json_number(low),
                            json_number(high)
                        ),
                    ),
                    // A null inner summary (no corner/sample
                    // succeeded) or a mean-less one: distinctly
                    // named, never an out-of-range verdict on a
                    // measurement that does not exist.
                    None => ("fail", "no successful corners/samples".to_string()),
                }
            }
        },
        "optimize" => match bounds.max_objective {
            None => (
                "skipped",
                "no --max-objective bound given for optimize entries".to_string(),
            ),
            Some(max_objective) => match metric("objective") {
                Some(value) if value <= max_objective => (
                    "pass",
                    format!(
                        "objective {} <= --max-objective {}",
                        json_number(value),
                        json_number(max_objective)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "objective {} above --max-objective {}",
                        json_number(value),
                        json_number(max_objective)
                    ),
                ),
                None => ("fail", "no recorded objective".to_string()),
            },
        },
        "sensitivity" => match bounds.mean_range {
            // The sensitivity `nominal` is a measured output voltage:
            // the same `--mean-range` bound and inclusive-range
            // semantics as a corners/montecarlo mean (see the command
            // docs).
            None => (
                "skipped",
                "no --mean-range bound given for sensitivity entries".to_string(),
            ),
            Some((low, high)) => match metric("nominal") {
                Some(value) if (low..=high).contains(&value) => (
                    "pass",
                    format!(
                        "nominal {} within --mean-range {}:{}",
                        json_number(value),
                        json_number(low),
                        json_number(high)
                    ),
                ),
                Some(value) => (
                    "fail",
                    format!(
                        "nominal {} outside --mean-range {}:{}",
                        json_number(value),
                        json_number(low),
                        json_number(high)
                    ),
                ),
                None => ("fail", "no recorded nominal".to_string()),
            },
        },
        other => (
            "skipped",
            format!("unknown kind '{other}'; no spec bound applies to this kind"),
        ),
    }
}

/// The finite `f64` a recorded JSON number denotes, if it is a number
/// at all and finite (JSON parse already rejects non-finite literal
/// spellings, but a parsed `1e999` is infinite).
fn experiment_check_number(value: Option<&JsonValue>) -> Option<f64> {
    value
        .and_then(JsonValue::as_f64)
        .filter(|number| number.is_finite())
}

/// The positive-integer `seq` of a validated history record (the
/// store's `read_history` has already rejected any record without
/// one, so the `0` fallback is unreachable in practice).
fn experiment_check_seq(record: &JsonValue) -> u64 {
    match record.get("seq") {
        Some(JsonValue::Number(raw)) => raw
            .parse::<u64>()
            .ok()
            .filter(|seq| *seq > 0)
            .or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|number| {
                        number.is_finite()
                            && number.fract() == 0.0
                            && *number >= 1.0
                            && *number <= u64::MAX as f64
                    })
                    .map(|number| number as u64)
            })
            .unwrap_or(0),
        _ => 0,
    }
}

/// Parses a scalar `experiment check` bound (`--min-yield` /
/// `--max-objective`): a finite `f64`, echoed in the usage error.
/// No range restriction beyond finiteness: an out-of-range bound
/// simply fails (or passes) every entry it applies to, which the
/// per-entry reasons then state plainly.
fn parse_experiment_check_bound(text: &str, option: &str) -> Result<f64, CliError> {
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| {
            usage(format!(
                "experiment check {option} requires a finite number, found '{text}'"
            ))
        })
}

/// Parses the `--mean-range LOW:HIGH` of `experiment check`.
///
/// The text must be exactly two finite `f64` bounds separated by one
/// `:`, with `low <= high`; `low == high` is allowed (an exact-value
/// range, as with `experiment yield`'s `--spec`). A missing or extra
/// `:`, an unparseable bound, a non-finite bound, and `low > high`
/// are usage errors echoing the offending text. Mirrors
/// [`parse_experiment_yield_spec`] with this option's name.
fn parse_experiment_check_mean_range(text: &str) -> Result<(f64, f64), CliError> {
    let invalid = |reason: String| {
        usage(format!(
            "invalid --mean-range '{text}': {reason}; expected LOW:HIGH"
        ))
    };
    let finite_arg = |part: &str, what: &str| -> Result<f64, CliError> {
        let part = part.trim();
        part.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .ok_or_else(|| invalid(format!("{what} must be a finite number")))
    };
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() != 2 {
        return Err(invalid(format!(
            "expected exactly one ':' separating LOW and HIGH, found {} part(s)",
            parts.len()
        )));
    }
    let low = finite_arg(parts[0], "low bound")?;
    let high = finite_arg(parts[1], "high bound")?;
    if low > high {
        return Err(invalid(format!(
            "bounds must satisfy low <= high (low > high), got ({low}, {high})"
        )));
    }
    Ok((low, high))
}

/// The circuit and sweep parameters of a DC analysis, kept so the CLI can name
/// the swept node and compute an optional transfer curve.
struct DcContext {
    circuit: icstudio_spice::Circuit,
    source: String,
    swept_node: String,
    output_node: Option<String>,
    start: f64,
    stop: f64,
    step: f64,
}

impl DcContext {
    /// Bounded `transfer` member for `node`.
    ///
    /// Prefers the shared DC summary's per-node `outputs` (already computed by
    /// the engine); falls back to one extra sweep for an older summary shape.
    fn transfer(&self, members: &Members, node: &str) -> Result<String, CliError> {
        if node == self.swept_node {
            return Err(usage(format!(
                "'{node}' is the swept source node, not a circuit output; choose another --output-node"
            )));
        }
        if let Some(outputs) = members
            .get("outputs")
            .map(|member| &member.value)
            .and_then(JsonValue::as_array)
        {
            if let Some(signal) = outputs
                .iter()
                .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(node))
            {
                return transfer_from_signal(node, signal).ok_or_else(|| {
                    CliError::Failure(format!(
                        "the DC summary for output node '{node}' is malformed"
                    ))
                });
            }
            let available: Vec<&str> = outputs
                .iter()
                .filter_map(|signal| signal.get("name").and_then(JsonValue::as_str))
                .collect();
            return Err(usage(format!(
                "unknown output node '{node}'; available: {}",
                if available.is_empty() {
                    "none".to_string()
                } else {
                    available.join(", ")
                }
            )));
        }
        self.sweep_transfer(node)
    }

    /// Fallback for summaries without per-node `outputs`: run the same sweep.
    fn sweep_transfer(&self, node: &str) -> Result<String, CliError> {
        if !self.circuit.node_names().iter().any(|name| name == node) {
            return Err(usage(format!(
                "unknown output node '{node}'; available: {}",
                bounded_names(self.circuit.node_names())
            )));
        }
        let (sweeps, _) = self
            .circuit
            .dc_sweep_with_accuracy(
                &self.source,
                self.start,
                self.stop,
                self.step,
                icstudio_spice::AccuracyMode::default(),
            )
            .map_err(|error| CliError::Failure(error.to_string()))?;
        let mut samples = Vec::new();
        for index in bounded_indices(sweeps.len(), icstudio_spice::MAX_SUMMARY_POINTS) {
            let (input, solution) = &sweeps[index];
            let output = solution
                .voltage(node)
                .map_err(|error| CliError::Failure(error.to_string()))?;
            if !output.is_finite() {
                return Err(CliError::Failure(format!(
                    "simulation produced a non-finite value {output} at '{node}'"
                )));
            }
            samples.push(format!(
                "{{\"input\":{},\"output\":{}}}",
                json_number(*input),
                json_number(output)
            ));
        }
        Ok(format!(
            "\"transfer\":{{\"node\":\"{}\",\"points\":[{}]}}",
            escape(node),
            samples.join(",")
        ))
    }
}

/// A CLI transfer curve from one shared `outputs` signal summary.
fn transfer_from_signal(node: &str, signal: &JsonValue) -> Option<String> {
    let samples = signal.get("samples")?.as_i64()?;
    let minimum = number_text(signal.get("min")?)?;
    let maximum = number_text(signal.get("max")?)?;
    let mut points = Vec::new();
    for pair in signal.get("preview")?.as_array()? {
        let pair = pair.as_array()?;
        let [input, output] = pair else { return None };
        points.push(format!(
            "{{\"input\":{},\"output\":{}}}",
            number_text(input)?,
            number_text(output)?
        ));
    }
    Some(format!(
        "\"transfer\":{{\"node\":\"{}\",\"samples\":{samples},\"min\":{minimum},\"max\":{maximum},\
\"points\":[{}]}}",
        escape(node),
        points.join(",")
    ))
}

/// Exact JSON number text.
fn number_text(value: &JsonValue) -> Option<&str> {
    match value {
        JsonValue::Number(raw) => Some(raw),
        _ => None,
    }
}

/// Loads the stored schematic into its bound native circuit for the CLI.
fn load_circuit(
    path: &Path,
    schematic: &str,
    package: &str,
) -> Result<icstudio_spice::Circuit, CliError> {
    icstudio_spice::load_circuit(
        path,
        schematic,
        icstudio_spice::DEFAULT_DEVICE_PACKAGE,
        package,
    )
    .map_err(|error| CliError::Failure(error.message().to_string()))
}

/// Resolves a `--netlist` path: absolute paths are used as given, a relative
/// path is resolved under the project (`--path`) when it exists there, then
/// under `--project-root`. When neither exists the project-relative
/// resolution is returned so the error names the primary location.
fn resolve_netlist_path(root: &Path, project: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        return path;
    }
    let in_project = project.join(&path);
    if in_project.exists() {
        return in_project;
    }
    let in_root = root.join(&path);
    if in_root.exists() {
        return in_root;
    }
    in_project
}

/// Reads and parses a SPICE netlist file for `--netlist` runs.
///
/// Inline `;` comments are stripped before parsing: the canonical text the
/// PEX surface writes (`SpiceWriter::canonical_text`, used for
/// `backannotated.spice`) annotates every instance with `; kind=...`, which
/// the structural parser would otherwise reject as a malformed parameter.
/// Error messages name the path as the user gave it, matching the MCP
/// `simulate` tool's messages for the same relative path.
fn load_netlist_file(path: &Path, display: &str) -> Result<icstudio_netlist::Netlist, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| CliError::Failure(format!("cannot read netlist '{display}': {error}")))?;
    parse_netlist_text(&text)
        .map_err(|error| CliError::Failure(format!("invalid netlist '{display}': {error}")))
}

/// Parses SPICE netlist text, ignoring inline `;` comments.
///
/// The structural parser takes the first non-directive line as the netlist
/// title, so canonical text (whose title is a `*` comment followed by
/// `.subckt`) would lose its first instance line to the title. When the
/// first meaningful line is a directive, supply a title line first so every
/// instance is parsed.
fn parse_netlist_text(
    text: &str,
) -> Result<icstudio_netlist::Netlist, icstudio_netlist::NetlistError> {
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
    icstudio_netlist::SpiceParser::parse(&input)
}

/// The bound circuit behind the simulation target, for DC/noise source
/// resolution: a stored schematic (with any `--param` overrides applied to
/// an in-memory copy), or a `--netlist` file bound to the model package.
/// Binding failures carry the same message `run_netlist_simulation`
/// would report, so resolution and execution agree.
fn source_circuit(
    project: &Path,
    schematic: Option<&str>,
    netlist_path: Option<&Path>,
    netlist_display: Option<&str>,
    package: &str,
    param_overrides: &[(String, String)],
) -> Result<icstudio_spice::Circuit, CliError> {
    match (schematic, netlist_path) {
        (Some(name), None) if param_overrides.is_empty() => load_circuit(project, name, package),
        (Some(name), None) => {
            let flattened = overridden_flattened(project, name, param_overrides, package)?;
            let models = icstudio_spice::device_model_package(package).ok_or_else(|| {
                CliError::Failure(format!(
                    "unknown model package '{package}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ))
            })?;
            icstudio_spice::from_netlist_with_model_package(&flattened, &models)
                .map_err(|error| CliError::Failure(error.to_string()))
        }
        (None, Some(file)) => {
            let display = netlist_display
                .map(str::to_string)
                .unwrap_or_else(|| file.display().to_string());
            let netlist = load_netlist_file(file, &display)?;
            let models = icstudio_spice::device_model_package(package).ok_or_else(|| {
                CliError::Failure(format!(
                    "unknown model package '{package}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
                ))
            })?;
            icstudio_spice::from_netlist_with_model_package(&netlist, &models)
                .map_err(|error| CliError::Failure(error.to_string()))
        }
        _ => Err(usage(
            "simulate accepts either --schematic or --netlist, not both",
        )),
    }
}

/// Parses `--param NAME=VALUE` specs into ordered overrides.
///
/// Every spec must contain `=` with a non-empty name and a non-empty value,
/// and each name may be overridden only once; violations are usage errors
/// echoing the offending spec. Name/value syntax beyond that (for example
/// embedded whitespace) is left to schematic validation when the override
/// is applied.
fn parse_param_overrides(specs: &[String]) -> Result<Vec<(String, String)>, CliError> {
    let mut overrides: Vec<(String, String)> = Vec::new();
    for spec in specs {
        let Some((name, value)) = spec.split_once('=') else {
            return Err(usage(format!(
                "invalid --param '{spec}'; expected NAME=VALUE"
            )));
        };
        if name.is_empty() || value.is_empty() {
            return Err(usage(format!(
                "invalid --param '{spec}'; expected NAME=VALUE with a non-empty name and value"
            )));
        }
        if overrides.iter().any(|(existing, _)| existing == name) {
            return Err(usage(format!(
                "duplicate --param '{name}' in '{spec}'; each parameter may be overridden only once"
            )));
        }
        overrides.push((name.to_string(), value.to_string()));
    }
    Ok(overrides)
}

/// Applies `--param` overrides to an in-memory copy of a stored schematic.
///
/// [`icstudio_schematic::Schematic::with_parameter`] is add-only: it
/// validates the name and value but rejects a name the schematic already
/// declares, so it cannot by itself override a declared parameter on the
/// loaded schematic. The schematic is therefore rebuilt through its public
/// builders, feeding the merged parameter map (declared values with the
/// overrides substituted, plus any names the schematic did not declare)
/// through `with_parameter`, so that method's validation is the validation
/// applied here and its errors surface named by parameter. Graphical data
/// (port directions, positions, orientations, wires, labels) is copied so
/// netlisting resolves the same connectivity as the stored schematic. The
/// receiver is never mutated and nothing is written to the store.
fn apply_parameter_overrides(
    schematic: &icstudio_schematic::Schematic,
    overrides: &[(String, String)],
) -> Result<icstudio_schematic::Schematic, CliError> {
    let mut parameters = schematic.parameters().clone();
    for (name, value) in overrides {
        parameters.insert(name.clone(), value.clone());
    }
    let mut rebuilt = icstudio_schematic::Schematic::new(schematic.name().to_string())?
        .with_revision(schematic.revision());
    for port in schematic.ports() {
        rebuilt = rebuilt.with_port(port.clone())?;
    }
    for (port, direction) in schematic.port_directions() {
        rebuilt = rebuilt.with_port_direction(port.clone(), *direction)?;
    }
    for (name, value) in &parameters {
        rebuilt = rebuilt
            .with_parameter(name.clone(), value.clone())
            .map_err(|error| {
                CliError::Failure(format!("invalid --param '{name}={value}': {error}"))
            })?;
    }
    for instance in schematic.instances().values() {
        rebuilt = rebuilt.with_instance(instance.clone())?;
    }
    for (instance, position) in schematic.positions() {
        rebuilt = rebuilt.with_position(instance.clone(), *position)?;
    }
    for (instance, orientation) in schematic.orientations() {
        rebuilt = rebuilt.with_orientation(instance.clone(), *orientation)?;
    }
    for wire in schematic.wires() {
        rebuilt = rebuilt.with_wire(wire.clone())?;
    }
    for label in schematic.labels() {
        rebuilt = rebuilt.with_label(label.clone())?;
    }
    rebuilt.validate()?;
    Ok(rebuilt)
}

/// Flattens a stored schematic with `--param` overrides applied in memory.
///
/// The model package is checked before the schematic is opened, mirroring
/// the stored-schematic entry point, and the flattened MOSFET models are
/// checked against the structural device package and the model package
/// with the same messages that entry point's binding reports. The library
/// is the stored project schematics with the named one replaced by its
/// overridden copy, so only the target schematic's parameters change.
fn overridden_flattened(
    project: &Path,
    name: &str,
    overrides: &[(String, String)],
    package: &str,
) -> Result<icstudio_netlist::Netlist, CliError> {
    let models = icstudio_spice::device_model_package(package).ok_or_else(|| {
        CliError::Failure(format!(
            "unknown model package '{package}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
        ))
    })?;
    let devices = icstudio_spice::device_package(icstudio_spice::DEFAULT_DEVICE_PACKAGE)
        .ok_or_else(|| {
            CliError::Failure(format!(
                "unknown device package '{}'; expected 'sky130_style' or 'gf180_style'",
                icstudio_spice::DEFAULT_DEVICE_PACKAGE
            ))
        })?;
    let stored = icstudio_schematic::SchematicStore::open(project, name)?;
    let top = apply_parameter_overrides(&stored, overrides)?;
    let mut library = icstudio_spice::schematic_library(project)?;
    library.insert(top.name().to_string(), top.clone());
    let flattened = icstudio_schematic::netlist(&top, &library)?;
    let top_circuit = flattened
        .circuits()
        .get(flattened.top())
        .ok_or_else(|| CliError::Failure("netlist top circuit is missing".to_string()))?;
    for instance in top_circuit.instances().values() {
        if instance.kind != icstudio_netlist::DeviceKind::Mosfet {
            continue;
        }
        if icstudio_spice::mosfet_model(&devices, &instance.model_or_value).is_none() {
            return Err(CliError::Failure(format!(
                "unknown MOSFET model '{}' in package '{}'",
                instance.model_or_value,
                devices.name()
            )));
        }
        if models.device(&instance.model_or_value).is_none() {
            return Err(CliError::Failure(format!(
                "unknown MOSFET model '{}' in model package '{}'",
                instance.model_or_value, models.name
            )));
        }
    }
    Ok(flattened)
}

/// Resolves an independent source by netlisted or schematic instance name and
/// returns `(netlisted name, positive-node name)`.
fn resolve_independent_source(
    circuit: &icstudio_spice::Circuit,
    requested: &str,
) -> Result<(String, String), CliError> {
    use icstudio_spice::Element;

    let mut available = Vec::new();
    let mut matches = Vec::new();
    for element in circuit.elements() {
        let (name, positive) = match element {
            Element::VoltageSource { name, positive, .. }
            | Element::CurrentSource { name, positive, .. } => (name, *positive),
            _ => continue,
        };
        available.push(name.clone());
        let instance = name.split_once('_').map_or(name.as_str(), |(_, rest)| rest);
        if name == requested || instance == requested {
            matches.push((name.clone(), positive));
        }
    }
    match matches.as_slice() {
        [(name, positive)] => Ok((name.clone(), circuit.node_names()[*positive].clone())),
        [] => Err(usage(format!(
            "unknown independent source '{requested}'; available: {}",
            if available.is_empty() {
                "none".to_string()
            } else {
                available.join(", ")
            }
        ))),
        many => Err(usage(format!(
            "ambiguous independent source '{requested}'; matches: {}",
            many.iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Appends the optional `transfer` curve to the shared DC summary.
///
/// The shared summary already keeps the legacy `output` block for
/// compatibility and names the swept source node in `sweptNode` (issue #14),
/// so the CLI does not rename it: CLI, MCP and SDK must print the same JSON.
fn dc_summary_json(summary: &str, context: &DcContext) -> Result<String, CliError> {
    let Some(node) = &context.output_node else {
        return Ok(summary.to_string());
    };
    let members =
        parse_top_level_members(summary).map_err(|error| CliError::Failure(error.to_string()))?;
    let transfer = context.transfer(&members, node)?;
    let mut text = summary.trim_end().to_string();
    text.pop();
    text.push(',');
    text.push_str(&transfer);
    text.push('}');
    Ok(text)
}

/// Names kept from a list for an error message.
fn bounded_names(names: &[String]) -> String {
    if names.is_empty() {
        return "none".to_string();
    }
    let mut shown: Vec<&str> = names
        .iter()
        .take(icstudio_spice::MAX_SUMMARY_NODES)
        .map(String::as_str)
        .collect();
    if names.len() > shown.len() {
        shown.push("...");
    }
    shown.join(", ")
}

/// Indices kept from `len` samples: all of them, or an evenly strided preview
/// of at most `limit` with both endpoints included.
fn bounded_indices(len: usize, limit: usize) -> Vec<usize> {
    if len <= limit || limit < 2 {
        return (0..len.min(limit)).collect();
    }
    let stride = (len - 1).div_ceil(limit - 1);
    let mut indices: Vec<usize> = (0..len).step_by(stride).collect();
    if indices.last().copied() != Some(len - 1) {
        indices.push(len - 1);
    }
    indices
}

/// A finite `f64` as JSON number text.
fn json_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// `tapeout package|verify --path <project> --design <name>`.
fn tapeout_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("tapeout requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("tapeout requires --path"))?;
    let design =
        take_option(args, "--design")?.ok_or_else(|| usage("tapeout requires --design"))?;
    require_empty(args)?;
    match subcommand.as_str() {
        "package" => {
            let manifest = tapeout::package_design(&path, &design).map_err(CliError::Failure)?;
            writeln!(out, "{}", manifest.to_json())?;
            Ok(())
        }
        "verify" => {
            let summary = tapeout::verify_design(&path, &design).map_err(CliError::Failure)?;
            writeln!(out, "{}", summary.to_json())?;
            if summary.ready {
                Ok(())
            } else {
                Err(CliError::Failure(format!(
                    "tapeout package '{design}' is not ready: {}",
                    summary.reasons.join("; ")
                )))
            }
        }
        other => Err(usage(format!("unknown tapeout command '{other}'"))),
    }
}

/// Maximum entries listed by one bounded schematic or layout summary.
const MAX_SUMMARY_ENTRIES: usize = 64;
/// Maximum signals described by one bounded result read (as in the MCP resource).
const MAX_RESULT_SIGNALS: usize = 16;
/// Maximum preview points per signal in one bounded result read.
const MAX_RESULT_PREVIEW_POINTS: usize = 256;

/// Removes every `name value` pair, preserving the order values were given.
fn take_all_options(args: &mut Vec<String>, name: &str) -> Result<Vec<String>, CliError> {
    let mut values = Vec::new();
    while let Some(value) = take_option(args, name)? {
        values.push(value);
    }
    Ok(values)
}

fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

/// `schematic list|show|create|import|export --path PATH ...`.
fn schematic_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("schematic requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("schematic requires --path"))?;
    match subcommand.as_str() {
        "list" => {
            require_empty(args)?;
            let mut entries = Vec::new();
            for name in icstudio_schematic::SchematicStore::list(&path)? {
                let schematic = icstudio_schematic::SchematicStore::open(&path, &name)?;
                entries.push(format!(
                    "{{\"name\":{},\"revision\":{}}}",
                    json_string(schematic.name()),
                    schematic.revision()
                ));
            }
            writeln!(out, "{{\"schematics\":[{}]}}", entries.join(","))?;
            Ok(())
        }
        "show" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("schematic show requires --name"))?;
            require_empty(args)?;
            let available = icstudio_schematic::SchematicStore::list(&path)?;
            if !available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "unknown schematic '{name}'; available: {}",
                    bounded_names(&available)
                )));
            }
            let schematic = icstudio_schematic::SchematicStore::open(&path, &name)?;
            writeln!(out, "{}", schematic_summary_json(&schematic))?;
            Ok(())
        }
        "create" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("schematic create requires --name"))?;
            let ports = take_all_options(args, "--port")?;
            require_empty(args)?;
            let mut schematic = icstudio_schematic::Schematic::new(name.clone())?;
            for port in ports {
                schematic = schematic.with_port(port)?;
            }
            let available = icstudio_schematic::SchematicStore::list(&path)?;
            if available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "schematic '{name}' already exists; available: {}",
                    bounded_names(&available)
                )));
            }
            // A new schematic is based on expected revision 0; the store
            // assigns revision 1 to the first save.
            let saved = icstudio_schematic::SchematicStore::save(&path, 0, &schematic)?;
            writeln!(out, "{}", schematic_summary_json(&saved))?;
            Ok(())
        }
        "import" => {
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("schematic import requires --input"))?;
            let import_format = take_option(args, "--format")?
                .map(|text| SchematicImportFormat::parse(&text))
                .transpose()?
                .ok_or_else(|| usage("schematic import requires --format"))?;
            require_empty(args)?;
            let text = read_input_text(root, &path, &input, "input")?;
            let netlist = import_format.parse_netlist(&text).map_err(|error| {
                CliError::Failure(format!(
                    "invalid {} netlist '{input}': {}",
                    import_format.as_str(),
                    error.0
                ))
            })?;
            // Convert and validate EVERY circuit, and check EVERY
            // destination name against the store, before writing
            // anything: a parse, conversion, validation, or name-clash
            // failure therefore leaves the store untouched (atomicity
            // for those failures; the saves below are the first writes).
            let mut schematics = Vec::new();
            for circuit in netlist.circuits().values() {
                let schematic = circuit_to_schematic(circuit).map_err(|error| {
                    CliError::Failure(format!(
                        "cannot import {} circuit '{}' from '{input}': {}",
                        import_format.as_str(),
                        circuit.name(),
                        error.0
                    ))
                })?;
                schematics.push(schematic);
            }
            let available = icstudio_schematic::SchematicStore::list(&path)?;
            for schematic in &schematics {
                if available
                    .iter()
                    .any(|candidate| candidate == schematic.name())
                {
                    return Err(CliError::Failure(format!(
                        "schematic '{}' already exists; available: {}",
                        schematic.name(),
                        bounded_names(&available)
                    )));
                }
            }
            // Success output: one bounded JSON line
            // {"schematics":[{"name":...,"revision":1},...]} (the
            // `schematic list` shape), at most MAX_SUMMARY_ENTRIES
            // entries; every imported schematic is stored at revision 1.
            let mut created = Vec::new();
            for schematic in &schematics {
                let saved = icstudio_schematic::SchematicStore::save(&path, 0, schematic)?;
                created.push(format!(
                    "{{\"name\":{},\"revision\":{}}}",
                    json_string(saved.name()),
                    saved.revision()
                ));
            }
            let shown = created
                .iter()
                .take(MAX_SUMMARY_ENTRIES)
                .cloned()
                .collect::<Vec<_>>();
            writeln!(out, "{{\"schematics\":[{}]}}", shown.join(","))?;
            Ok(())
        }
        "export" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("schematic export requires --name"))?;
            let output = take_option(args, "--output")?
                .ok_or_else(|| usage("schematic export requires --output"))?;
            let export_format = take_option(args, "--format")?
                .map(|text| SchematicExportFormat::parse(&text))
                .transpose()?
                .ok_or_else(|| usage("schematic export requires --format"))?;
            require_empty(args)?;
            // Same named error as `schematic show` for an unknown schematic
            // (nothing is written on that path). The hierarchy is FLATTENED
            // before serialization: subcircuit boundaries are lost, the
            // netlister has already substituted every parameter into the
            // generated device text (no `.param`/`*.PARAM`/`parameters`
            // survive from the schematic scopes), and no graphical data
            // (positions, wires, labels) is carried into the netlist file.
            let schematic = open_stored_schematic(&path, &name)?;
            // The same library construction the simulate/LVS/PEX paths use:
            // every stored schematic in the project, keyed by name.
            let library = icstudio_spice::schematic_library(&path)?;
            let flattened = icstudio_schematic::netlist(&schematic, &library)?;
            let text = export_format.write(&flattened).map_err(|error| {
                CliError::Failure(format!(
                    "cannot export schematic '{name}' as {}: {}",
                    export_format.as_str(),
                    error.0
                ))
            })?;
            // Overwrite policy: like `layout export` and `results export`,
            // the destination is `resolve(root, --output)` written with
            // `std::fs::write`, which truncates and replaces any existing
            // file (parent directories are created first). There is
            // deliberately no existence check, so re-exporting replaces
            // the old file.
            let destination = resolve(root, &output);
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| {
                    CliError::Failure(format!(
                        "cannot write {} schematic '{output}': {error}",
                        export_format.as_str()
                    ))
                })?;
            }
            std::fs::write(&destination, &text).map_err(|error| {
                CliError::Failure(format!(
                    "cannot write {} schematic '{output}': {error}",
                    export_format.as_str()
                ))
            })?;
            // Success output: one bounded JSON line
            // {"name":...,"format":"cdl"|"spectre","output":<as given>,
            //  "bytes":N,"top":...,"devices":N}
            // where `bytes` is the exported text length, `top` is the
            // flattened netlist's top circuit name, and `devices` is the
            // total instance count across the flattened circuits (the
            // flattened netlist has the single top circuit, so this is its
            // device count), as `layout export` reports output/bytes.
            let devices: usize = flattened
                .circuits()
                .values()
                .map(|circuit| circuit.instances().len())
                .sum();
            writeln!(
                out,
                "{{\"name\":{},\"format\":{},\"output\":{},\"bytes\":{},\"top\":{},\"devices\":{devices}}}",
                json_string(schematic.name()),
                json_string(export_format.as_str()),
                json_string(&output),
                text.len(),
                json_string(flattened.top())
            )?;
            Ok(())
        }
        "patch" => schematic_patch_command(root, &path, args, out),
        other => Err(usage(format!("unknown schematic command '{other}'"))),
    }
}

/// Netlist interchange format selected by `--format` for
/// `schematic import` (the CDL/Spectre subsets of `icstudio-netlist`).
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

    fn parse(text: &str) -> Result<Self, CliError> {
        match text {
            "cdl" => Ok(SchematicImportFormat::Cdl),
            "spectre" => Ok(SchematicImportFormat::Spectre),
            other => Err(usage(format!(
                "unknown schematic import format '{other}'; expected 'cdl|spectre'"
            ))),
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

/// Netlist interchange format selected by `--format` for
/// `schematic export` (the CDL/Spectre canonical writers of
/// `icstudio-netlist`, mirroring [`SchematicImportFormat`]).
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

    fn parse(text: &str) -> Result<Self, CliError> {
        match text {
            "cdl" => Ok(SchematicExportFormat::Cdl),
            "spectre" => Ok(SchematicExportFormat::Spectre),
            other => Err(usage(format!(
                "unknown schematic export format '{other}'; expected 'cdl|spectre'"
            ))),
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
/// [`icstudio_schematic::Master::Primitive`] with the netlist
/// model-or-value; a subcircuit instance becomes
/// [`icstudio_schematic::Master::Subcircuit`] named by its
/// model-or-value (the subcircuit name, which is then the master, not a
/// stored model-or-value).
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
) -> Result<icstudio_schematic::Schematic, icstudio_schematic::SchematicError> {
    let mut schematic = icstudio_schematic::Schematic::new(circuit.name())?;
    for port in circuit.ports() {
        schematic = schematic.with_port(port.clone())?;
    }
    for (name, value) in circuit.parameters() {
        schematic = schematic.with_parameter(name.clone(), value.clone())?;
    }
    for instance in circuit.instances().values() {
        let (master, model_or_value) = match instance.kind {
            icstudio_netlist::DeviceKind::Subcircuit => (
                icstudio_schematic::Master::Subcircuit(instance.model_or_value.clone()),
                String::new(),
            ),
            kind => (
                icstudio_schematic::Master::Primitive(kind),
                instance.model_or_value.clone(),
            ),
        };
        let converted = icstudio_schematic::Instance::from_parts(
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

/// Bounded schematic JSON: `name`, `revision`, `ports`, and `instances`,
/// mirroring the MCP `schematic.inspect` summary shape.
fn schematic_summary_json(schematic: &icstudio_schematic::Schematic) -> String {
    let ports = schematic
        .ports()
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|port| json_string(port))
        .collect::<Vec<_>>();
    let instances = schematic
        .instances()
        .values()
        .take(MAX_SUMMARY_ENTRIES)
        .map(schematic_instance_json)
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"revision\":{},\"ports\":[{}],\"instances\":[{}]}}",
        json_string(schematic.name()),
        schematic.revision(),
        ports.join(","),
        instances.join(",")
    )
}

fn schematic_instance_json(instance: &icstudio_schematic::Instance) -> String {
    let terminals = instance
        .terminals()
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|terminal| json_string(terminal))
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"master\":{},\"terminals\":[{}],\"modelOrValue\":{},\"parameters\":{}}}",
        json_string(instance.name()),
        json_string(&instance.master().text()),
        terminals.join(","),
        json_string(instance.model_or_value()),
        parameters_json(instance.parameters())
    )
}

fn parameters_json(parameters: &std::collections::BTreeMap<String, String>) -> String {
    let members = parameters
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|(name, value)| format!("{}:{}", json_string(name), json_string(value)))
        .collect::<Vec<_>>();
    format!("{{{}}}", members.join(","))
}

/// Default database unit for a newly created layout, in meters.
///
/// 1e-9 (1000 DBU per micrometre) matches every layout fixture in the
/// workspace and [`icstudio_project::DEFAULT_DBU_PER_MICRON`]; a project has
/// no stored layout default to inherit, so `layout create` uses this unless
/// `--dbu` is given.
const DEFAULT_LAYOUT_DBU_IN_METERS: f64 = 1e-9;

/// Interchange format selected by `--format` for `layout export` and
/// `layout import` (the OASIS/GDS subsets of `icstudio-project`, plus
/// DEF in both directions).
///
/// DEF export: `layout export --format def` converts the stored layout
/// with [`icstudio_project::DefDesign::from_layout`] and writes it with
/// [`icstudio_project::write_def`].
///
/// DEF import: `layout import --format def --lef FILE` (the `--lef`
/// option is required for `def` and rejected for `oasis|gds` in the
/// `layout import` arm) parses the DEF with
/// [`icstudio_project::parse_def`], the LEF with
/// [`icstudio_project::parse_lef`], and converts with
/// [`icstudio_project::DefDesign::to_layout`], which needs the LEF
/// library. See the `layout import` arm for exactly what `to_layout`
/// produces and what renaming the layout to `--name` changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutFormat {
    Oasis,
    Gds,
    Def,
}

impl LayoutFormat {
    fn as_str(self) -> &'static str {
        match self {
            LayoutFormat::Oasis => "oasis",
            LayoutFormat::Gds => "gds",
            LayoutFormat::Def => "def",
        }
    }

    /// Parse a `layout export --format` value: `oasis|gds|def`.
    fn parse_export(text: &str) -> Result<Self, CliError> {
        match text {
            "oasis" => Ok(LayoutFormat::Oasis),
            "gds" => Ok(LayoutFormat::Gds),
            "def" => Ok(LayoutFormat::Def),
            other => Err(usage(format!(
                "unknown layout format '{other}'; expected 'oasis|gds|def'"
            ))),
        }
    }

    /// Parse a `layout import --format` value: `oasis|gds|def`. `def`
    /// is accepted here; the `layout import` arm additionally requires
    /// `--lef` for it (and rejects `--lef` for the other formats).
    fn parse_import(text: &str) -> Result<Self, CliError> {
        match text {
            "oasis" => Ok(LayoutFormat::Oasis),
            "gds" => Ok(LayoutFormat::Gds),
            "def" => Ok(LayoutFormat::Def),
            other => Err(usage(format!(
                "unknown layout format '{other}'; expected 'oasis|gds|def'"
            ))),
        }
    }

    /// Serialize `layout` for `layout export`, naming the layout in any
    /// failure. DEF goes through the reverse mapping
    /// ([`icstudio_project::DefDesign::from_layout`]) and
    /// [`icstudio_project::write_def`]; its text is the export bytes.
    fn export_bytes(
        self,
        layout: &icstudio_project::Layout,
        name: &str,
    ) -> Result<Vec<u8>, CliError> {
        match self {
            LayoutFormat::Oasis => icstudio_project::write_oasis(layout).map_err(|error| {
                CliError::Failure(format!(
                    "cannot export layout '{name}' as {}: {}",
                    self.as_str(),
                    error.0
                ))
            }),
            LayoutFormat::Gds => icstudio_project::write_gds(layout).map_err(|error| {
                CliError::Failure(format!(
                    "cannot export layout '{name}' as {}: {}",
                    self.as_str(),
                    error.0
                ))
            }),
            LayoutFormat::Def => {
                let design = icstudio_project::DefDesign::from_layout(layout).map_err(|error| {
                    CliError::Failure(format!(
                        "cannot export layout '{name}' as {}: {error}",
                        self.as_str()
                    ))
                })?;
                let text = icstudio_project::write_def(&design).map_err(|error| {
                    CliError::Failure(format!(
                        "cannot export layout '{name}' as {}: {error}",
                        self.as_str()
                    ))
                })?;
                Ok(text.into_bytes())
            }
        }
    }

    /// Bytes-only reader for `oasis|gds` import. DEF import does not go
    /// through this reader: it needs the parsed LEF library, so the
    /// `layout import` arm handles `def` via [`def_layout_from_texts`].
    /// The `Def` arm is therefore unreachable from CLI dispatch and
    /// stays an error rather than a silent mis-read.
    fn read(self, bytes: &[u8]) -> Result<icstudio_project::Layout, icstudio_project::LayoutError> {
        match self {
            LayoutFormat::Oasis => icstudio_project::read_oasis(bytes),
            LayoutFormat::Gds => icstudio_project::read_gds(bytes),
            LayoutFormat::Def => Err(icstudio_project::LayoutError(
                "DEF layout import needs a LEF library and is handled by \
                 `layout import --format def --lef FILE`, not by the bytes reader"
                    .to_string(),
            )),
        }
    }
}

/// Converts DEF text against LEF text for `layout import --format def`.
///
/// Parse failures name the file as given (`invalid def layout '<input>'`
/// / `invalid lef library '<lef>'`); a conversion failure (unknown
/// macro, layer, or via in the DEF against the LEF, per
/// [`icstudio_project::DefDesign::to_layout`]) names both files and
/// carries the conversion error verbatim. Nothing is written by this
/// helper: the caller stores only on success.
fn def_layout_from_texts(
    def_text: &str,
    lef_text: &str,
    input: &str,
    lef: &str,
) -> Result<icstudio_project::Layout, CliError> {
    let design = icstudio_project::parse_def(def_text)
        .map_err(|error| CliError::Failure(format!("invalid def layout '{input}': {error}")))?;
    let library = icstudio_project::parse_lef(lef_text)
        .map_err(|error| CliError::Failure(format!("invalid lef library '{lef}': {error}")))?;
    design.to_layout(&library).map_err(|error| {
        CliError::Failure(format!(
            "invalid def layout '{input}': cannot convert using lef library '{lef}': {error}"
        ))
    })
}

/// `layout list|show|create|export|import|patch --path PATH ...`.
fn layout_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("layout requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("layout requires --path"))?;
    match subcommand.as_str() {
        "list" => {
            require_empty(args)?;
            let mut entries = Vec::new();
            for name in icstudio_project::LayoutStore::list(&path)? {
                let revision = icstudio_project::LayoutStore::revision(&path, &name)?;
                entries.push(format!(
                    "{{\"name\":{},\"revision\":{revision}}}",
                    json_string(&name)
                ));
            }
            writeln!(out, "{{\"layouts\":[{}]}}", entries.join(","))?;
            Ok(())
        }
        "show" => {
            let name =
                take_option(args, "--name")?.ok_or_else(|| usage("layout show requires --name"))?;
            require_empty(args)?;
            let available = icstudio_project::LayoutStore::list(&path)?;
            if !available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "unknown layout '{name}'; available: {}",
                    bounded_names(&available)
                )));
            }
            let (layout, revision) = icstudio_project::LayoutStore::open(&path, &name)?;
            writeln!(out, "{}", layout_summary_json(&layout, revision))?;
            Ok(())
        }
        "create" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("layout create requires --name"))?;
            let top = take_option(args, "--top")?.unwrap_or_else(|| name.clone());
            let dbu_in_meters = match take_option(args, "--dbu")? {
                Some(text) => {
                    let value = text
                        .parse::<f64>()
                        .map_err(|_| usage(format!("--dbu requires a number, found '{text}'")))?;
                    if !value.is_finite() {
                        return Err(usage(format!(
                            "--dbu requires a finite number, found '{text}'"
                        )));
                    }
                    value
                }
                None => DEFAULT_LAYOUT_DBU_IN_METERS,
            };
            require_empty(args)?;
            let mut cells = std::collections::BTreeMap::new();
            cells.insert(
                top.clone(),
                icstudio_project::LayoutCell {
                    name: top.clone(),
                    shapes: Vec::new(),
                    instances: Vec::new(),
                },
            );
            let layout = icstudio_project::Layout {
                name: name.clone(),
                dbu_in_meters,
                top,
                cells,
            };
            // Validate here so a bad name, top cell, or database unit is a
            // named CLI error before anything is written. The store checks
            // again: `save_at` encodes through `write_gds`, which validates
            // (and enforces the GDSII name limits) before touching files.
            layout.validate().map_err(|error| {
                CliError::Failure(format!("invalid layout '{name}': {}", error.0))
            })?;
            let available = icstudio_project::LayoutStore::list(&path)?;
            if available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "layout '{name}' already exists; available: {}",
                    bounded_names(&available)
                )));
            }
            // A new layout is based on expected revision 0; the store
            // assigns revision 1 to the first save, as `schematic create`
            // and the GUI/MCP layout saves do through `save_at`.
            let revision = icstudio_project::LayoutStore::save_at(&path, 0, &layout)?;
            writeln!(out, "{}", layout_summary_json(&layout, revision))?;
            Ok(())
        }
        "export" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("layout export requires --name"))?;
            let output = take_option(args, "--output")?
                .ok_or_else(|| usage("layout export requires --output"))?;
            let layout_format = take_option(args, "--format")?
                .map(|text| LayoutFormat::parse_export(&text))
                .transpose()?
                .ok_or_else(|| usage("layout export requires --format"))?;
            require_empty(args)?;
            // Same named error as `layout show` for an unknown layout.
            let available = icstudio_project::LayoutStore::list(&path)?;
            if !available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "unknown layout '{name}'; available: {}",
                    bounded_names(&available)
                )));
            }
            let (layout, revision) = icstudio_project::LayoutStore::open(&path, &name)?;
            // `def` exports go through `DefDesign::from_layout` +
            // `write_def` inside `export_bytes`; the write below (parent
            // creation, truncate/replace, bounded summary) is shared.
            let bytes = layout_format.export_bytes(&layout, &name)?;
            // Overwrite policy: like `results export`, the destination is
            // `resolve(root, --output)` written with `std::fs::write`,
            // which truncates and replaces any existing file (parent
            // directories are created first). There is deliberately no
            // existence check, so re-exporting replaces the old file.
            let destination = resolve(root, &output);
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| {
                    CliError::Failure(format!(
                        "cannot write {} layout '{output}': {error}",
                        layout_format.as_str()
                    ))
                })?;
            }
            std::fs::write(&destination, &bytes).map_err(|error| {
                CliError::Failure(format!(
                    "cannot write {} layout '{output}': {error}",
                    layout_format.as_str()
                ))
            })?;
            // Success output: one bounded JSON line
            // {"name":...,"format":"oasis"|"gds"|"def","output":<as given>,
            //  "bytes":N,"top":...,"revision":N,
            //  "cells":[{"name":...,"shapes":N,"instances":N},...]}
            // reusing the `layout_summary_json` fields (name/top/revision/
            // per-cell counts) plus format, the output path as given, and
            // the byte count, as `results export` reports output/bytes.
            let cells = layout_patch_cells_json(&layout);
            writeln!(
                out,
                "{{\"name\":{},\"format\":{},\"output\":{},\"bytes\":{},\"top\":{},\"revision\":{revision},\"cells\":{cells}}}",
                json_string(&layout.name),
                json_string(layout_format.as_str()),
                json_string(&output),
                bytes.len(),
                json_string(&layout.top)
            )?;
            Ok(())
        }
        "import" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("layout import requires --name"))?;
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("layout import requires --input"))?;
            let layout_format = take_option(args, "--format")?
                .map(|text| LayoutFormat::parse_import(&text))
                .transpose()?
                .ok_or_else(|| usage("layout import requires --format"))?;
            let lef = take_option(args, "--lef")?;
            require_empty(args)?;
            // `--lef` discipline, checked before any input is read or
            // anything is stored: DEF import REQUIRES `--lef` (the LEF
            // library `DefDesign::to_layout` converts against), and
            // `--lef` with `oasis|gds` is a usage error rather than a
            // silent ignore.
            match (layout_format, &lef) {
                (LayoutFormat::Def, None) => {
                    return Err(usage("layout import --format def requires --lef"));
                }
                (LayoutFormat::Oasis | LayoutFormat::Gds, Some(_)) => {
                    return Err(usage("layout import --lef requires --format def"));
                }
                _ => {}
            }
            let mut layout = match layout_format {
                LayoutFormat::Def => {
                    // The discipline check above guarantees `lef` is
                    // `Some` here; keep the usage error (not a panic)
                    // as the guard.
                    let lef_display = lef
                        .as_deref()
                        .ok_or_else(|| usage("layout import --format def requires --lef"))?;
                    // Read order per the command contract: DEF first
                    // (`cannot read layout '<input>': ...`), then the
                    // LEF (`cannot read lef library '<lef>': ...`),
                    // then parse/convert in `def_layout_from_texts`
                    // (`invalid def layout '<input>': ...` /
                    // `invalid lef library '<lef>': ...`).
                    let def_text = read_input_text(root, &path, &input, "layout")?;
                    let lef_text = read_input_text(root, &path, lef_display, "lef library")?;
                    def_layout_from_texts(&def_text, &lef_text, &input, lef_display)?
                }
                LayoutFormat::Oasis | LayoutFormat::Gds => {
                    let bytes = read_input_bytes(root, &path, &input, "layout")?;
                    layout_format.read(&bytes).map_err(|error| {
                        CliError::Failure(format!(
                            "invalid {} layout '{input}': {}",
                            layout_format.as_str(),
                            error.0
                        ))
                    })?
                }
            };
            // The destination `--name` wins: `layout.name` is renamed to
            // it before storing and nothing else is renamed. For
            // OASIS/GDS the source library name in the file is
            // discarded (for OASIS the reader names the layout after
            // its top cell) and the top cell is unchanged. For DEF,
            // `DefDesign::to_layout` produces a layout whose `name` and
            // `top` are both the DEF design name, with one cell per LEF
            // macro (its OBS rectangles) plus a top cell named after
            // the design holding the component instances and the
            // routed-net path shapes; renaming here therefore changes
            // only `layout.name` to `--name`, leaving `layout.top`
            // (the DEF design name), every cell name, and every
            // instance's cell reference unchanged, so the stored
            // layout name may differ from its top cell name.
            layout.name = name.clone();
            // Validate here so a bad name is a named CLI error before
            // anything is written, as in `layout create`.
            layout.validate().map_err(|error| {
                CliError::Failure(format!("invalid layout '{name}': {}", error.0))
            })?;
            // Refuse to clobber a stored layout of the same name, leaving
            // the stored layout untouched.
            let available = icstudio_project::LayoutStore::list(&path)?;
            if available.contains(&name) {
                return Err(CliError::Failure(format!(
                    "layout '{name}' already exists; available: {}",
                    bounded_names(&available)
                )));
            }
            // A new layout is based on expected revision 0; the store
            // assigns revision 1 to the first save, as `layout create`.
            let revision = icstudio_project::LayoutStore::save_at(&path, 0, &layout)?;
            writeln!(out, "{}", layout_summary_json(&layout, revision))?;
            Ok(())
        }
        "patch" => layout_patch_command(root, &path, args, out),
        "route" => layout_route_command(&path, args, out),
        other => Err(usage(format!("unknown layout command '{other}'"))),
    }
}

/// Bounded layout JSON: `name`, `top`, `revision`, and per-cell shape and
/// instance counts, mirroring the MCP `layout.inspect` summary shape.
fn layout_summary_json(layout: &icstudio_project::Layout, revision: u64) -> String {
    let cells = layout
        .cells
        .values()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|cell| {
            format!(
                "{{\"name\":{},\"shapes\":{},\"instances\":{}}}",
                json_string(&cell.name),
                cell.shapes.len(),
                cell.instances.len()
            )
        })
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"top\":{},\"revision\":{revision},\"cells\":[{}]}}",
        json_string(&layout.name),
        json_string(&layout.top),
        cells.join(",")
    )
}

use std::collections::BTreeSet;

use icstudio_project::{PreferredDirection, RouterOptions, RoutingLayer, ViaSpec};

/// Default routing wire width for `layout route`, in database units: the
/// GUI "Route net" default (`ROUTE_WIDTH_DBU`, the draw path tool's
/// default width).
const ROUTE_DEFAULT_WIDTH_DBU: i64 = 20;
/// Default edge-to-edge routing clearance for `layout route`, in
/// database units: the GUI "Route net" default (`ROUTE_CLEARANCE_DBU`).
const ROUTE_DEFAULT_CLEARANCE_DBU: i64 = 20;
/// Default routing lattice pitch for `layout route`, in database units:
/// the GUI "Route net" default (`ROUTE_GRID_DBU`, the draw tools' snap
/// step).
const ROUTE_DEFAULT_GRID_DBU: i64 = 50;
/// Default A* cost of one via transition for `layout route`, in grid
/// steps: the GUI "Route net" default (`ROUTE_VIA_COST`).
const ROUTE_DEFAULT_VIA_COST: i64 = 50;
/// Default maximum rip-up iterations for `layout route`: no rip-up,
/// exactly the GUI default (`ROUTE_DEFAULT_RIPUP_ITERATIONS`).
const ROUTE_DEFAULT_RIPUP_ITERATIONS: usize = 0;
/// A* cost of one direction change while routing, in grid steps: the
/// GUI "Route net" value (`ROUTE_BEND_PENALTY`).
const ROUTE_BEND_PENALTY: i64 = 1;
/// Maximum A* states expanded per routed leg by `layout route`: the
/// GUI "Route net" cap (`ROUTE_MAX_EXPANSIONS`).
const ROUTE_MAX_EXPANSIONS: usize = 100_000;
/// Maximum number of layers in the `layout route` routing stack,
/// including its first (terminal) layer: the GUI cap
/// (`ROUTE_MAX_STACK_LAYERS`).
const ROUTE_MAX_STACK_LAYERS: usize = 4;
/// Maximum cell nesting depth flattened by `layout route` (the top
/// cell is depth 0): the GUI layout scene cap (`MAX_DEPTH` in
/// `layout_scene`), mirrored so CLI and GUI associate the same shapes.
/// 16 (raised from 8 for deep XL hierarchies, issue #35). Depth alone
/// leaves the flattened output exponential in depth in the worst case
/// (branching factor `b`, `s` shapes per cell: at most
/// `s * (b^17 - 1) / (b - 1)` shapes for `b > 1`); that residual
/// blow-up risk is now bounded by [`ROUTE_FLATTEN_MAX_SHAPES`], which
/// separately caps considered shape occurrences and cell visits, so
/// both the walk's work and the shapes emitted by
/// `flatten_route_shapes` stay at or below the cap. Shapes below the
/// depth cap are silently not descended into (no truncated signal on
/// this surface), exactly as at depth 8.
const ROUTE_FLATTEN_MAX_DEPTH: usize = 16;
/// Maximum flattened-shape work walked by one `layout route`
/// flatten walk: 1_000_000, the same cap value coordinated for the
/// MCP `layout.route` flatten walk (`ROUTE_FLATTEN_MAX_SHAPES` in
/// `icstudio-mcp`) and the GUI layout-scene walker
/// (`MAX_FLATTENED_SHAPES` in `icstudio-ui`'s `layout_scene`), so
/// the CLI, MCP and GUI flatten bounds stay numerically aligned.
/// The budget is counted on two bases, each separately capped at
/// this value, mirroring the GUI's considered-shape counter and its
/// separate cell-visit/row counter:
///
/// * shape occurrences considered — every shape of every visited
///   cell, in walk order (source order, then instances
///   depth-first);
/// * cell visits — every visited cell occurrence, including
///   shape-less cells, so an all-empty branching hierarchy cannot
///   expand without bound either.
///
/// The walker checks both budgets at walk entry and before each
/// descent, and checks the shape budget before counting each
/// shape; when either budget is exhausted it silently stops
/// emitting and stops descending (mirroring the depth cap, with
/// no truncated signal on this surface), leaving the deterministic
/// walk-order prefix emitted before the cut. Shapes at or beyond
/// the cut are simply absent.
///
/// Remaining divergence from the GUI: the GUI counts a shape
/// occurrence before viewport clipping, so shapes that clipping
/// drops still count against its budget even though they are not
/// emitted. This walker has no viewport and no clipping, so
/// considered shapes and emitted shapes coincide here; visit
/// counting is aligned as described above.
const ROUTE_FLATTEN_MAX_SHAPES: usize = 1_000_000;
/// Maximum failed net names spelled out in the zero-success
/// `layout route --all` error summary: the rest are counted as
/// `+N more`, mirroring the GUI "Route all nets" summary bound
/// (`MAX_ROUTE_ALL_FAILED_NAMES`).
const MAX_ROUTE_ALL_FAILED_NAMES: usize = 3;

/// Selected `stack[0]` for one `layout route` invocation (`--layer`).
///
/// The grammar is `N` or `N/D` with non-negative integer layer and
/// datatype (each a `u16`, the model's layer/datatype range). A bare
/// layer number selects that layer number; its datatype is resolved
/// against the layout when the stack is built (the smallest datatype
/// present for the layer — the pair that layer contributes under the
/// GUI dedupe rule). An explicit pair selects that exact
/// `(layer, datatype)` pair, mirroring a GUI LSW row pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutRouteLayerSelection {
    Layer(u16),
    Pair(u16, u16),
}

/// Parses one `--layer` value (`N` or `N/D`, non-negative integers):
/// an error for anything else (empty or non-digit components, extra
/// `/` separators, negatives, or numbers outside the `u16` range).
fn parse_layout_route_layer(text: &str) -> Result<LayoutRouteLayerSelection, ()> {
    fn parse_part(part: &str) -> Result<u16, ()> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        part.parse::<u16>().map_err(|_| ())
    }
    match text.split_once('/') {
        None => parse_part(text).map(LayoutRouteLayerSelection::Layer),
        Some((layer, datatype)) => Ok(LayoutRouteLayerSelection::Pair(
            parse_part(layer)?,
            parse_part(datatype)?,
        )),
    }
}

/// Typed routing options of one `layout route` invocation.
///
/// Bounds mirror the GUI Routing fields (`RouteNetOptions`): width,
/// clearance and grid are positive integers; via cost and rip-up
/// iterations are non-negative. The grid is shared by both halves of a
/// route: shape centres are snapped to it to form the terminals, and
/// the same value becomes `RouterOptions::grid`, whose lattice the
/// router requires every terminal to lie on (the GUI documents the
/// same coupling). Defaults are the GUI defaults above, so an option
/// block with nothing typed routes exactly as the GUI's untouched
/// fields do.
///
/// Resolution order, per option (see [`layout_route_command`]): an
/// explicit CLI flag wins, then the workspace session's persisted
/// `routerOptions`, then these built-in defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutRouteOptions {
    width: i64,
    clearance: i64,
    grid: i64,
    via_cost: i64,
    ripup_iterations: usize,
}

/// Outcome of one successful `layout route` commit: the routed and
/// failed net names (in attempted order), the skipped net names, the
/// new store revision, and how many shapes the commit appended.
struct LayoutRouteOutcome {
    routed: Vec<String>,
    failed: Vec<(String, String)>,
    skipped: Vec<String>,
    revision: u64,
    shapes_added: usize,
}

/// `layout route --path PATH --name LAYOUT --schematic SCHEMATIC
/// (--net NET | --all) [--width N] [--clearance N] [--via-cost N]
/// [--ripup N] [--grid N] [--layer LAYER[/DATATYPE]]`.
///
/// Routes nets of a stored layout against a stored schematic with the
/// project maze router and commits the result to the layout's top cell
/// as exactly one revision. This is the CLI/MCP-side counterpart of
/// the GUI's "Route net" / "Route all nets" actions; the association
/// semantics are the GUI's cross-probe name-based association, mirrored
/// (see [`flatten_route_shapes`], [`layout_route_candidate_nets`] and
/// [`enumerate_layout_route_nets`]), with the documented CLI-specific
/// divergences collected at [`execute_layout_route`].
///
/// # Options
///
/// `--width`, `--clearance` and `--grid` are positive integers in
/// database units (defaults 20, 20 and 50); `--via-cost` is a
/// non-negative integer in grid steps (default 50) and `--ripup` a
/// non-negative rip-up iteration count (default 0). Invalid values
/// are usage errors echoing the option. `--layer LAYER[/DATATYPE]`
/// optionally selects `stack[0]` (see [`execute_layout_route`]):
/// `LAYER` alone selects that layer number (its datatype resolves to
/// the smallest datatype present for the layer in the layout) and
/// `LAYER/DATATYPE` selects that exact pair; malformed values are
/// usage errors echoing the value. Exactly one of `--net NET`
/// (route that one net) and `--all` (route every associated candidate
/// net) is required; both or neither is a usage error. Like the GUI,
/// both modes go through the batch entry point `route_nets`, so the
/// rip-up value reaches the only code that reads it; for a single net
/// it is inert (no routed victim net exists to rip up).
///
/// # Workspace-session defaults
///
/// Each of the five consumed options (`width`, `clearance`, `grid`,
/// `viaCost`, `maxRipupIterations`) resolves independently in this
/// order: an explicit CLI flag wins, then the `routerOptions` record
/// of the project workspace session file
/// `<path>/.icstudio/workspace.json` (the GUI's persisted routing
/// options), then the built-in default above. The session file is
/// read before any routing; a missing file, or an absent/null
/// `routerOptions`, silently yields the built-in defaults. Only the
/// `routerOptions` key is extracted -- mirroring the
/// `technology attached` reader, no `schemaVersion`, dock layout, or
/// other session field is validated here (the GUI workspace parser
/// validates all of them) -- but a present `routerOptions` is
/// validated atomically with that parser's semantics and exact error
/// suffixes (prefixed with the session file path, as its loader
/// does): a non-object value, a missing key, a non-integer or
/// negative value, or a zero width/clearance/grid is a named
/// [`CliError::Failure`] and nothing is routed or stored, even for a
/// field an explicit flag would override (flags override values, not
/// validation). The one backward-compatible case is an absent `grid`
/// key inside an otherwise-present object, which loads as 50 (the
/// documented routing-grid default), exactly as in the workspace
/// parser. Two deliberate deviations from that parser: only this
/// key is extracted here (above), and its error suffixes are reused
/// verbatim except that a stored value above the CLI/router `i64`
/// range (or the `usize` range for rip-up) names
/// `routerOptions.<key> exceeds the supported integer range`, a case
/// the `u64`-based workspace types cannot express downstream here.
/// Stack selection is unaffected by the session file: the workspace
/// has no layer concept, so `stack[0]` still comes only from
/// `--layer` or the terminal-shape fallback.
///
/// # Output
///
/// On success (including partial success under `--all`, whose failures
/// are reported in the JSON) prints one bounded JSON line:
/// `{"layout":NAME,"schematic":NAME,"mode":"net"|"all"[,"net":NET],
/// "routed":[NAME...],"failed":[{"net":NAME,"error":STRING}...],
/// "skipped":[NAME...],"revision":N,"shapesAdded":N}` where `net` is
/// present only in single-net mode, `failed` is capped at
/// [`MAX_SUMMARY_ENTRIES`] entries (the counts in `routed`/`skipped`
/// and `shapesAdded` are always exact), `revision` is the new store
/// revision, and `shapesAdded` is the number of shapes appended to
/// the top cell. A zero-success run (no associated net, only skipped
/// nets, or every attempted net failing in the router) is a named
/// error and commits nothing.
///
/// The output gains no member for the option source (there is no
/// `optionsSource` field): that keeps the legacy output
/// byte-identical when no workspace session file supplies defaults,
/// and when workspace defaults do apply the routed shapes committed
/// to disk carry the effective values instead.
fn layout_route_command(
    path: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let layout_name =
        take_option(args, "--name")?.ok_or_else(|| usage("layout route requires --name"))?;
    let schematic_name = take_option(args, "--schematic")?
        .ok_or_else(|| usage("layout route requires --schematic"))?;
    let net = take_option(args, "--net")?;
    let all = take_flag(args, "--all");
    // Explicit flags only (`None` when absent): the effective values
    // are resolved below, after the usage checks, against the
    // workspace session's `routerOptions` and then the built-in
    // defaults (see `resolve_layout_route_options`).
    let width = layout_route_positive_option(args, "--width")?;
    let clearance = layout_route_positive_option(args, "--clearance")?;
    let grid = layout_route_positive_option(args, "--grid")?;
    let via_cost = layout_route_non_negative_option(args, "--via-cost")?;
    let ripup_iterations = layout_route_ripup_option(args, "--ripup")?;
    let layer = layout_route_layer_option(args)?;
    match (net.is_some(), all) {
        (true, true) => {
            return Err(usage(
                "layout route accepts either --net or --all, not both",
            ));
        }
        (false, false) => {
            return Err(usage("layout route requires --net NAME or --all"));
        }
        _ => {}
    }
    require_empty(args)?;
    let options =
        resolve_layout_route_options(path, width, clearance, grid, via_cost, ripup_iterations)?;
    let outcome = execute_layout_route(
        path,
        &layout_name,
        &schematic_name,
        net.as_deref(),
        &options,
        layer,
    )?;
    writeln!(
        out,
        "{}",
        layout_route_json(&layout_name, &schematic_name, net.as_deref(), &outcome)
    )?;
    Ok(())
}

/// Parses one optional positive-integer routing option (`--width`,
/// `--clearance`, `--grid`): `None` when absent (the caller resolves
/// the workspace-session and built-in defaults), a usage error
/// echoing the option when the text is not an integer or not positive.
fn layout_route_positive_option(
    args: &mut Vec<String>,
    name: &str,
) -> Result<Option<i64>, CliError> {
    match take_option(args, name)? {
        None => Ok(None),
        Some(text) => {
            let value: i64 = text.parse().map_err(|_| {
                usage(format!(
                    "{name} requires a positive integer, found '{text}'"
                ))
            })?;
            if value <= 0 {
                return Err(usage(format!("{name} must be positive, found {value}")));
            }
            Ok(Some(value))
        }
    }
}

/// Parses one optional non-negative-integer routing option
/// (`--via-cost`): `None` when absent, a usage error echoing the
/// option when the text is not an integer or is negative.
fn layout_route_non_negative_option(
    args: &mut Vec<String>,
    name: &str,
) -> Result<Option<i64>, CliError> {
    match take_option(args, name)? {
        None => Ok(None),
        Some(text) => {
            let value: i64 = text.parse().map_err(|_| {
                usage(format!(
                    "{name} requires a non-negative integer, found '{text}'"
                ))
            })?;
            if value < 0 {
                return Err(usage(format!("{name} must be non-negative, found {value}")));
            }
            Ok(Some(value))
        }
    }
}

/// Parses the optional `--ripup` iteration count: `None` when absent,
/// a usage error echoing the option when the text is not a
/// non-negative integer.
fn layout_route_ripup_option(
    args: &mut Vec<String>,
    name: &str,
) -> Result<Option<usize>, CliError> {
    match take_option(args, name)? {
        None => Ok(None),
        Some(text) => text.parse::<usize>().map(Some).map_err(|_| {
            usage(format!(
                "{name} requires a non-negative integer, found '{text}'"
            ))
        }),
    }
}

/// Parses the optional `--layer` selection: absent when not given, a
/// usage error echoing the value when it is not `N` or `N/D` with
/// non-negative integer layer and datatype.
fn layout_route_layer_option(
    args: &mut Vec<String>,
) -> Result<Option<LayoutRouteLayerSelection>, CliError> {
    match take_option(args, "--layer")? {
        None => Ok(None),
        Some(text) => parse_layout_route_layer(&text).map(Some).map_err(|_| {
            usage(format!(
                "--layer requires LAYER[/DATATYPE] with non-negative integer layer \
                 and datatype, found '{text}'"
            ))
        }),
    }
}

/// Routing options persisted in the workspace session file
/// (`routerOptions`): the extraction-only mirror of the GUI's
/// `StoredRouterOptions`, as plain `u64`s before conversion into the
/// CLI's [`LayoutRouteOptions`] (`i64`/`usize`, see
/// [`resolve_layout_route_options`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkspaceRouterOptions {
    width: u64,
    clearance: u64,
    grid: u64,
    via_cost: u64,
    max_ripup_iterations: u64,
}

/// Path of the workspace session file under a project root: the same
/// `.icstudio/workspace.json` convention the `technology attached`
/// reader and the GUI workbench resolve.
fn workspace_session_path(project: &Path) -> PathBuf {
    project.join(".icstudio").join("workspace.json")
}

/// Resolves the effective options of one `layout route` invocation
/// from its explicit flags: explicit flag > workspace session
/// `routerOptions` > built-in default, independently for each of the
/// five consumed options. The session file is consulted (and a
/// present `routerOptions` validated atomically) even when every flag
/// is explicit, so a malformed record fails before routing instead
/// of being silently ignored; explicit flags override the stored
/// *values*, not their validation.
fn resolve_layout_route_options(
    project: &Path,
    width: Option<i64>,
    clearance: Option<i64>,
    grid: Option<i64>,
    via_cost: Option<i64>,
    ripup_iterations: Option<usize>,
) -> Result<LayoutRouteOptions, CliError> {
    let workspace_path = workspace_session_path(project);
    let stored = workspace_router_options(project)?;
    Ok(LayoutRouteOptions {
        width: resolve_workspace_i64_option(
            &workspace_path,
            width,
            stored.map(|options| options.width),
            "width",
            ROUTE_DEFAULT_WIDTH_DBU,
        )?,
        clearance: resolve_workspace_i64_option(
            &workspace_path,
            clearance,
            stored.map(|options| options.clearance),
            "clearance",
            ROUTE_DEFAULT_CLEARANCE_DBU,
        )?,
        grid: resolve_workspace_i64_option(
            &workspace_path,
            grid,
            stored.map(|options| options.grid),
            "grid",
            ROUTE_DEFAULT_GRID_DBU,
        )?,
        via_cost: resolve_workspace_i64_option(
            &workspace_path,
            via_cost,
            stored.map(|options| options.via_cost),
            "viaCost",
            ROUTE_DEFAULT_VIA_COST,
        )?,
        ripup_iterations: match (ripup_iterations, stored) {
            (Some(value), _) => value,
            (None, Some(options)) => {
                usize::try_from(options.max_ripup_iterations).map_err(|_| {
                    CliError::Failure(format!(
                        "{}: routerOptions.maxRipupIterations exceeds the supported \
                         integer range",
                        workspace_path.display()
                    ))
                })?
            }
            (None, None) => ROUTE_DEFAULT_RIPUP_ITERATIONS,
        },
    })
}

/// One `i64` routing option under the explicit > workspace > default
/// order: a stored value the CLI's `i64` options cannot represent is
/// the documented range deviation named in
/// [`workspace_router_options`].
fn resolve_workspace_i64_option(
    workspace_path: &Path,
    explicit: Option<i64>,
    stored: Option<u64>,
    key: &str,
    default: i64,
) -> Result<i64, CliError> {
    match (explicit, stored) {
        (Some(value), _) => Ok(value),
        (None, Some(value)) => i64::try_from(value).map_err(|_| {
            CliError::Failure(format!(
                "{}: routerOptions.{key} exceeds the supported integer range",
                workspace_path.display()
            ))
        }),
        (None, None) => Ok(default),
    }
}

/// The `routerOptions` recorded in the workspace session of
/// `project`, read from `<project>/.icstudio/workspace.json` (the GUI
/// workbench's `workspace_path` convention).
///
/// `None` when the workspace file is missing, or its `routerOptions`
/// key is absent or null. Only that key is extracted -- mirroring
/// the `technology attached` reader, no `schemaVersion`, dock, or
/// other session-field validation (see [`layout_route_command`] for
/// the full semantics and the deliberate deviations). A present
/// record is parsed by [`parse_workspace_router_options`], whose
/// error suffixes are the GUI workspace parser's own, prefixed here
/// with the session file path as the GUI loader and the attached
/// reader do; file read/parse failures reuse the attached reader's
/// wording (`cannot read '<path>': ...`, `<path>: invalid workspace
/// JSON: ...`, `<path>: workspace is not an object`).
fn workspace_router_options(project: &Path) -> Result<Option<WorkspaceRouterOptions>, CliError> {
    let path = workspace_session_path(project);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::Failure(format!(
                "cannot read '{}': {error}",
                path.display()
            )));
        }
    };
    let value = icstudio_platform::json::parse(&text).map_err(|error| {
        CliError::Failure(format!(
            "{}: invalid workspace JSON: {error}",
            path.display()
        ))
    })?;
    if !matches!(value, JsonValue::Object(_)) {
        return Err(CliError::Failure(format!(
            "{}: workspace is not an object",
            path.display()
        )));
    }
    match value.get("routerOptions") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => parse_workspace_router_options(other)
            .map(Some)
            .map_err(|message| CliError::Failure(format!("{}: {message}", path.display()))),
    }
}

/// Parses one `routerOptions` object, mirroring the GUI workspace
/// parser's `StoredRouterOptions::from_json` exactly: a missing key
/// (other than `grid`), a non-integer or negative value, or a zero
/// width/clearance/grid is a named error; via cost and rip-up
/// iterations may be zero. An absent `grid` key loads as
/// [`ROUTE_DEFAULT_GRID_DBU`] (50, the workspace parser's
/// `DEFAULT_ROUTER_GRID` -- the same documented routing-grid default
/// this crate cannot import from the UI crate), while a
/// present-but-invalid `grid` errors like its siblings.
fn parse_workspace_router_options(value: &JsonValue) -> Result<WorkspaceRouterOptions, String> {
    if !matches!(value, JsonValue::Object(_)) {
        return Err("routerOptions is not an object".to_string());
    }
    let width = workspace_router_option_u64(value, "width")?;
    let clearance = workspace_router_option_u64(value, "clearance")?;
    let grid = match value.get("grid") {
        None => ROUTE_DEFAULT_GRID_DBU as u64,
        Some(_) => workspace_router_option_u64(value, "grid")?,
    };
    let via_cost = workspace_router_option_u64(value, "viaCost")?;
    let max_ripup_iterations = workspace_router_option_u64(value, "maxRipupIterations")?;
    if width == 0 {
        return Err("routerOptions.width must be positive".to_string());
    }
    if clearance == 0 {
        return Err("routerOptions.clearance must be positive".to_string());
    }
    if grid == 0 {
        return Err("routerOptions.grid must be positive".to_string());
    }
    Ok(WorkspaceRouterOptions {
        width,
        clearance,
        grid,
        via_cost,
        max_ripup_iterations,
    })
}

/// One non-negative integer field of a `routerOptions` object, with
/// the GUI workspace parser's error wordings.
fn workspace_router_option_u64(value: &JsonValue, key: &str) -> Result<u64, String> {
    let field = value
        .get(key)
        .ok_or_else(|| format!("routerOptions is missing {key}"))?;
    field
        .as_i64()
        .and_then(|number| u64::try_from(number).ok())
        .ok_or_else(|| format!("routerOptions.{key} is not a non-negative integer"))
}

/// Routes and commits one `layout route` invocation (see
/// [`layout_route_command`] for the surface).
///
/// # Association (mirrors the GUI cross-probe semantics)
///
/// A GDSII shape carries no net name, so a flattened shape belongs to
/// schematic net `N` exactly when `N` is one of its hierarchy labels:
/// every instance name on its path from the top cell plus its leaf
/// (defining) cell name — the GUI's `cross_probe::shape_labels`
/// predicate, so a shape under an instance named `N`, or in a cell
/// named `N`, is a terminal shape of `N`. Terminals are the distinct
/// centres of the associated shapes snapped to the routing grid (see
/// [`flatten_route_shapes`] for the centre definition), in
/// `ShapeKey` order (instance path, then shape index), deduplicated
/// in first-seen order; a net needs at least two distinct snapped
/// centres to be attempted.
///
/// # Candidate nets and divergences from the GUI enumeration
///
/// `--all` candidates are the schematic's pin-terminal nets (non-empty
/// stored instance terminals), wire nets and label nets — the GUI's
/// `schematic_net_names` sources, read from the IR because the CLI has
/// no `SchematicScene`. Divergences this forces, documented rather
/// than hidden:
///
/// - a wire's net is its first non-empty endpoint terminal (the GUI
///   `SceneWire::net` rule for named endpoints); a wire whose two
///   endpoints are both unnamed contributes no candidate, where the
///   GUI synthesizes scene-order `wire_<n>` names (the CLI does not
///   reproduce the netlister's synthetic numbering, and such a name
///   could only match a layout label spelled `wire_<n>`);
/// - port names are not candidates unless they also occur as a pin
///   terminal, a wire net or a label (the GUI scene reads the same
///   three sources);
/// - the CLI flattens the whole layout from its top cell with no
///   viewport, so — unlike the GUI scene, which holds only shapes
///   clipped into the current canvas — every shape within the depth
///   cap participates, and the scene here is always rooted at the top
///   cell (the GUI routes in the cell being edited).
///
/// `--net NAME` restricts the candidate set to that one name; the
/// name is not checked against the schematic's nets (the GUI's probed
/// net always originates in its schematic scene, which the CLI has no
/// equivalent of): association is purely by labels, so a name with no
/// associated shapes is the documented named error below.
///
/// # Stack derivation (GUI rules, with the `--layer` override)
///
/// The GUI derives its routing stack from the LSW active layer
/// ([`routing_stack`] in the workbench: active pair first, then the
/// layout's remaining distinct pairs sorted, deduplicated by layer
/// number, capped at four). The CLI has no LSW, so without `--layer`
/// its active-first equivalent is: `stack[0]` is the
/// `(layer, datatype)` pair of the first terminal shape (in
/// attempted-net order, then `ShapeKey` order — the first shape that
/// produced the first net's first terminal), the remainder following
/// the GUI rules over every distinct pair present in the layout.
/// That default diverges from GUI outcomes on layouts whose first
/// terminal shape does not sit on the layer a user would pick in the
/// LSW. `--layer` closes that divergence: a bare `LAYER` selects
/// that layer number (resolved to the smallest datatype present for
/// the layer) and `LAYER/DATATYPE` selects that exact pair, which
/// becomes `stack[0]` under the same GUI rules thereafter (remainder
/// sorted, deduplicated by layer number with the selected pair's
/// datatype winning on its layer number, capped at four including
/// the selected layer). A selected layer number (or, for an explicit
/// pair, that exact pair — a layer number present only with other
/// datatypes does not satisfy it, mirroring the GUI check) absent
/// from the layout's distinct pairs is a named error and nothing is
/// routed or written. The stack-to-options conversion mirrors
/// the GUI's `route_options_for_stack_with`: a one-layer stack takes
/// the legacy single-layer options exactly (empty `layers`, no vias,
/// zero via cost, so the typed via cost is inert there); a larger
/// stack carries one via for each pair of consecutive layers with the
/// typed width as its size, the typed clearance as its spacing and
/// the typed via cost.
///
/// # Obstacles and commit
///
/// The router's copy of the top cell holds the top cell's shapes on
/// stack layers, excluding every attempted net's terminal shapes
/// *defined in the top cell* (endpoints are not obstacles to their own
/// connection, as in the GUI). Terminal shapes defined in descendant
/// cells contribute their (transformed) centres only — they are not
/// obstacles, because the committed route is projected onto the top
/// cell coordinates exactly as the GUI projects descendant terminals
/// onto its editing cell. All successful segments are appended to the
/// top cell in one revision-checked save at the revision `open`
/// returned: a stale revision is a named error and nothing is written
/// (see [`commit_layout_route`]). Partial success under `--all` still
/// commits its successes in that one revision, like the GUI; zero
/// successes commit nothing.
fn execute_layout_route(
    project: &Path,
    layout_name: &str,
    schematic_name: &str,
    net: Option<&str>,
    options: &LayoutRouteOptions,
    selected_layer: Option<LayoutRouteLayerSelection>,
) -> Result<LayoutRouteOutcome, CliError> {
    // Same named error as `layout show` for an unknown layout, then
    // the revision-checked open the commit is based on.
    let available = icstudio_project::LayoutStore::list(project)?;
    if !available.iter().any(|candidate| candidate == layout_name) {
        return Err(CliError::Failure(format!(
            "unknown layout '{layout_name}'; available: {}",
            bounded_names(&available)
        )));
    }
    let (mut layout, opened_revision) = icstudio_project::LayoutStore::open(project, layout_name)?;
    let schematic = open_stored_schematic(project, schematic_name)?;

    let flat = flatten_route_shapes(&layout);
    let candidates: BTreeSet<String> = match net {
        Some(net) => BTreeSet::from([net.to_string()]),
        None => layout_route_candidate_nets(&schematic),
    };
    if net.is_none() && candidates.is_empty() {
        return Err(CliError::Failure(format!(
            "layout route: no schematic net is known in schematic '{schematic_name}' \
             (no pin-terminal, wire, or label nets to associate with layout shapes)"
        )));
    }
    let enumeration = enumerate_layout_route_nets(&flat, &layout.top, &candidates, options.grid);
    if enumeration.attempted.is_empty() {
        if let Some(net) = net {
            let found = layout_route_net_terminal_count(&flat, net, options.grid);
            return Err(CliError::Failure(format!(
                "layout route: net '{net}': fewer than two distinct associated shape \
                 centres in layout '{layout_name}' (found {found})"
            )));
        }
        if enumeration.skipped.is_empty() {
            return Err(CliError::Failure(format!(
                "layout route: no associated nets in layout '{layout_name}' \
                 (no candidate net names a layout shape)"
            )));
        }
        let shown = enumeration
            .skipped
            .iter()
            .take(MAX_ROUTE_ALL_FAILED_NAMES)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra =
            enumeration.skipped.len() - MAX_ROUTE_ALL_FAILED_NAMES.min(enumeration.skipped.len());
        let more = if extra > 0 {
            format!(", +{extra} more")
        } else {
            String::new()
        };
        return Err(CliError::Failure(format!(
            "layout route: no associated nets with at least two distinct shape centres \
             in top cell '{}' (skipped {}: {shown}{more})",
            layout.top,
            enumeration.skipped.len()
        )));
    }

    // Stack derivation (see the method docs): `--layer` when given
    // supplies the selected-first pair; otherwise the first terminal
    // shape of the first attempted net supplies the fallback pair.
    let first_shape = &flat[enumeration.attempted[0].shape_indices[0]];
    let fallback_active = (first_shape.layer, first_shape.datatype);
    let stack =
        layout_route_stack(&layout, selected_layer, fallback_active).map_err(CliError::Failure)?;
    let active = (stack[0].layer, stack[0].datatype);
    let router_options = layout_route_router_options(active, &stack, options);

    let top_cell = layout.cells.get(&layout.top).ok_or_else(|| {
        CliError::Failure(format!(
            "layout route: top cell '{}' does not exist in layout '{layout_name}'",
            layout.top
        ))
    })?;
    let stack_layers: BTreeSet<u16> = stack.iter().map(|entry| entry.layer).collect();
    let mut terminal_top_indices: BTreeSet<usize> = BTreeSet::new();
    for attempted in &enumeration.attempted {
        terminal_top_indices.extend(attempted.top_shape_indices.iter().copied());
    }
    let mut router_cell = top_cell.clone();
    router_cell.shapes = top_cell
        .shapes
        .iter()
        .enumerate()
        .filter(|(index, shape)| {
            stack_layers.contains(&shape.layer) && !terminal_top_indices.contains(index)
        })
        .map(|(_, shape)| shape.clone())
        .collect();

    let nets: Vec<Vec<(i64, i64)>> = enumeration
        .attempted
        .iter()
        .map(|attempted| attempted.terminals.clone())
        .collect();
    let batch = icstudio_project::route_nets(&router_cell, &nets, &router_options);

    let mut routed: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut shapes: Vec<icstudio_project::LayoutShape> = Vec::new();
    for (index, attempted) in enumeration.attempted.iter().enumerate() {
        match batch.routes.get(&index) {
            Some(result) if !result.segments.is_empty() => {
                routed.push(attempted.name.clone());
                shapes.extend(result.segments.iter().cloned());
            }
            Some(_) => failed.push((
                attempted.name.clone(),
                "router produced no segments".to_string(),
            )),
            None => {
                let reason = batch
                    .unrouted
                    .iter()
                    .find(|unrouted| unrouted.net_index == index)
                    .map_or_else(
                        || "router produced no route".to_string(),
                        |unrouted| unrouted.reason.to_string(),
                    );
                failed.push((attempted.name.clone(), reason));
            }
        }
    }
    if routed.is_empty() {
        // Zero successes commit nothing. Single mode names the net
        // and its router reason (mirroring the GUI "Route net"
        // error); `--all` reports the bounded summary whose first
        // failed entry names the first failed net (mirroring
        // "Route all nets").
        if let Some(net) = net {
            let reason = failed
                .first()
                .map(|(_, reason)| reason.clone())
                .unwrap_or_else(|| "router produced no route".to_string());
            return Err(CliError::Failure(format!(
                "layout route: net '{net}': {reason}"
            )));
        }
        return Err(CliError::Failure(layout_route_all_summary(
            0,
            enumeration.attempted.len(),
            &failed,
            enumeration.skipped.len(),
        )));
    }

    let shapes_added = shapes.len();
    let revision = commit_layout_route(project, opened_revision, &mut layout, &shapes)?;
    Ok(LayoutRouteOutcome {
        routed,
        failed,
        skipped: enumeration.skipped,
        revision,
        shapes_added,
    })
}

/// Appends `shapes` to the top cell of `layout` and saves it at
/// `expected_revision` through [`icstudio_project::LayoutStore::save_at`]:
/// exactly one new revision on success; a stale revision is the
/// store's named `revision conflict: expected N, current M` error and
/// nothing is written (the append happened only in this in-memory
/// copy, which the caller discards on error). This is the commit seam
/// the stale-revision test drives directly, since a conflict cannot
/// be manufactured between the open and the save of one in-process
/// command invocation.
fn commit_layout_route(
    project: &Path,
    expected_revision: u64,
    layout: &mut icstudio_project::Layout,
    shapes: &[icstudio_project::LayoutShape],
) -> Result<u64, CliError> {
    let top = layout.top.clone();
    let cell = layout.cells.get_mut(&top).ok_or_else(|| {
        CliError::Failure(format!(
            "layout route: top cell '{top}' does not exist in layout '{}'",
            layout.name
        ))
    })?;
    cell.shapes.extend(shapes.iter().cloned());
    Ok(icstudio_project::LayoutStore::save_at(
        project,
        expected_revision,
        layout,
    )?)
}

/// The GUI "Route all nets" status summary with a CLI prefix:
/// routed/attempted counts, the failed nets bounded to
/// [`MAX_ROUTE_ALL_FAILED_NAMES`] entries (`name (reason)`, plus a
/// `+N more` count), and the skipped-net count when any were skipped.
fn layout_route_all_summary(
    routed: usize,
    attempted: usize,
    failed: &[(String, String)],
    skipped: usize,
) -> String {
    let mut summary = format!("layout route: routed {routed} of {attempted} nets");
    if !failed.is_empty() {
        let shown = failed
            .iter()
            .take(MAX_ROUTE_ALL_FAILED_NAMES)
            .map(|(name, reason)| format!("{name} ({reason})"))
            .collect::<Vec<_>>()
            .join(", ");
        summary.push_str(&format!("; failed: {shown}"));
        let extra = failed.len().saturating_sub(MAX_ROUTE_ALL_FAILED_NAMES);
        if extra > 0 {
            summary.push_str(&format!(", +{extra} more"));
        }
    }
    if skipped > 0 {
        summary.push_str(&format!(
            "; skipped {skipped} net(s) with fewer than two distinct associated shape centres"
        ));
    }
    summary
}

/// The one bounded JSON line printed by a successful `layout route`
/// (see [`layout_route_command`] for the documented shape): `net`
/// only in single-net mode, `failed` capped at
/// [`MAX_SUMMARY_ENTRIES`] entries.
fn layout_route_json(
    layout_name: &str,
    schematic_name: &str,
    net: Option<&str>,
    outcome: &LayoutRouteOutcome,
) -> String {
    let routed = outcome
        .routed
        .iter()
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let failed = outcome
        .failed
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|(net, error)| {
            format!(
                "{{\"net\":{},\"error\":{}}}",
                json_string(net),
                json_string(error)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let skipped = outcome
        .skipped
        .iter()
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let net_member = match net {
        Some(net) => format!(",\"net\":{}", json_string(net)),
        None => String::new(),
    };
    let mode = if net.is_some() { "net" } else { "all" };
    format!(
        "{{\"layout\":{},\"schematic\":{},\"mode\":{}{},\"routed\":[{}],\"failed\":[{}],\"skipped\":[{}],\"revision\":{},\"shapesAdded\":{}}}",
        json_string(layout_name),
        json_string(schematic_name),
        json_string(mode),
        net_member,
        routed,
        failed,
        skipped,
        outcome.revision,
        outcome.shapes_added,
    )
}

/// One flattened layout shape for routing: its identity (instance
/// path plus shape index inside its defining cell — the GUI
/// `ShapeKey`), its defining cell, its layer/datatype, and its centre
/// in top-cell coordinates ([`route_shape_center`]).
struct FlatRouteShape {
    instance_path: Vec<String>,
    shape_index: usize,
    defining_cell: String,
    layer: u16,
    datatype: u16,
    center: (i64, i64),
}

impl FlatRouteShape {
    /// Cross-probe label test for net `net` (see
    /// [`execute_layout_route`]): the net name is one of the instance
    /// names on the path, or the defining (leaf) cell name.
    fn has_label(&self, net: &str) -> bool {
        self.instance_path.iter().any(|name| name == net) || self.defining_cell == net
    }
}

/// One candidate net `layout route` attempts: its name, the distinct
/// snapped shape centres routing uses as terminals (first-seen order
/// in `ShapeKey` order), the indices of its shapes in the flattened
/// list, and the shape indices (inside the top cell) of its terminal
/// shapes defined directly in the top cell.
struct AssociatedLayoutRouteNet {
    name: String,
    terminals: Vec<(i64, i64)>,
    shape_indices: Vec<usize>,
    top_shape_indices: Vec<usize>,
}

/// Partition of the candidate nets into the ones routing attempts
/// (ascending net-name order) and the associated nets it skips
/// (matching shapes but fewer than two distinct snapped centres).
struct LayoutRouteEnumeration {
    attempted: Vec<AssociatedLayoutRouteNet>,
    skipped: Vec<String>,
}

/// Flattens `layout` from its top cell for routing association.
///
/// Mirrors the GUI layout scene walk (`LayoutScene::build` in
/// `layout_scene`): shapes are visited in source order, then
/// instances in source order depth-first, composing the eight GDS
/// `STRANS` transforms exactly (signed-permutation affine, no
/// floating point), and the walk stops descending at
/// [`ROUTE_FLATTEN_MAX_DEPTH`] (top cell depth 0) just as the scene
/// caps its depth, and stops emitting/descending once either
/// [`ROUTE_FLATTEN_MAX_SHAPES`] budget (considered shapes or
/// cell visits) is exhausted. Unlike the scene
/// there is no viewport, so no shape is clipped away and no canvas
/// mapping is applied; only each shape's unclipped top-cell centre is
/// kept, which is what GUI routing reads from
/// `ShapeRef::layout_center`.
///
/// A shape's centre is the midpoint of its transformed bounds
/// (`min + (max - min) / 2` per axis), where the bounds are the
/// rectangle corners or polygon points transformed, and for a path
/// the point bounds expanded on every side by half its width
/// (ceil) — the GUI `layout_bbox`/`layout_center` semantics for all
/// three geometry kinds.
fn flatten_route_shapes(layout: &icstudio_project::Layout) -> Vec<FlatRouteShape> {
    flatten_route_shapes_with_cap(layout, ROUTE_FLATTEN_MAX_SHAPES)
}

/// [`flatten_route_shapes`] with an explicit cap, so unit tests
/// can exercise the cap with a small value instead of building a
/// fixture with more than 1_000_000 units of flattening work.
/// `max_shapes` bounds each of the two counters separately (see
/// [`ROUTE_FLATTEN_MAX_SHAPES`]), and the visit order is
/// unchanged: shapes are emitted in deterministic
/// source/depth-first order until either budget exhausts, after
/// which the walk silently stops emitting/pushing and stops
/// descending (shapes at or beyond the cut are simply absent,
/// with no truncated signal, mirroring the depth cap). The entry
/// and before-descent checks test both budgets, while the
/// before-shape check tests only the shape budget, so the visit
/// that reaches the visit cap still emits that cell's shapes
/// (subject to the shape budget), as in the GUI walker. A cap
/// of 0 emits nothing: the entry check stops the root visit.
fn flatten_route_shapes_with_cap(
    layout: &icstudio_project::Layout,
    max_shapes: usize,
) -> Vec<FlatRouteShape> {
    /// The two GUI-aligned budgets, each capped at `max`.
    struct FlattenProgress {
        max: usize,
        flattened_shapes: usize,
        visits: usize,
    }

    impl FlattenProgress {
        fn reached(&self) -> bool {
            self.flattened_shapes >= self.max || self.visits >= self.max
        }
    }

    fn walk(
        layout: &icstudio_project::Layout,
        cell_name: &str,
        instance_path: &mut Vec<String>,
        transform: RouteAffine,
        depth: usize,
        progress: &mut FlattenProgress,
        out: &mut Vec<FlatRouteShape>,
    ) {
        let Some(cell) = layout.cells.get(cell_name) else {
            return;
        };
        if progress.reached() {
            return;
        }
        progress.visits += 1;
        for (shape_index, shape) in cell.shapes.iter().enumerate() {
            if progress.flattened_shapes >= progress.max {
                return;
            }
            progress.flattened_shapes += 1;
            out.push(FlatRouteShape {
                instance_path: instance_path.clone(),
                shape_index,
                defining_cell: cell_name.to_string(),
                layer: shape.layer,
                datatype: shape.datatype,
                center: route_shape_center(shape, &transform),
            });
        }
        if depth >= ROUTE_FLATTEN_MAX_DEPTH {
            return;
        }
        for instance in &cell.instances {
            if progress.reached() {
                return;
            }
            instance_path.push(instance.name.clone());
            walk(
                layout,
                &instance.cell,
                instance_path,
                transform.then(&RouteAffine::from_instance(instance)),
                depth + 1,
                progress,
                out,
            );
            instance_path.pop();
        }
    }
    let mut flat = Vec::new();
    let mut instance_path = Vec::new();
    let mut progress = FlattenProgress {
        max: max_shapes,
        flattened_shapes: 0,
        visits: 0,
    };
    walk(
        layout,
        &layout.top,
        &mut instance_path,
        RouteAffine::IDENTITY,
        0,
        &mut progress,
        &mut flat,
    );
    flat
}

/// Centre of one shape after `transform`, per the bounds-midpoint
/// semantics documented at [`flatten_route_shapes`].
fn route_shape_center(
    shape: &icstudio_project::LayoutShape,
    transform: &RouteAffine,
) -> (i64, i64) {
    use icstudio_project::Geometry;
    let (points, expand): (Vec<(i128, i128)>, i128) = match &shape.geometry {
        Geometry::Rectangle(rect) => {
            let corners = [
                (rect.min_x, rect.min_y),
                (rect.max_x, rect.min_y),
                (rect.max_x, rect.max_y),
                (rect.min_x, rect.max_y),
            ];
            (
                corners
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect(),
                0,
            )
        }
        Geometry::Polygon(points) => (
            points
                .iter()
                .map(|(x, y)| transform.apply(*x, *y))
                .collect(),
            0,
        ),
        Geometry::Path { points, width } => {
            // Half the stroke width, rounded up: the GUI scene's
            // `layout_bbox` expansion for paths.
            let half = i128::from(*width).div_euclid(2) + i128::from(*width).rem_euclid(2);
            (
                points
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect(),
                half,
            )
        }
    };
    let first = points.first().copied().unwrap_or((0, 0));
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
    for (x, y) in &points[1..] {
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x);
        max_y = max_y.max(*y);
    }
    fn midpoint(min: i128, expand_lo: i128, max: i128, expand_hi: i128) -> i64 {
        let lo = min - expand_lo;
        let hi = max + expand_hi;
        let midpoint = lo + (hi - lo).div_euclid(2);
        midpoint.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
    (
        midpoint(min_x, expand, max_x, expand),
        midpoint(min_y, expand, max_y, expand),
    )
}

/// Exact signed-permutation affine map `x' = xx*x + xy*y + tx`,
/// mirroring the GUI layout scene's transform composition for the
/// eight GDS `STRANS` transforms (reflection about the X axis when
/// mirrored, then counterclockwise rotation), in `i128` so composed
/// origins cannot overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RouteAffine {
    xx: i8,
    xy: i8,
    yx: i8,
    yy: i8,
    tx: i128,
    ty: i128,
}

impl RouteAffine {
    const IDENTITY: RouteAffine = RouteAffine {
        xx: 1,
        xy: 0,
        yx: 0,
        yy: 1,
        tx: 0,
        ty: 0,
    };

    fn from_instance(instance: &icstudio_project::Instance) -> RouteAffine {
        use icstudio_project::Transform;
        let (xx, xy, yx, yy) = match instance.transform {
            Transform::R0 => (1, 0, 0, 1),
            Transform::R90 => (0, -1, 1, 0),
            Transform::R180 => (-1, 0, 0, -1),
            Transform::R270 => (0, 1, -1, 0),
            Transform::MX => (1, 0, 0, -1),
            Transform::MY => (-1, 0, 0, 1),
            Transform::MXR90 => (0, 1, 1, 0),
            Transform::MYR90 => (0, -1, -1, 0),
        };
        RouteAffine {
            xx,
            xy,
            yx,
            yy,
            tx: i128::from(instance.origin.0),
            ty: i128::from(instance.origin.1),
        }
    }

    /// `self(child(point))`: the parent transform applied after the
    /// child.
    fn then(&self, child: &RouteAffine) -> RouteAffine {
        let xx =
            i16::from(self.xx) * i16::from(child.xx) + i16::from(self.xy) * i16::from(child.yx);
        let xy =
            i16::from(self.xx) * i16::from(child.xy) + i16::from(self.xy) * i16::from(child.yy);
        let yx =
            i16::from(self.yx) * i16::from(child.xx) + i16::from(self.yy) * i16::from(child.yx);
        let yy =
            i16::from(self.yx) * i16::from(child.xy) + i16::from(self.yy) * i16::from(child.yy);
        RouteAffine {
            xx: xx as i8,
            xy: xy as i8,
            yx: yx as i8,
            yy: yy as i8,
            tx: i128::from(self.xx) * child.tx + i128::from(self.xy) * child.ty + self.tx,
            ty: i128::from(self.yx) * child.tx + i128::from(self.yy) * child.ty + self.ty,
        }
    }

    fn apply(&self, x: i64, y: i64) -> (i128, i128) {
        let (x, y) = (i128::from(x), i128::from(y));
        (
            i128::from(self.xx) * x + i128::from(self.xy) * y + self.tx,
            i128::from(self.yx) * x + i128::from(self.yy) * y + self.ty,
        )
    }
}

/// Candidate net names for `layout route --all`: every schematic net
/// name from the three GUI sources, read from the IR (see
/// [`execute_layout_route`] for the sources and the divergences this
/// simplification forces): non-empty stored instance terminals
/// (pin-terminal nets), each wire's net (its first non-empty endpoint
/// terminal, the GUI `SceneWire::net` rule for named endpoints), and
/// net-label names. Empty names are dropped, as in the GUI.
fn layout_route_candidate_nets(schematic: &icstudio_schematic::Schematic) -> BTreeSet<String> {
    fn insert(names: &mut BTreeSet<String>, name: &str) {
        if !name.is_empty() {
            names.insert(name.to_string());
        }
    }
    fn stored_terminal<'a>(
        schematic: &'a icstudio_schematic::Schematic,
        pin: &icstudio_schematic::PinRef,
    ) -> &'a str {
        schematic
            .instances()
            .get(&pin.instance)
            .and_then(|instance| instance.terminals().get(pin.pin))
            .map(String::as_str)
            .unwrap_or("")
    }
    let mut names = BTreeSet::new();
    for instance in schematic.instances().values() {
        for terminal in instance.terminals() {
            insert(&mut names, terminal);
        }
    }
    for wire in schematic.wires() {
        let from = stored_terminal(schematic, &wire.from);
        let to = stored_terminal(schematic, &wire.to);
        insert(&mut names, if !from.is_empty() { from } else { to });
    }
    for label in schematic.labels() {
        insert(&mut names, &label.net);
    }
    names
}

/// Partitions `candidates` into attempted and skipped nets against
/// the flattened shapes, mirroring the GUI
/// `enumerate_associated_route_nets`: associated shapes are those
/// whose labels contain the net name ([`FlatRouteShape::has_label`]),
/// read in `ShapeKey` order; terminals are their distinct centres
/// snapped to `grid`, deduplicated in first-seen order. A candidate
/// with no associated shape is neither attempted nor skipped; one
/// with shapes but fewer than two distinct snapped centres is
/// skipped (named in the output, never attempted, and its shapes
/// stay ordinary obstacles in the top cell).
fn enumerate_layout_route_nets(
    flat: &[FlatRouteShape],
    top_cell: &str,
    candidates: &BTreeSet<String>,
    grid: i64,
) -> LayoutRouteEnumeration {
    fn shape_key_order(flat: &[FlatRouteShape], a: &usize, b: &usize) -> std::cmp::Ordering {
        flat[*a]
            .instance_path
            .cmp(&flat[*b].instance_path)
            .then_with(|| flat[*a].shape_index.cmp(&flat[*b].shape_index))
    }
    let mut enumeration = LayoutRouteEnumeration {
        attempted: Vec::new(),
        skipped: Vec::new(),
    };
    for name in candidates {
        let mut associated: Vec<usize> = flat
            .iter()
            .enumerate()
            .filter(|(_, shape)| shape.has_label(name))
            .map(|(index, _)| index)
            .collect();
        if associated.is_empty() {
            continue;
        }
        associated.sort_by(|a, b| shape_key_order(flat, a, b));
        let mut terminals: Vec<(i64, i64)> = Vec::new();
        for &index in &associated {
            let terminal = route_snap_point(flat[index].center, grid);
            if !terminals.contains(&terminal) {
                terminals.push(terminal);
            }
        }
        if terminals.len() < 2 {
            enumeration.skipped.push(name.clone());
        } else {
            let top_shape_indices = associated
                .iter()
                .filter(|&&index| flat[index].defining_cell == top_cell)
                .map(|&index| flat[index].shape_index)
                .collect();
            enumeration.attempted.push(AssociatedLayoutRouteNet {
                name: name.clone(),
                terminals,
                shape_indices: associated,
                top_shape_indices,
            });
        }
    }
    enumeration
}

/// Number of distinct snapped centres among the shapes associated
/// with `net` (zero when none are): the count the single-net
/// fewer-than-two-terminals error names.
fn layout_route_net_terminal_count(flat: &[FlatRouteShape], net: &str, grid: i64) -> usize {
    flat.iter()
        .filter(|shape| shape.has_label(net))
        .map(|shape| route_snap_point(shape.center, grid))
        .collect::<BTreeSet<_>>()
        .len()
}

/// One coordinate snapped to the nearest multiple of `step`:
/// ties (exactly half a step) round toward positive infinity. A
/// non-positive step leaves the value unchanged. Mirrors the GUI
/// layout edit `snap_dbu`.
fn route_snap_dbu(value: i64, step: i64) -> i64 {
    if step <= 0 {
        return value;
    }
    let remainder = value.rem_euclid(step);
    let down = value - remainder;
    if remainder * 2 < step {
        down
    } else {
        down.checked_add(step).unwrap_or(i64::MAX)
    }
}

/// Both coordinates of a point snapped with [`route_snap_dbu`]
/// (mirrors the GUI `snap_point`).
fn route_snap_point(point: (i64, i64), step: i64) -> (i64, i64) {
    (route_snap_dbu(point.0, step), route_snap_dbu(point.1, step))
}

/// The named absent-selection error for one `layout route` stack,
/// mirroring the GUI `routing_stack` absent-active-layer shape with
/// CLI wording: `selected` is the selected layer number, or the
/// `layer/datatype` pair for an explicit `--layer` selection.
fn layout_route_absent_layer_message(
    layout: &icstudio_project::Layout,
    present: &BTreeSet<(u16, u16)>,
    selected: &str,
) -> String {
    if present.is_empty() {
        return format!(
            "layout route: layer {selected} is absent from layout '{}' \
             (the layout has no shapes, so no routing stack can be built); \
             add a shape on the selected layer first",
            layout.name
        );
    }
    let list = present
        .iter()
        .map(|(layer, datatype)| format!("{layer}/{datatype}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "layout route: layer {selected} is absent from layout '{}'; \
         no routing stack including it can be built (present: {list}); \
         pick a layer present in the layout",
        layout.name
    )
}

/// Builds the `layout route` routing stack for `layout` selected-first:
/// `selected` (the `--layer` selection, when given) becomes `stack[0]`
/// after resolution against the layout, otherwise `fallback_active`
/// (the first terminal shape's pair; see [`execute_layout_route`])
/// does, mirroring the GUI `routing_stack` rules over the whole
/// layout either way: every distinct `(layer, datatype)` pair present
/// on any shape in any cell, deduplicated by layer *number* keeping
/// the smallest datatype for a layer (except the first pair, whose
/// datatype always wins), capped at [`ROUTE_MAX_STACK_LAYERS`]
/// entries including the first pair. Preferred directions alternate
/// Horizontal/Vertical by stack index.
///
/// A bare selected layer number resolves to the smallest datatype
/// present for that layer (the first present pair with the layer
/// number, in sorted order); an explicit selected pair must be
/// present exactly — a layer number present only with other
/// datatypes does not satisfy it. An absent selection is the named
/// error from [`layout_route_absent_layer_message`].
fn layout_route_stack(
    layout: &icstudio_project::Layout,
    selected: Option<LayoutRouteLayerSelection>,
    fallback_active: (u16, u16),
) -> Result<Vec<RoutingLayer>, String> {
    let mut present: BTreeSet<(u16, u16)> = BTreeSet::new();
    for cell in layout.cells.values() {
        for shape in &cell.shapes {
            present.insert((shape.layer, shape.datatype));
        }
    }
    let active = match selected {
        None => fallback_active,
        Some(LayoutRouteLayerSelection::Pair(layer, datatype)) => {
            if !present.contains(&(layer, datatype)) {
                return Err(layout_route_absent_layer_message(
                    layout,
                    &present,
                    &format!("{layer}/{datatype}"),
                ));
            }
            (layer, datatype)
        }
        Some(LayoutRouteLayerSelection::Layer(layer)) => {
            match present.iter().copied().find(|pair| pair.0 == layer) {
                Some(pair) => pair,
                None => {
                    return Err(layout_route_absent_layer_message(
                        layout,
                        &present,
                        &layer.to_string(),
                    ));
                }
            }
        }
    };
    let mut seen_layers: BTreeSet<u16> = BTreeSet::from([active.0]);
    let mut stack = vec![RoutingLayer {
        layer: active.0,
        datatype: active.1,
        preferred_direction: PreferredDirection::Horizontal,
    }];
    for &(layer, datatype) in &present {
        if stack.len() >= ROUTE_MAX_STACK_LAYERS {
            break;
        }
        if !seen_layers.insert(layer) {
            continue;
        }
        stack.push(RoutingLayer {
            layer,
            datatype,
            preferred_direction: if stack.len() % 2 == 0 {
                PreferredDirection::Horizontal
            } else {
                PreferredDirection::Vertical
            },
        });
    }
    Ok(stack)
}

/// Router options for one `layout route` stack with `active` as the
/// terminal layer and the typed `options`, mirroring the GUI
/// `route_options_for_stack_with` exactly: a one-layer stack takes
/// the legacy options (empty `layers`, `vias: []`, `via_cost: 0`, so
/// the typed via cost is ignored there); a larger stack passes the
/// stack through with one via for each pair of consecutive layers,
/// in stack order (`size` is the typed width, `spacing` the typed
/// clearance, cost the typed via cost whenever the via list is
/// non-empty).
fn layout_route_router_options(
    active: (u16, u16),
    stack: &[RoutingLayer],
    options: &LayoutRouteOptions,
) -> RouterOptions {
    let vias: Vec<ViaSpec> = stack
        .windows(2)
        .map(|pair| ViaSpec {
            from_layer: pair[0].layer,
            to_layer: pair[1].layer,
            size: options.width,
            spacing: options.clearance,
        })
        .collect();
    let (via_cost, layers) = if vias.is_empty() {
        (0, Vec::new())
    } else {
        (options.via_cost, stack.to_vec())
    };
    RouterOptions {
        layer: active.0,
        datatype: active.1,
        layers,
        vias,
        via_cost,
        grid: options.grid,
        width: options.width,
        clearance: options.clearance,
        bend_penalty: ROUTE_BEND_PENALTY,
        max_expansions: ROUTE_MAX_EXPANSIONS,
        max_ripup_iterations: options.ripup_iterations,
    }
}

/// `lef inspect|emit|technology --input FILE [--output FILE] [--name NAME]`.
///
/// LEF is parsed and emitted as a standalone file surface only: this group
/// takes no `--path` and stores nothing in a project. Project storage is
/// the separate `technology` group (see `technology_command`), which stores
/// a parsed LEF library under a name but does not attach it to any library
/// or cell; LEF also reaches layouts only as the
/// `layout import --format def --lef` companion.
///
/// `lef technology` is a read-only conversion surface only: it builds the
/// technology view in memory, prints it, and stores nothing -- no project
/// technology is attached or persisted. The view is the local
/// `icstudio_project` (`lefdef`) [`icstudio_project::Technology`] type, not
/// `icstudio_pdk::Technology`: as the `lefdef` crate documentation states,
/// the `icstudio-pdk` crate owns the canonical PDK `Technology` type, but
/// it depends on `icstudio-project`, so `icstudio-project` cannot import
/// it without a cycle; the local type mirrors its layer-purpose/GDS shape.
/// Per [`icstudio_project::LefLibrary::to_technology`], routing layers get
/// purpose `"drawing"` and cut layers `"cut"`, `MASTERSLICE` layers are
/// excluded, and included layers are numbered in LEF file order with
/// `gds_layer` starting at 1 and `gds_datatype` equal to the zero-based
/// position among included layers. `--name` supplies the technology name
/// and defaults to `"lef"` when omitted; an empty `--name ""` is a named
/// usage error (`lef technology --name requires a non-empty value`),
/// decided here rather than passing an empty name downstream, matching
/// the sibling commands' discipline of rejecting malformed option values
/// at parse time (like `take_option` rejecting a missing or `--`-prefixed
/// value). `lef technology` prints one bounded JSON line (see
/// [`lef_technology_json`]).
///
/// `lef inspect` prints one bounded JSON line (see [`lef_summary_json`]).
/// `lef emit` serializes the parsed library with
/// [`icstudio_project::write_lef`] and writes it to `--output` resolved like
/// the other CLI outputs (`resolve(root, --output)`, parent directories
/// created, existing file truncated/replaced, mirroring `layout export`
/// and `results export`); on success it prints one bounded JSON line
/// `{"output":<as given>,"bytes":N,"layers":N,"vias":N,"macros":N}` with the
/// exact layer/via/macro counts. Serialization happens before anything is
/// written, so a `write_lef` failure (`cannot emit lef library '<input>':
/// ...`) writes nothing.
fn lef_command(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("lef requires a subcommand"));
    }
    let subcommand = args.remove(0);
    match subcommand.as_str() {
        "inspect" => {
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("lef inspect requires --input"))?;
            require_empty(args)?;
            let library = load_lef_library(root, &input)?;
            writeln!(out, "{}", lef_summary_json(&library))?;
            Ok(())
        }
        "technology" => {
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("lef technology requires --input"))?;
            let name = match take_option(args, "--name")? {
                Some(name) if name.is_empty() => {
                    return Err(usage("lef technology --name requires a non-empty value"));
                }
                Some(name) => name,
                None => "lef".to_string(),
            };
            require_empty(args)?;
            let library = load_lef_library(root, &input)?;
            let technology = library.to_technology(name);
            writeln!(out, "{}", lef_technology_json(&technology))?;
            Ok(())
        }
        "emit" => {
            let input =
                take_option(args, "--input")?.ok_or_else(|| usage("lef emit requires --input"))?;
            let output = take_option(args, "--output")?
                .ok_or_else(|| usage("lef emit requires --output"))?;
            require_empty(args)?;
            let library = load_lef_library(root, &input)?;
            let text = icstudio_project::write_lef(&library).map_err(|error| {
                CliError::Failure(format!("cannot emit lef library '{input}': {error}"))
            })?;
            let destination = resolve(root, &output);
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| {
                    CliError::Failure(format!("cannot write lef library '{output}': {error}"))
                })?;
            }
            std::fs::write(&destination, &text).map_err(|error| {
                CliError::Failure(format!("cannot write lef library '{output}': {error}"))
            })?;
            writeln!(
                out,
                "{{\"output\":{},\"bytes\":{},\"layers\":{},\"vias\":{},\"macros\":{}}}",
                json_string(&output),
                text.len(),
                library.layers.len(),
                library.vias.len(),
                library.macros.len()
            )?;
            Ok(())
        }
        other => Err(usage(format!("unknown lef command '{other}'"))),
    }
}

/// Reads and parses a standalone LEF library file named as the user gave it:
/// `cannot read lef library '<input>': ...` when the file cannot be read and
/// `invalid lef library '<input>': ...` when it does not parse.
fn load_lef_library(root: &Path, input: &str) -> Result<icstudio_project::LefLibrary, CliError> {
    let text = read_input_text(root, root, input, "lef library")?;
    icstudio_project::parse_lef(&text)
        .map_err(|error| CliError::Failure(format!("invalid lef library '{input}': {error}")))
}

/// Bounded LEF inspect JSON (one line):
/// `{"version":string|null,"busbitchars":...,"dividerchar":...,
/// "dbuPerMicron":int,"layerCount":int,
/// "layers":[{"name":...,"type":"ROUTING"|"CUT"|"MASTERSLICE"}...],
/// "viaCount":int,"vias":[name...],"macroCount":int,
/// "macros":[{"name":...,"class":string|null,"size":[w,h]|null,
/// "site":string|null,"obsCount":int}...]}`
/// where `type` is the LEF keyword from
/// [`icstudio_project::LefLayerType::as_str`]. Lists are capped at
/// [`MAX_SUMMARY_ENTRIES`] entries; the counts are always exact, so any
/// truncation is visible by comparing a count with its list length.
fn lef_summary_json(library: &icstudio_project::LefLibrary) -> String {
    let layers = library
        .layers
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|layer| {
            format!(
                "{{\"name\":{},\"type\":{}}}",
                json_string(&layer.name),
                json_string(layer.layer_type.as_str())
            )
        })
        .collect::<Vec<_>>();
    let vias = library
        .vias
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|via| json_string(&via.name))
        .collect::<Vec<_>>();
    let macros = library
        .macros
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|mac| {
            let size = match mac.size {
                Some((width, height)) => {
                    format!("[{},{}]", json_number(width), json_number(height))
                }
                None => "null".to_string(),
            };
            format!(
                "{{\"name\":{},\"class\":{},\"size\":{size},\"site\":{},\"obsCount\":{}}}",
                json_string(&mac.name),
                lef_optional_string_json(mac.class.as_deref()),
                lef_optional_string_json(mac.site.as_deref()),
                mac.obs.len()
            )
        })
        .collect::<Vec<_>>();
    format!(
        "{{\"version\":{},\"busbitchars\":{},\"dividerchar\":{},\"dbuPerMicron\":{},\
\"layerCount\":{},\"layers\":[{}],\"viaCount\":{},\"vias\":[{}],\"macroCount\":{},\
\"macros\":[{}]}}",
        lef_optional_string_json(library.version.as_deref()),
        json_string(&library.busbitchars),
        json_string(&library.dividerchar),
        library.dbu_per_micron,
        library.layers.len(),
        layers.join(","),
        library.vias.len(),
        vias.join(","),
        library.macros.len(),
        macros.join(",")
    )
}

/// Bounded LEF technology JSON (one line), the read-only print surface for
/// the local `lefdef` [`icstudio_project::Technology`] view built by
/// [`icstudio_project::LefLibrary::to_technology`] (not the canonical
/// `icstudio_pdk::Technology`; see [`lef_command`]):
/// `{"name":...,"dbuPerMicron":int,"layerCount":int,
/// "layers":[{"name":...,"purpose":"drawing"|"cut","gdsLayer":int,
/// "gdsDatatype":int,"type":"ROUTING"|"CUT"}...]}`
/// where `type` is the LEF keyword from
/// [`icstudio_project::LefLayerType::as_str`]. Routing layers carry purpose
/// `"drawing"` and cut layers `"cut"`; `MASTERSLICE` layers never appear
/// (excluded by `to_technology`). The `layers` list is capped at
/// [`MAX_SUMMARY_ENTRIES`] entries; `layerCount` is always the exact
/// included-layer count, so any truncation is visible by comparing the
/// count with the list length.
fn lef_technology_json(technology: &icstudio_project::Technology) -> String {
    let layers = technology
        .layers
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|layer| {
            format!(
                "{{\"name\":{},\"purpose\":{},\"gdsLayer\":{},\"gdsDatatype\":{},\"type\":{}}}",
                json_string(&layer.name),
                json_string(&layer.purpose),
                layer.gds_layer,
                layer.gds_datatype,
                json_string(layer.layer_type.as_str())
            )
        })
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"dbuPerMicron\":{},\"layerCount\":{},\"layers\":[{}]}}",
        json_string(&technology.name),
        technology.dbu_per_micron,
        technology.layers.len(),
        layers.join(",")
    )
}

/// A LEF optional string as a JSON string, or `null` when absent.
fn lef_optional_string_json(value: Option<&str>) -> String {
    value.map(json_string).unwrap_or_else(|| "null".to_string())
}

/// `technology import|list|show|export|update|attached --path PATH ...`.
///
/// Bounds: storage only. A stored technology is not attached to any library
/// or cell yet. Storing via `import` is create-only (a duplicate import is
/// refused and leaves the stored file unchanged); updating via `update` is
/// revision-checked against the technology's `<name>.rev` sidecar (created
/// at revision 1 by `import`; see
/// [`icstudio_project::TechnologyStore::save_at`]). The `.lef`/`.rev` pair
/// is renamed `.lef` first, then `.rev`, with no journal in this slice, so
/// an interruption between the renames can leave the pair inconsistent.
/// The stored bytes are the canonical [`icstudio_project::write_lef`]
/// re-emission of the parsed library, not the original file text.
///
/// `technology import` reads and parses the LEF file first (the
/// [`load_lef_library`] errors: `cannot read lef library '<input>': ...` /
/// `invalid lef library '<input>': ...`), so a missing or malformed input
/// stores nothing; it then stores through
/// [`icstudio_project::TechnologyStore::save_new`], so a clobber is the
/// named `technology '<name>' already exists` error and also stores
/// nothing. On success it prints one bounded JSON line
/// `{"name":...,"layers":N,"vias":N,"macros":N,"dbuPerMicron":N}` with the
/// exact counts of the stored library (the canonical stored bytes re-parse
/// to the same library, so these are the stored counts).
///
/// `technology update` reads and parses the LEF file first (the same
/// [`load_lef_library`] errors, before any store access), then saves
/// through [`icstudio_project::TechnologyStore::save_at`], so an unknown
/// name is the named `unknown technology '<name>'` error and a stale
/// `--expected-revision` is `revision conflict: expected N, current M`;
/// neither writes anything. A missing `--expected-revision`, or a
/// non-integer one, is a usage error like `layout patch`'s. On success it
/// prints one bounded JSON line
/// `{"name":...,"revision":N,"layers":N,"vias":N,"macros":N,"dbuPerMicron":N}`
/// mirroring the `import` summary plus the new revision.
///
/// `technology list` prints `{"technologies":[{"name":...},...]}` sorted,
/// mirroring the `layout list` shape. `technology show` prints the same
/// bounded summary as `lef inspect` (see [`lef_summary_json`]).
/// `technology export` serializes the stored library with
/// [`icstudio_project::write_lef`] before writing anything, then
/// truncates/replaces `--output` (parent directories created, mirroring
/// `lef emit`/`layout export`) and prints one bounded JSON line
/// `{"name":...,"output":<as given>,"bytes":N,"layers":N,"vias":N,"macros":N}`.
///
/// `technology attached` is read-only: it prints the uniform
/// `{"attached":...,"exists":bool}` shape the MCP `technology.attached`
/// tool returns. It reads the `attachedTechnology` session record from
/// `<path>/.icstudio/workspace.json` -- the exact location the GUI
/// workbench resolves under a project (`workspace_path` in
/// `icstudio-ui`'s workspace module) -- and resolves existence with
/// [`icstudio_project::TechnologyStore::list`]. Bounds: this is a
/// project/workspace-session attachment record only. It is NOT a
/// per-library or per-cell attachment, it never enters the
/// authoritative project model, and no engine or library consumes
/// it. Nothing is modified or written.
///
/// Only the `attachedTechnology` key is extracted, mirroring the MCP
/// deviation: the dock layout, `schemaVersion`, and the other
/// session fields are not validated here (the GUI
/// `WorkspaceFile::parse` validates all of them), so this command
/// never re-implements the GUI workspace parser. Field semantics
/// mirror that parser exactly: a missing workspace file, or an
/// absent, null, or empty/whitespace-only `attachedTechnology`,
/// loads as `{"attached":null,"exists":false}` (a missing file is a
/// success, mirroring MCP: no file means no session ever attached
/// anything); a non-blank name is reported verbatim. A workspace
/// file that cannot be read (other than not-found), is not valid
/// JSON, is not a JSON object, or carries a non-string
/// `attachedTechnology` is a named failure, reusing the MCP/GUI
/// loader wording -- `cannot read '<path>': ...`,
/// `<path>: invalid workspace JSON: ...`, `<path>: workspace is not
/// an object`, and `<path>: attachedTechnology is not a string` --
/// carried as a [`CliError::Failure`], so on stderr it appears in the
/// usual CLI form `icstudio: <path>: ...` with exit status 1 and no
/// usage text. A store-listing failure is likewise a named failure
/// with the store's own wording. `exists` is `false` (still a
/// success, the GUI's attached/(missing) indicator analogue) when
/// the named technology is no longer stored on disk.
fn technology_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("technology requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("technology requires --path"))?;
    match subcommand.as_str() {
        "import" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("technology import requires --name"))?;
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("technology import requires --input"))?;
            require_empty(args)?;
            // Read and parse first, so a missing or malformed input (and a
            // duplicate name, refused by the store) stores nothing.
            let library = load_lef_library(root, &input)?;
            icstudio_project::TechnologyStore::save_new(&path, &name, &library)?;
            writeln!(
                out,
                "{{\"name\":{},\"layers\":{},\"vias\":{},\"macros\":{},\"dbuPerMicron\":{}}}",
                json_string(&name),
                library.layers.len(),
                library.vias.len(),
                library.macros.len(),
                library.dbu_per_micron
            )?;
            Ok(())
        }
        "list" => {
            require_empty(args)?;
            let mut entries = Vec::new();
            for name in icstudio_project::TechnologyStore::list(&path)? {
                entries.push(format!("{{\"name\":{}}}", json_string(&name)));
            }
            writeln!(out, "{{\"technologies\":[{}]}}", entries.join(","))?;
            Ok(())
        }
        "show" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("technology show requires --name"))?;
            require_empty(args)?;
            // A missing name is the store's named `unknown technology
            // '<name>'` error.
            let library = icstudio_project::TechnologyStore::open(&path, &name)?;
            writeln!(out, "{}", lef_summary_json(&library))?;
            Ok(())
        }
        "export" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("technology export requires --name"))?;
            let output = take_option(args, "--output")?
                .ok_or_else(|| usage("technology export requires --output"))?;
            require_empty(args)?;
            // Same named error as `technology show` for an unknown
            // technology (nothing is written on that path).
            let library = icstudio_project::TechnologyStore::open(&path, &name)?;
            // Serialize before writing anything, as `lef emit` does.
            let text = icstudio_project::write_lef(&library).map_err(|error| {
                CliError::Failure(format!("cannot emit lef library '{name}': {error}"))
            })?;
            // Overwrite policy: like `lef emit` and `layout export`, the
            // destination is `resolve(root, --output)` written with
            // `std::fs::write`, which truncates and replaces any existing
            // file (parent directories are created first).
            let destination = resolve(root, &output);
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| {
                    CliError::Failure(format!("cannot write lef library '{output}': {error}"))
                })?;
            }
            std::fs::write(&destination, &text).map_err(|error| {
                CliError::Failure(format!("cannot write lef library '{output}': {error}"))
            })?;
            writeln!(
                out,
                "{{\"name\":{},\"output\":{},\"bytes\":{},\"layers\":{},\"vias\":{},\"macros\":{}}}",
                json_string(&name),
                json_string(&output),
                text.len(),
                library.layers.len(),
                library.vias.len(),
                library.macros.len()
            )?;
            Ok(())
        }
        "update" => {
            let name = take_option(args, "--name")?
                .ok_or_else(|| usage("technology update requires --name"))?;
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("technology update requires --input"))?;
            let expected_revision = required_expected_revision(args, "technology update")?;
            require_empty(args)?;
            // Read and parse first, before any store access, so a missing
            // or malformed input leaves the stored technology unchanged.
            let library = load_lef_library(root, &input)?;
            let revision = icstudio_project::TechnologyStore::save_at(
                &path,
                &name,
                expected_revision,
                &library,
            )?;
            writeln!(
                out,
                "{{\"name\":{},\"revision\":{},\"layers\":{},\"vias\":{},\"macros\":{},\"dbuPerMicron\":{}}}",
                json_string(&name),
                revision,
                library.layers.len(),
                library.vias.len(),
                library.macros.len(),
                library.dbu_per_micron
            )?;
            Ok(())
        }
        "attached" => {
            require_empty(args)?;
            match attached_technology_name(&path)? {
                None => writeln!(out, "{{\"attached\":null,\"exists\":false}}")?,
                Some(name) => {
                    // A store-listing failure is the store's named
                    // error, via the `TechnologyStoreError` conversion.
                    let exists = icstudio_project::TechnologyStore::list(&path)?.contains(&name);
                    writeln!(
                        out,
                        "{{\"attached\":{},\"exists\":{}}}",
                        json_string(&name),
                        exists
                    )?;
                }
            }
            Ok(())
        }
        other => Err(usage(format!("unknown technology command '{other}'"))),
    }
}

/// The stored-technology name recorded as attached in the workspace
/// session of `project`, read from `<project>/.icstudio/workspace.json`
/// (the GUI workbench's `workspace_path` convention).
///
/// `None` when the workspace file is missing, or its
/// `attachedTechnology` key is absent, null, or an
/// empty/whitespace-only string; a non-blank name is returned
/// verbatim. Only that key is extracted -- no `schemaVersion`, dock,
/// or other session-field validation (see [`technology_command`]).
/// Read and parse failures are named [`CliError::Failure`]s reusing
/// the MCP/GUI loader wording (`cannot read '<path>': ...`,
/// `<path>: invalid workspace JSON: ...`, `<path>: workspace is not
/// an object`, `<path>: attachedTechnology is not a string`).
fn attached_technology_name(project: &Path) -> Result<Option<String>, CliError> {
    let path = project.join(".icstudio").join("workspace.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::Failure(format!(
                "cannot read '{}': {error}",
                path.display()
            )));
        }
    };
    let value = icstudio_platform::json::parse(&text).map_err(|error| {
        CliError::Failure(format!(
            "{}: invalid workspace JSON: {error}",
            path.display()
        ))
    })?;
    if !matches!(value, JsonValue::Object(_)) {
        return Err(CliError::Failure(format!(
            "{}: workspace is not an object",
            path.display()
        )));
    }
    match value.get("attachedTechnology") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => match other.as_str() {
            Some(name) if !name.trim().is_empty() => Ok(Some(name.to_string())),
            Some(_) => Ok(None),
            None => Err(CliError::Failure(format!(
                "{}: attachedTechnology is not a string",
                path.display()
            ))),
        },
    }
}

/// Maximum violation entries in one bounded DRC summary (as in the MCP tool).
const MAX_DRC_VIOLATIONS: usize = 32;

/// `drc run --path PATH --layout NAME --rules FILE [--persist]`.
fn drc_command(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("drc requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("drc requires --path"))?;
    match subcommand.as_str() {
        "run" => {
            let layout_name =
                take_option(args, "--layout")?.ok_or_else(|| usage("drc run requires --layout"))?;
            let rules =
                take_option(args, "--rules")?.ok_or_else(|| usage("drc run requires --rules"))?;
            let persist = take_flag(args, "--persist");
            require_empty(args)?;
            let (layout, layout_bytes) = load_stored_layout(&path, &layout_name)?;
            let deck_text = read_input_text(root, &path, &rules, "rules")?;
            let deck = icstudio_drc::RuleDeck::compile(&deck_text).map_err(|error| {
                CliError::Failure(format!("invalid rules '{rules}': {}", error.0))
            })?;
            let report = icstudio_drc::run(&layout, &deck)?;
            let mut body = drc_summary_json(&report);
            if persist {
                let run_id = drc_run_identity(&layout_name, &deck_text, &layout_bytes);
                persist_report(&path, "drc", &run_id, &report.to_json())?;
                body = append_json_member(&body, "persistedRun", &json_string(&run_id));
            }
            writeln!(out, "{body}")?;
            Ok(())
        }
        other => Err(usage(format!("unknown drc command '{other}'"))),
    }
}

/// Bounded DRC summary JSON, mirroring the MCP `drc.run` tool.
fn drc_summary_json(report: &icstudio_drc::DrcReport) -> String {
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for violation in &report.violations {
        *counts.entry(violation.rule.as_str()).or_default() += 1;
    }
    let by_rule = counts
        .iter()
        .map(|(rule, count)| format!("{}:{count}", json_string(rule)))
        .collect::<Vec<_>>()
        .join(",");
    let violations = report
        .violations
        .iter()
        .take(MAX_DRC_VIOLATIONS)
        .map(icstudio_drc::Violation::to_json)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"layout\":{},\"checkedRules\":{},\"checkedShapes\":{},\"violationCount\":{},\"byRule\":{{{by_rule}}},\"violations\":[{violations}]}}",
        json_string(&report.layout),
        report.checked_rules,
        report.checked_shapes,
        report.violations.len()
    )
}

/// Deterministic DRC run id, as in the MCP gateway.
fn drc_run_identity(layout: &str, deck: &str, layout_bytes: &[u8]) -> String {
    let mut input = Vec::with_capacity(deck.len() + layout_bytes.len());
    input.extend_from_slice(deck.as_bytes());
    input.extend_from_slice(layout_bytes);
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-drc-{}", &digest[..8])
}

/// `lvs run --path PATH --layout NAME --schematic NAME --rules FILE [--persist]`.
fn lvs_command(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("lvs requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("lvs requires --path"))?;
    match subcommand.as_str() {
        "run" => {
            let layout_name =
                take_option(args, "--layout")?.ok_or_else(|| usage("lvs run requires --layout"))?;
            let schematic_name = take_option(args, "--schematic")?
                .ok_or_else(|| usage("lvs run requires --schematic"))?;
            let rules =
                take_option(args, "--rules")?.ok_or_else(|| usage("lvs run requires --rules"))?;
            let persist = take_flag(args, "--persist");
            require_empty(args)?;
            let (layout, layout_bytes) = load_stored_layout(&path, &layout_name)?;
            let schematic = open_stored_schematic(&path, &schematic_name)?;
            let schematic_bytes = icstudio_schematic::SchematicCodec::serialize(&schematic)
                .map_err(|error| CliError::Failure(error.0))?
                .into_bytes();
            let library = icstudio_spice::schematic_library(&path)?;
            let netlist = icstudio_schematic::netlist(&schematic, &library)?;
            let deck_text = read_input_text(root, &path, &rules, "rules")?;
            let deck = icstudio_lvs::RuleDeck::compile(&deck_text).map_err(|error| {
                CliError::Failure(format!("invalid rules '{rules}': {}", error.0))
            })?;
            let report = icstudio_lvs::run(&layout, &netlist, &deck)?;
            let mut body = report.summary_json_with(icstudio_lvs::MAX_SUMMARY_MISMATCHES);
            if persist {
                let run_id = lvs_run_identity(
                    &layout_name,
                    &schematic_name,
                    &layout_bytes,
                    &schematic_bytes,
                    &deck_text,
                );
                persist_report(&path, "lvs", &run_id, &report.to_json())?;
                body = append_json_member(&body, "persistedRun", &json_string(&run_id));
            }
            writeln!(out, "{body}")?;
            Ok(())
        }
        other => Err(usage(format!("unknown lvs command '{other}'"))),
    }
}

/// Deterministic LVS run id, as in the MCP gateway.
fn lvs_run_identity(
    layout: &str,
    schematic: &str,
    layout_bytes: &[u8],
    schematic_bytes: &[u8],
    deck: &str,
) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + schematic_bytes.len() + deck.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(schematic_bytes);
    input.extend_from_slice(deck.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-{schematic}-lvs-{}", &digest[..8])
}

/// `pex run --path PATH --layout NAME --rules FILE [--schematic NAME] [--persist]`.
fn pex_command(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("pex requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("pex requires --path"))?;
    match subcommand.as_str() {
        "run" => {
            let layout_name =
                take_option(args, "--layout")?.ok_or_else(|| usage("pex run requires --layout"))?;
            let rules =
                take_option(args, "--rules")?.ok_or_else(|| usage("pex run requires --rules"))?;
            let schematic_name = take_option(args, "--schematic")?;
            let persist = take_flag(args, "--persist");
            require_empty(args)?;
            let (layout, layout_bytes) = load_stored_layout(&path, &layout_name)?;
            let mut schematic_bytes = None;
            let mut netlist = None;
            if let Some(name) = &schematic_name {
                let schematic = open_stored_schematic(&path, name)?;
                let bytes = icstudio_schematic::SchematicCodec::serialize(&schematic)
                    .map_err(|error| CliError::Failure(error.0))?
                    .into_bytes();
                let library = icstudio_spice::schematic_library(&path)?;
                let flattened = icstudio_schematic::netlist(&schematic, &library)?;
                schematic_bytes = Some(bytes);
                netlist = Some(flattened);
            }
            let deck_text = read_input_text(root, &path, &rules, "rules")?;
            let deck = icstudio_pex::PexRuleDeck::compile(&deck_text).map_err(|error| {
                CliError::Failure(format!("invalid rules '{rules}': {}", error.0))
            })?;
            let result = icstudio_pex::extract(&layout, &deck)?;
            let mut body = result.summary_json_with(icstudio_pex::MAX_SUMMARY_NETS);
            if persist {
                let run_id =
                    pex_run_identity(&layout_bytes, &deck_text, schematic_bytes.as_deref());
                persist_report(&path, "pex", &run_id, &result.to_json())?;
                body = append_json_member(&body, "persistedRun", &json_string(&run_id));
                if let Some(netlist) = &netlist {
                    let annotated = icstudio_pex::back_annotate(netlist, &result)?;
                    let text = icstudio_netlist::SpiceWriter::canonical_text(&annotated)
                        .map_err(|error| CliError::Failure(error.0))?;
                    let directory = pex_run_directory(&path, &run_id);
                    std::fs::write(directory.join("backannotated.spice"), &text).map_err(
                        |error| {
                            CliError::Failure(format!(
                                "cannot write back-annotated netlist in '{}': {error}",
                                directory.display()
                            ))
                        },
                    )?;
                    let annotated_path = format!(".icstudio/pex/{run_id}/backannotated.spice");
                    body = append_json_member(
                        &body,
                        "backannotatedNetlist",
                        &json_string(&annotated_path),
                    );
                }
            }
            writeln!(out, "{body}")?;
            Ok(())
        }
        other => Err(usage(format!("unknown pex command '{other}'"))),
    }
}

/// Deterministic PEX run id, as in the MCP gateway.
fn pex_run_identity(layout_bytes: &[u8], deck: &str, schematic_bytes: Option<&[u8]>) -> String {
    let mut input = Vec::with_capacity(
        layout_bytes.len() + deck.len() + schematic_bytes.map_or(0, <[u8]>::len),
    );
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(deck.as_bytes());
    if let Some(bytes) = schematic_bytes {
        input.extend_from_slice(bytes);
    }
    icstudio_platform::evidence::fnv1a64(&input)
}

fn pex_run_directory(project: &Path, run_id: &str) -> PathBuf {
    project.join(".icstudio").join("pex").join(run_id)
}

/// Writes a full signoff report to `.icstudio/<kind>/<runId>/report.json`.
fn persist_report(project: &Path, kind: &str, run_id: &str, text: &str) -> Result<(), CliError> {
    let directory = project.join(".icstudio").join(kind).join(run_id);
    std::fs::create_dir_all(&directory).map_err(|error| {
        CliError::Failure(format!(
            "cannot create {kind} run directory '{}': {error}",
            directory.display()
        ))
    })?;
    let destination = directory.join("report.json");
    std::fs::write(&destination, text).map_err(|error| {
        CliError::Failure(format!(
            "cannot write {kind} report '{}': {error}",
            destination.display()
        ))
    })
}

/// Appends one raw-JSON member to a compact JSON object body.
fn append_json_member(body: &str, key: &str, raw_value: &str) -> String {
    let mut text = body.to_string();
    text.pop();
    text.push_str(&format!(",\"{}\":{}", escape(key), raw_value));
    text.push('}');
    text
}

/// Loads a stored layout, naming the missing layout and listing what exists.
fn load_stored_layout(
    project: &Path,
    name: &str,
) -> Result<(icstudio_project::Layout, Vec<u8>), CliError> {
    let available = icstudio_project::LayoutStore::list(project)?;
    if !available.iter().any(|candidate| candidate == name) {
        return Err(CliError::Failure(format!(
            "unknown layout '{name}'; available: {}",
            bounded_names(&available)
        )));
    }
    Ok(icstudio_project::LayoutStore::read(project, name)?)
}

/// Opens a stored schematic, naming the missing one and listing what exists.
fn open_stored_schematic(
    project: &Path,
    name: &str,
) -> Result<icstudio_schematic::Schematic, CliError> {
    let available = icstudio_schematic::SchematicStore::list(project)?;
    if !available.iter().any(|candidate| candidate == name) {
        return Err(CliError::Failure(format!(
            "unknown schematic '{name}'; available: {}",
            bounded_names(&available)
        )));
    }
    Ok(icstudio_schematic::SchematicStore::open(project, name)?)
}

/// Resolves a user-supplied input file: absolute paths as given, a relative
/// path under the project (`--path`) when it exists there, then under
/// `--project-root`. When neither exists the project-relative resolution is
/// returned so the error names the primary location.
fn resolve_input_path(root: &Path, project: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        return path;
    }
    let in_project = project.join(&path);
    if in_project.exists() {
        return in_project;
    }
    let in_root = root.join(&path);
    if in_root.exists() {
        return in_root;
    }
    in_project
}

/// Reads a rules or operations file named as the user gave it.
fn read_input_text(
    root: &Path,
    project: &Path,
    display: &str,
    label: &str,
) -> Result<String, CliError> {
    let file = resolve_input_path(root, project, display);
    std::fs::read_to_string(&file)
        .map_err(|error| CliError::Failure(format!("cannot read {label} '{display}': {error}")))
}

/// Reads a binary input file named as the user gave it, with the same
/// project-then-root resolution and `cannot read ...` error as
/// [`read_input_text`].
fn read_input_bytes(
    root: &Path,
    project: &Path,
    display: &str,
    label: &str,
) -> Result<Vec<u8>, CliError> {
    let file = resolve_input_path(root, project, display);
    std::fs::read(&file)
        .map_err(|error| CliError::Failure(format!("cannot read {label} '{display}': {error}")))
}

/// A required non-negative `--expected-revision` value.
fn required_expected_revision(args: &mut Vec<String>, command: &str) -> Result<u64, CliError> {
    let value = take_option(args, "--expected-revision")?
        .ok_or_else(|| usage(format!("{command} requires --expected-revision")))?;
    value.parse::<u64>().map_err(|_| {
        usage(format!(
            "--expected-revision requires a non-negative integer, found '{value}'"
        ))
    })
}

/// `schematic patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]`.
fn schematic_patch_command(
    root: &Path,
    path: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let name =
        take_option(args, "--name")?.ok_or_else(|| usage("schematic patch requires --name"))?;
    let expected_revision = required_expected_revision(args, "schematic patch")?;
    let ops = take_option(args, "--ops")?.ok_or_else(|| usage("schematic patch requires --ops"))?;
    let dry_run = take_flag(args, "--dry-run");
    require_empty(args)?;
    let text = read_input_text(root, path, &ops, "operations")?;
    let patch = parse_schematic_patch(&text, &ops)?;
    let schematic = open_stored_schematic(path, &name)?;
    if !dry_run && expected_revision != schematic.revision() {
        return Err(CliError::Failure(format!(
            "revision conflict: expected {expected_revision}, current {}",
            schematic.revision()
        )));
    }
    let patched = patch.apply(&schematic).map_err(|error| {
        CliError::Failure(format!(
            "invalid operations '{ops}': invalid patch for schematic '{name}': {}",
            error.0
        ))
    })?;
    if dry_run {
        let next = schematic
            .revision()
            .checked_add(1)
            .ok_or_else(|| CliError::Failure("schematic revision overflow".to_string()))?;
        let library = icstudio_spice::schematic_library(path)?;
        let flattened = icstudio_schematic::netlist(&patched, &library)?;
        writeln!(
            out,
            "{{\"dryRun\":true,\"describe\":{},\"revision\":{},\"nextRevision\":{next},\"netlist\":{}}}",
            json_string(&patch.describe()),
            schematic.revision(),
            schematic_patch_netlist_summary(&flattened)
        )?;
        return Ok(());
    }
    let saved = icstudio_schematic::SchematicStore::save(path, expected_revision, &patched)?;
    writeln!(
        out,
        "{{\"dryRun\":false,\"describe\":{},\"revision\":{}}}",
        json_string(&patch.describe()),
        saved.revision()
    )?;
    Ok(())
}

/// Bounded structural summary of a flattened netlist, as in the MCP dry run:
/// at most 32 flattened instances.
fn schematic_patch_netlist_summary(netlist: &icstudio_netlist::Netlist) -> String {
    const MAX_SUMMARY_INSTANCES: usize = 32;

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
        let ports = circuit
            .ports()
            .iter()
            .map(|port| json_string(port))
            .collect::<Vec<_>>();
        circuits.push(format!(
            "{{\"name\":{},\"ports\":[{}],\"instances\":[{}]}}",
            json_string(circuit.name()),
            ports.join(","),
            instances.join(",")
        ));
    }
    format!(
        "{{\"top\":{},\"truncated\":{truncated},\"circuits\":[{}]}}",
        json_string(netlist.top()),
        circuits.join(",")
    )
}

/// Parses a schematic operations file: a JSON array of the operation objects
/// the MCP `schematic.patch` tool accepts.
fn parse_schematic_patch(
    text: &str,
    display: &str,
) -> Result<icstudio_schematic::SchematicPatch, CliError> {
    let value = icstudio_platform::json::parse(text).map_err(|error| {
        CliError::Failure(format!("invalid operations '{display}': {}", error.0))
    })?;
    let items = value.as_array().ok_or_else(|| {
        CliError::Failure(format!(
            "invalid operations '{display}': JSON value is not an array"
        ))
    })?;
    let mut operations = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        operations.push(schematic_patch_operation(item, index).map_err(|message| {
            CliError::Failure(format!("invalid operations '{display}': {message}"))
        })?);
    }
    Ok(icstudio_schematic::SchematicPatch::new(operations))
}

fn schematic_patch_operation(
    json: &JsonValue,
    index: usize,
) -> Result<icstudio_schematic::PatchOp, String> {
    use icstudio_schematic::{Master, PatchOp};

    let context = format!("operation {index}");
    let op = patch_required_string(json, "op")?;
    let result = match op.as_str() {
        "add_instance" => {
            patch_reject_unknown_fields(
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
            let name = patch_required_string(json, "name")?;
            let master =
                Master::parse(&patch_required_string(json, "master")?).map_err(|error| error.0)?;
            let terminals = patch_string_array(json, "terminals")?;
            let model_or_value = patch_optional_string(json, "modelOrValue")?;
            let parameters = patch_optional_string_map(json, "parameters")?;
            PatchOp::add_instance(name, master, terminals, model_or_value, parameters)
                .map_err(|error| error.0)
        }
        "remove_instance" => {
            patch_reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_instance(patch_required_string(json, "name")?).map_err(|error| error.0)
        }
        "add_port" => {
            patch_reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::add_port(patch_required_string(json, "name")?).map_err(|error| error.0)
        }
        "remove_port" => {
            patch_reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_port(patch_required_string(json, "name")?).map_err(|error| error.0)
        }
        "set_parameter" => {
            patch_reject_unknown_fields(json, &["op", "name", "value"], &context)?;
            PatchOp::set_parameter(
                patch_required_string(json, "name")?,
                patch_required_string(json, "value")?,
            )
            .map_err(|error| error.0)
        }
        "remove_parameter" => {
            patch_reject_unknown_fields(json, &["op", "name"], &context)?;
            PatchOp::remove_parameter(patch_required_string(json, "name")?).map_err(|error| error.0)
        }
        "set_instance_parameter" => {
            patch_reject_unknown_fields(json, &["op", "instance", "name", "value"], &context)?;
            PatchOp::set_instance_parameter(
                patch_required_string(json, "instance")?,
                patch_required_string(json, "name")?,
                patch_required_string(json, "value")?,
            )
            .map_err(|error| error.0)
        }
        other => return Err(format!("{context}: unknown operation '{other}'")),
    };
    result.map_err(|message| format!("{context}: {message}"))
}

/// One semantic layout edit, addressed by cell name (mirrors the MCP type).
#[derive(Debug, Clone, PartialEq, Eq)]
enum LayoutPatchOp {
    AddRectangle {
        cell: String,
        layer: u16,
        datatype: u16,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
    },
    RemoveShape {
        cell: String,
        index: usize,
    },
    MoveShape {
        cell: String,
        index: usize,
        dx: i64,
        dy: i64,
    },
}

impl LayoutPatchOp {
    fn kind(&self) -> &'static str {
        match self {
            LayoutPatchOp::AddRectangle { .. } => "add_rectangle",
            LayoutPatchOp::RemoveShape { .. } => "remove_shape",
            LayoutPatchOp::MoveShape { .. } => "move_shape",
        }
    }

    fn apply(&self, layout: &mut icstudio_project::Layout) -> Result<(), String> {
        use icstudio_project::{Geometry, LayoutShape, Rect};

        match self {
            LayoutPatchOp::AddRectangle {
                cell,
                layer,
                datatype,
                x,
                y,
                w,
                h,
            } => {
                let max_x = x.checked_add(*w).ok_or("x + w overflows i64")?;
                let max_y = y.checked_add(*h).ok_or("y + h overflows i64")?;
                let shape = LayoutShape {
                    layer: *layer,
                    datatype: *datatype,
                    geometry: Geometry::Rectangle(
                        Rect::new(*x, *y, max_x, max_y).map_err(|error| error.0)?,
                    ),
                };
                shape.validate().map_err(|error| error.0)?;
                layout_cell_mut(layout, cell)?.shapes.push(shape);
            }
            LayoutPatchOp::RemoveShape { cell, index } => {
                let target = layout_cell_mut(layout, cell)?;
                if *index >= target.shapes.len() {
                    return Err(format!(
                        "shape index {index} does not exist in cell '{cell}' ({} shapes)",
                        target.shapes.len()
                    ));
                }
                target.shapes.remove(*index);
            }
            LayoutPatchOp::MoveShape {
                cell,
                index,
                dx,
                dy,
            } => {
                let target = layout_cell_mut(layout, cell)?;
                let count = target.shapes.len();
                let shape = target.shapes.get_mut(*index).ok_or_else(|| {
                    format!("shape index {index} does not exist in cell '{cell}' ({count} shapes)")
                })?;
                shape.geometry = layout_translate(&shape.geometry, *dx, *dy)?;
            }
        }
        Ok(())
    }
}

/// An ordered, all-or-nothing list of [`LayoutPatchOp`]s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct LayoutPatch {
    operations: Vec<LayoutPatchOp>,
}

impl LayoutPatch {
    fn apply(&self, layout: &icstudio_project::Layout) -> Result<icstudio_project::Layout, String> {
        let mut next = layout.clone();
        for (index, operation) in self.operations.iter().enumerate() {
            operation
                .apply(&mut next)
                .map_err(|message| format!("operation {index}: {message}"))?;
        }
        next.validate()
            .map_err(|error| format!("patched layout is invalid: {}", error.0))?;
        Ok(next)
    }

    fn describe(&self) -> String {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for operation in &self.operations {
            match counts
                .iter_mut()
                .find(|(kind, _)| *kind == operation.kind())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((operation.kind(), 1)),
            }
        }
        let detail = counts
            .iter()
            .map(|(kind, count)| format!("{kind} x{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        if detail.is_empty() {
            "0 operations".to_string()
        } else {
            format!("{} operations: {detail}", self.operations.len())
        }
    }
}

/// Mutable cell by name, reporting a missing cell with the layout name.
fn layout_cell_mut<'a>(
    layout: &'a mut icstudio_project::Layout,
    cell: &str,
) -> Result<&'a mut icstudio_project::LayoutCell, String> {
    if !layout.cells.contains_key(cell) {
        return Err(format!(
            "cell '{cell}' does not exist in layout '{}'",
            layout.name
        ));
    }
    Ok(layout.cells.get_mut(cell).expect("cell checked above"))
}

/// Translates geometry with checked coordinate arithmetic.
fn layout_translate(
    geometry: &icstudio_project::Geometry,
    dx: i64,
    dy: i64,
) -> Result<icstudio_project::Geometry, String> {
    use icstudio_project::{Geometry, Rect};

    fn shift(value: i64, delta: i64, axis: &str) -> Result<i64, String> {
        value
            .checked_add(delta)
            .ok_or_else(|| format!("coordinate overflow: {axis}={value} cannot move by {delta}"))
    }
    let point = |x: i64, y: i64| -> Result<(i64, i64), String> {
        Ok((shift(x, dx, "x")?, shift(y, dy, "y")?))
    };
    Ok(match geometry {
        Geometry::Rectangle(rect) => {
            let (min_x, min_y) = point(rect.min_x, rect.min_y)?;
            let (max_x, max_y) = point(rect.max_x, rect.max_y)?;
            Geometry::Rectangle(Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            })
        }
        Geometry::Path { points, width } => Geometry::Path {
            points: points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
            width: *width,
        },
        Geometry::Polygon(points) => Geometry::Polygon(
            points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
        ),
    })
}

/// `layout patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]`.
fn layout_patch_command(
    root: &Path,
    path: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let name = take_option(args, "--name")?.ok_or_else(|| usage("layout patch requires --name"))?;
    let expected_revision = required_expected_revision(args, "layout patch")?;
    let ops = take_option(args, "--ops")?.ok_or_else(|| usage("layout patch requires --ops"))?;
    let dry_run = take_flag(args, "--dry-run");
    require_empty(args)?;
    let text = read_input_text(root, path, &ops, "operations")?;
    let patch = parse_layout_patch(&text, &ops)?;
    let available = icstudio_project::LayoutStore::list(path)?;
    if !available.iter().any(|candidate| candidate == &name) {
        return Err(CliError::Failure(format!(
            "unknown layout '{name}'; available: {}",
            bounded_names(&available)
        )));
    }
    let (layout, revision) = icstudio_project::LayoutStore::open(path, &name)?;
    if !dry_run && expected_revision != revision {
        return Err(CliError::Failure(format!(
            "revision conflict: expected {expected_revision}, current {revision}"
        )));
    }
    let patched = patch.apply(&layout).map_err(|message| {
        CliError::Failure(format!(
            "invalid operations '{ops}': invalid patch for layout '{name}': {message}"
        ))
    })?;
    if dry_run {
        let next = revision
            .checked_add(1)
            .ok_or_else(|| CliError::Failure("layout revision overflow".to_string()))?;
        writeln!(
            out,
            "{{\"dryRun\":true,\"describe\":{},\"revision\":{revision},\"nextRevision\":{next},\"top\":{},\"cells\":{},\"layers\":{}}}",
            json_string(&patch.describe()),
            json_string(&patched.top),
            layout_patch_cells_json(&patched),
            layout_patch_layers_json(&patched)
        )?;
        return Ok(());
    }
    let saved = icstudio_project::LayoutStore::save_at(path, expected_revision, &patched)?;
    writeln!(
        out,
        "{{\"dryRun\":false,\"describe\":{},\"revision\":{saved}}}",
        json_string(&patch.describe())
    )?;
    Ok(())
}

fn layout_patch_cells_json(layout: &icstudio_project::Layout) -> String {
    let cells = layout
        .cells
        .values()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|cell| {
            format!(
                "{{\"name\":{},\"shapes\":{},\"instances\":{}}}",
                json_string(&cell.name),
                cell.shapes.len(),
                cell.instances.len()
            )
        })
        .collect::<Vec<_>>();
    format!("[{}]", cells.join(","))
}

fn layout_patch_layers_json(layout: &icstudio_project::Layout) -> String {
    let layers: std::collections::BTreeSet<(u16, u16)> = layout
        .cells
        .values()
        .flat_map(|cell| &cell.shapes)
        .map(|shape| (shape.layer, shape.datatype))
        .collect();
    let entries = layers
        .iter()
        .take(MAX_SUMMARY_ENTRIES)
        .map(|(layer, datatype)| format!("{{\"layer\":{layer},\"datatype\":{datatype}}}"))
        .collect::<Vec<_>>();
    format!("[{}]", entries.join(","))
}

/// Parses a layout operations file: a JSON array of the operation objects
/// the MCP `layout.patch` tool accepts.
fn parse_layout_patch(text: &str, display: &str) -> Result<LayoutPatch, CliError> {
    let value = icstudio_platform::json::parse(text).map_err(|error| {
        CliError::Failure(format!("invalid operations '{display}': {}", error.0))
    })?;
    let items = value.as_array().ok_or_else(|| {
        CliError::Failure(format!(
            "invalid operations '{display}': JSON value is not an array"
        ))
    })?;
    let mut operations = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        operations.push(layout_patch_operation(item, index).map_err(|message| {
            CliError::Failure(format!("invalid operations '{display}': {message}"))
        })?);
    }
    Ok(LayoutPatch { operations })
}

fn layout_patch_operation(json: &JsonValue, index: usize) -> Result<LayoutPatchOp, String> {
    let context = format!("operation {index}");
    let op = patch_required_string(json, "op")?;
    let result: Result<LayoutPatchOp, String> = match op.as_str() {
        "add_rectangle" => {
            patch_reject_unknown_fields(
                json,
                &["op", "cell", "layer", "datatype", "x", "y", "w", "h"],
                &context,
            )?;
            let cell = patch_required_string(json, "cell")?;
            let layer = patch_required_u16(json, "layer")?;
            let datatype = patch_required_u16(json, "datatype")?;
            let x = patch_required_i64(json, "x")?;
            let y = patch_required_i64(json, "y")?;
            let w = patch_required_i64(json, "w")?;
            let h = patch_required_i64(json, "h")?;
            let max_x = x.checked_add(w).ok_or("x + w overflows i64")?;
            let max_y = y.checked_add(h).ok_or("y + h overflows i64")?;
            icstudio_project::Rect::new(x, y, max_x, max_y).map_err(|error| error.0)?;
            Ok(LayoutPatchOp::AddRectangle {
                cell,
                layer,
                datatype,
                x,
                y,
                w,
                h,
            })
        }
        "remove_shape" => {
            patch_reject_unknown_fields(json, &["op", "cell", "index"], &context)?;
            Ok(LayoutPatchOp::RemoveShape {
                cell: patch_required_string(json, "cell")?,
                index: patch_required_index(json, "index")?,
            })
        }
        "move_shape" => {
            patch_reject_unknown_fields(json, &["op", "cell", "index", "dx", "dy"], &context)?;
            Ok(LayoutPatchOp::MoveShape {
                cell: patch_required_string(json, "cell")?,
                index: patch_required_index(json, "index")?,
                dx: patch_required_i64(json, "dx")?,
                dy: patch_required_i64(json, "dy")?,
            })
        }
        other => return Err(format!("{context}: unknown operation '{other}'")),
    };
    result.map_err(|message| format!("{context}: {message}"))
}

fn patch_required_string(object: &JsonValue, key: &str) -> Result<String, String> {
    match object.get(key) {
        Some(value) => value
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "JSON value is not a string".to_string()),
        None => Err(format!("missing JSON string field '{key}'")),
    }
}

fn patch_optional_string(object: &JsonValue, key: &str) -> Result<Option<String>, String> {
    match object.get(key) {
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_string()))
            .ok_or_else(|| "JSON value is not a string".to_string()),
        None => Ok(None),
    }
}

fn patch_string_array(object: &JsonValue, key: &str) -> Result<Vec<String>, String> {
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

fn patch_optional_string_map(
    object: &JsonValue,
    key: &str,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let Some(member) = object.get(key) else {
        return Ok(std::collections::BTreeMap::new());
    };
    let JsonValue::Object(members) = member else {
        return Err("JSON value is not an object".to_string());
    };
    let mut map = std::collections::BTreeMap::new();
    for (name, value) in members.iter() {
        let value = value
            .as_str()
            .ok_or_else(|| "JSON value is not a string".to_string())?;
        map.insert(name.to_string(), value.to_string());
    }
    Ok(map)
}

fn patch_reject_unknown_fields(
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

fn patch_required_i64(object: &JsonValue, key: &str) -> Result<i64, String> {
    match object.get(key) {
        Some(value) => value
            .as_i64()
            .ok_or_else(|| format!("field '{key}' must be a 64-bit integer")),
        None => Err(format!("missing JSON integer field '{key}'")),
    }
}

fn patch_required_u16(object: &JsonValue, key: &str) -> Result<u16, String> {
    let value = patch_required_i64(object, key)?;
    u16::try_from(value).map_err(|_| format!("field '{key}' must be in 0..=65535, found {value}"))
}

fn patch_required_index(object: &JsonValue, key: &str) -> Result<usize, String> {
    let value = patch_required_i64(object, key)?;
    usize::try_from(value)
        .map_err(|_| format!("field '{key}' must be a non-negative index, found {value}"))
}

/// Waveform interchange format selected by `--format` for
/// `results import` (default `vcd`): the VCD reader and the bounded FST
/// subset of `icstudio-results`, mirroring [`SchematicImportFormat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultsImportFormat {
    Vcd,
    Fst,
}

impl ResultsImportFormat {
    fn as_str(self) -> &'static str {
        match self {
            ResultsImportFormat::Vcd => "vcd",
            ResultsImportFormat::Fst => "fst",
        }
    }

    fn parse(text: &str) -> Result<Self, CliError> {
        match text {
            "vcd" => Ok(ResultsImportFormat::Vcd),
            "fst" => Ok(ResultsImportFormat::Fst),
            other => Err(usage(format!(
                "unknown results import format '{other}'; expected 'vcd|fst'"
            ))),
        }
    }
}

/// Waveform interchange format selected by `--format` for
/// `results export` (default `vcd`): the VCD writer and the bounded FST
/// subset of `icstudio-results`, mirroring [`ResultsImportFormat`].
///
/// Without `--analog` both formats are threshold-digital only (see
/// `results_command`): the stored analog signals are digitized by
/// `icstudio_results::float_signals_to_vcd_trace` at the caller's
/// `--threshold` or, without one, at each signal's midpoint, exactly as
/// the VCD export digitizes them. With `--analog` (FST only; see
/// `results_export_fst_analog_bytes`) the stored values are written raw
/// by `write_fst` instead, with no digitization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultsExportFormat {
    Vcd,
    Fst,
}

impl ResultsExportFormat {
    fn as_str(self) -> &'static str {
        match self {
            ResultsExportFormat::Vcd => "vcd",
            ResultsExportFormat::Fst => "fst",
        }
    }

    fn parse(text: &str) -> Result<Self, CliError> {
        match text {
            "vcd" => Ok(ResultsExportFormat::Vcd),
            "fst" => Ok(ResultsExportFormat::Fst),
            other => Err(usage(format!(
                "unknown results export format '{other}'; expected 'vcd|fst'"
            ))),
        }
    }
}

/// Serializes the threshold-digital form of a stored run as FST bytes.
///
/// Route: `float_signals_to_vcd_trace` (the same thresholding as the VCD
/// export) -> `write_vcd` -> `read_vcd`, which re-materializes the trace
/// as a digital [`icstudio_results::ResultSet`] on the union axis (with
/// the usual `top.` name prefix and `logic` unit of a VCD import) ->
/// `write_fst`. Going through the VCD text guarantees the FST signals
/// are exactly the signals a VCD export of the same run and threshold
/// imports as. The FST writer's documented bound therefore applies:
/// at most 256 signals sharing one strictly increasing, finite,
/// non-negative, integer-valued axis, with scalar 0.0/1.0/NaN values and
/// non-empty dot-component names; anything outside it (for example a
/// fractional axis) is refused. Every failure is named
/// `cannot export run '<run>' as fst: ...`, and the bytes are fully
/// serialized here, before the caller touches the output path, so a
/// refused export writes nothing.
fn results_export_fst_bytes(
    results: &icstudio_results::ResultSet,
    threshold: Option<f64>,
    run: &str,
) -> Result<Vec<u8>, CliError> {
    let named = |error: icstudio_results::ResultError| {
        CliError::Failure(format!("cannot export run '{run}' as fst: {error}"))
    };
    let text = icstudio_results::write_vcd(&icstudio_results::float_signals_to_vcd_trace(
        results, threshold,
    ));
    let digital = icstudio_results::read_vcd(&text).map_err(named)?;
    icstudio_results::write_fst(&digital).map_err(named)
}

/// Serializes a stored run directly as analog FST bytes (`--analog`).
///
/// The stored result set is passed to `icstudio_results::write_fst`
/// DIRECTLY — no digitization and no `write_vcd`/`read_vcd` round trip —
/// so stored fractional/negative values ride as writer-classified reals
/// (scalar/vector/real per signal, exactly as in the MCP
/// `waveform.export_fst` analog route) and the stored signal names
/// survive verbatim. The writer's bound therefore applies to the stored
/// set itself: at most 256 signals sharing one strictly increasing,
/// finite, non-negative, integer-valued axis, with non-empty
/// dot-component names; anything outside it (for example a fractional
/// axis) is refused. Every failure is named
/// `cannot export run '<run>' as fst: ...` (the same prefix as the
/// digital FST route), and the bytes are fully serialized here, before
/// the caller touches the output path, so a refused export writes
/// nothing.
fn results_export_fst_analog_bytes(
    results: &icstudio_results::ResultSet,
    run: &str,
) -> Result<Vec<u8>, CliError> {
    icstudio_results::write_fst(results)
        .map_err(|error| CliError::Failure(format!("cannot export run '{run}' as fst: {error}")))
}

/// `results list|show|stats|export|import --path PATH ...`.
///
/// `stats` prints one bounded JSON line,
/// `{"runId":<manifest run id>,"signals":[{"name":...,"count":N,
/// "mean":...,"stddev":...,"min":...,"max":...,"p05":...,"p50":...,
/// "p95":...},...]}`, with one entry per signal in `ResultSet`
/// (`BTreeMap`) order, computed verbatim over the signal's stored values
/// by `icstudio_experiment::Summary::from_measurements` (nearest-rank
/// percentiles, sample standard deviation; see
/// [`bounded_result_stats_json`] for the failure and bounding rules).
///
/// `export [--threshold N] [--format vcd|fst] [--analog]` (default
/// `vcd`) writes the stored run digitized by
/// `float_signals_to_vcd_trace` at the caller's threshold or each
/// signal's midpoint, so without `--analog` both formats are
/// threshold-digital only and analog values are never written raw. The
/// threshold-digital FST route and bound are documented on
/// `results_export_fst_bytes`.
///
/// `--analog` requires `--format fst`: with `--format vcd` or with no
/// `--format` (the `vcd` default) it is a usage error, and combining it
/// with `--threshold` is a usage error naming the combination (analog
/// export writes stored values directly with no threshold digitization,
/// mirroring the MCP `waveform.export_fst` analog route). With
/// `--analog` and `--format fst` the stored result set is passed to
/// `write_fst` directly (see `results_export_fst_analog_bytes`).
///
/// The destination is `resolve(root, --output)` written with
/// `std::fs::write` (parent directories created first, an existing file
/// truncated and replaced), after the output bytes are fully serialized,
/// so a refused FST export writes nothing. Success prints one JSON
/// line: the legacy VCD shape
/// `{"output":<as given>,"signals":N,"samples":N,"bytes":N}` unchanged
/// whether `--format` is omitted or `vcd`, and the same shape with a
/// `"format":"fst"` member after `output` for a threshold-digital FST
/// export or `"format":"fst-analog"` for an analog FST export.
///
/// `import [--format vcd|fst]` (default `vcd`) reads a VCD file through
/// `icstudio_results::read_vcd` or an FST file through
/// `icstudio_results::read_fst` (path as given on the command line, with
/// the usual project-relative fallback for relative input files) and
/// stores the exact result set at its manifest run id (`vcd-import` for
/// VCD, `fst-import` for FST), printing the same bounded JSON as
/// `results show`. The input is read and parsed first, and only then is
/// the run id validated and checked against the store (in that order,
/// matching the original VCD arm): a malformed duplicate therefore
/// reports the parse error, and any refused import leaves a stored run
/// untouched. An existing run directory is never clobbered.
fn results_command(
    root: &Path,
    args: &mut Vec<String>,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    if args.is_empty() {
        return Err(usage("results requires a subcommand"));
    }
    let subcommand = args.remove(0);
    let path = take_option(args, "--path")?
        .map(|value| resolve(root, &value))
        .ok_or_else(|| usage("results requires --path"))?;
    match subcommand.as_str() {
        "list" => {
            require_empty(args)?;
            let runs = icstudio_results::ResultStore::list(&icstudio_spice::results_root(&path))?;
            let entries = runs.iter().map(|run| json_string(run)).collect::<Vec<_>>();
            writeln!(out, "{{\"runIds\":[{}]}}", entries.join(","))?;
            Ok(())
        }
        "show" => {
            let run =
                take_option(args, "--run")?.ok_or_else(|| usage("results show requires --run"))?;
            require_empty(args)?;
            let results = load_result_run(&path, &run)?;
            writeln!(out, "{}", bounded_result_json(&results))?;
            Ok(())
        }
        "stats" => {
            let run =
                take_option(args, "--run")?.ok_or_else(|| usage("results stats requires --run"))?;
            require_empty(args)?;
            let results = load_result_run(&path, &run)?;
            // The JSON is built (and every signal summarised) before
            // anything is printed, so a failure prints nothing.
            writeln!(out, "{}", bounded_result_stats_json(&results, &run)?)?;
            Ok(())
        }
        "export" => {
            let run = take_option(args, "--run")?
                .ok_or_else(|| usage("results export requires --run"))?;
            let output = take_option(args, "--output")?
                .ok_or_else(|| usage("results export requires --output"))?;
            let threshold = optional_threshold(args)?;
            let export_format = take_option(args, "--format")?
                .map(|text| ResultsExportFormat::parse(&text))
                .transpose()?
                .unwrap_or(ResultsExportFormat::Vcd);
            let analog = take_flag(args, "--analog");
            require_empty(args)?;
            // `--analog` is FST-only and needs no digitization, so both
            // misuses are usage errors detected before the stored run is
            // loaded (mirroring the MCP analog route, which rejects the
            // `threshold` combination before any run lookup): combining
            // `--analog` with `--threshold` names the combination, and
            // `--analog` without `--format fst` (explicit `vcd` or the
            // `vcd` default) is refused outright.
            if analog && threshold.is_some() {
                return Err(usage(
                    "results export --threshold cannot be combined with --analog; \
                     analog export writes stored values directly with no threshold digitization",
                ));
            }
            if analog && export_format != ResultsExportFormat::Fst {
                return Err(usage("results export --analog requires --format fst"));
            }
            let results = load_result_run(&path, &run)?;
            // Serialize fully before opening the output (see
            // `results_export_fst_bytes` for the FST route and bound):
            // a refused FST export therefore writes nothing, not even a
            // truncated destination or its parent directories. The
            // upper-case label keeps the original VCD write-error
            // wording byte-identical and gives FST the parallel wording.
            let label = export_format.as_str().to_ascii_uppercase();
            let bytes: Vec<u8> = match export_format {
                ResultsExportFormat::Vcd => icstudio_results::write_vcd(
                    &icstudio_results::float_signals_to_vcd_trace(&results, threshold),
                )
                .into_bytes(),
                ResultsExportFormat::Fst if analog => {
                    results_export_fst_analog_bytes(&results, &run)?
                }
                ResultsExportFormat::Fst => results_export_fst_bytes(&results, threshold, &run)?,
            };
            let destination = resolve(root, &output);
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|error| {
                    CliError::Failure(format!("cannot write {label} '{output}': {error}"))
                })?;
            }
            std::fs::write(&destination, &bytes).map_err(|error| {
                CliError::Failure(format!("cannot write {label} '{output}': {error}"))
            })?;
            let samples: usize = results
                .signals()
                .values()
                .map(|signal| signal.values.len())
                .sum();
            // Success shapes are documented on `results_command`: the
            // VCD line is the legacy shape byte-for-byte (with or
            // without an explicit `--format vcd`); only FST gains the
            // `format` member, `"fst"` for the threshold-digital route
            // and `"fst-analog"` for the direct analog route.
            match export_format {
                ResultsExportFormat::Vcd => writeln!(
                    out,
                    "{{\"output\":{},\"signals\":{},\"samples\":{},\"bytes\":{}}}",
                    json_string(&output),
                    results.signals().len(),
                    samples,
                    bytes.len()
                )?,
                ResultsExportFormat::Fst => writeln!(
                    out,
                    "{{\"output\":{},\"format\":{},\"signals\":{},\"samples\":{},\"bytes\":{}}}",
                    json_string(&output),
                    json_string(if analog {
                        "fst-analog"
                    } else {
                        export_format.as_str()
                    }),
                    results.signals().len(),
                    samples,
                    bytes.len()
                )?,
            }
            Ok(())
        }
        "import" => {
            let input = take_option(args, "--input")?
                .ok_or_else(|| usage("results import requires --input"))?;
            let import_format = take_option(args, "--format")?
                .map(|text| ResultsImportFormat::parse(&text))
                .transpose()?
                .unwrap_or(ResultsImportFormat::Vcd);
            require_empty(args)?;
            // The upper-case label keeps the original VCD error wording
            // byte-identical (`cannot read VCD ...`, `invalid VCD ...`,
            // `cannot persist VCD ...`) and gives the FST arm the
            // parallel `FST` wording.
            let label = import_format.as_str().to_ascii_uppercase();
            // Read and parse first, then validate the manifest run id
            // and refuse to clobber: this ordering mirrors the original
            // VCD arm, so a malformed input stores nothing (and reports
            // the parse error even when the run would also clash).
            let results = match import_format {
                ResultsImportFormat::Vcd => {
                    let text = read_input_text(root, &path, &input, "VCD")?;
                    icstudio_results::read_vcd(&text).map_err(|error| {
                        CliError::Failure(format!("invalid VCD '{input}': {error}"))
                    })?
                }
                ResultsImportFormat::Fst => {
                    let bytes = read_input_bytes(root, &path, &input, "FST")?;
                    icstudio_results::read_fst(&bytes).map_err(|error| {
                        CliError::Failure(format!("invalid FST '{input}': {error}"))
                    })?
                }
            };
            // Store at the manifest run id (`vcd-import` for a VCD
            // import, `fst-import` for an FST import), refusing to
            // clobber a run that is already stored so an existing
            // result is never silently overwritten.
            let run_id = results.manifest().run_id.clone();
            if !valid_run_id(&run_id) {
                return Err(CliError::Failure(format!(
                    "cannot persist {label} '{input}': invalid run id '{run_id}'"
                )));
            }
            let destination = icstudio_spice::results_root(&path).join(&run_id);
            if destination.exists() {
                return Err(CliError::Failure(format!(
                    "cannot persist {label} '{input}': result run '{run_id}' already exists"
                )));
            }
            icstudio_results::ResultStore::save(&destination, &results).map_err(|error| {
                CliError::Failure(format!("cannot persist {label} '{input}': {error}"))
            })?;
            writeln!(out, "{}", bounded_result_json(&results))?;
            Ok(())
        }
        other => Err(usage(format!("unknown results command '{other}'"))),
    }
}

/// Loads one persisted run, naming the missing run and listing what exists.
fn load_result_run(project: &Path, run: &str) -> Result<icstudio_results::ResultSet, CliError> {
    let runs = icstudio_results::ResultStore::list(&icstudio_spice::results_root(project))?;
    if !valid_run_id(run) || !runs.iter().any(|candidate| candidate == run) {
        return Err(CliError::Failure(format!(
            "unknown result run '{run}'; available: {}",
            bounded_names(&runs)
        )));
    }
    let directory = icstudio_spice::results_root(project).join(run);
    Ok(icstudio_results::ResultStore::open(&directory)?)
}

/// Whether `run` is one safe path component naming a stored run.
fn valid_run_id(run: &str) -> bool {
    !run.is_empty()
        && run.len() <= 256
        && run != "."
        && run != ".."
        && !run
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
}

fn optional_threshold(args: &mut Vec<String>) -> Result<Option<f64>, CliError> {
    let Some(text) = take_option(args, "--threshold")? else {
        return Ok(None);
    };
    let value = text.parse::<f64>().map_err(|_| {
        usage(format!(
            "--threshold requires a finite number, found '{text}'"
        ))
    })?;
    if !value.is_finite() {
        return Err(usage(format!(
            "--threshold requires a finite number, found '{text}'"
        )));
    }
    Ok(Some(value))
}

/// Bounded result JSON like the MCP `icstudio://result/{runId}` resource:
/// at most [`MAX_RESULT_SIGNALS`] signals with statistics and at most
/// [`MAX_RESULT_PREVIEW_POINTS`] preview points each. Non-finite values are
/// rendered as JSON `null`.
fn bounded_result_json(results: &icstudio_results::ResultSet) -> String {
    let manifest = results.manifest();
    let signal_count = results.signals().len();
    let mut signals = Vec::new();
    for signal in results.signals().values().take(MAX_RESULT_SIGNALS) {
        let values = &signal.values;
        let preview = decimate_result(&signal.axis, values, MAX_RESULT_PREVIEW_POINTS)
            .into_iter()
            .map(|(x, y)| format!("[{},{}]", result_json_number(x), result_json_number(y)))
            .collect::<Vec<_>>();
        signals.push(format!(
            "{{\"name\":\"{}\",\"unit\":\"{}\",\"samples\":{},\"min\":{},\"max\":{},\"first\":{},\"last\":{},\"preview\":[{}]}}",
            escape(&signal.name),
            escape(&signal.unit),
            values.len(),
            optional_result_number(values.iter().copied().reduce(f64::min)),
            optional_result_number(values.iter().copied().reduce(f64::max)),
            optional_result_number(values.first().copied()),
            optional_result_number(values.last().copied()),
            preview.join(",")
        ));
    }
    format!(
        "{{\"manifest\":{},\"summary\":\"{}\",\"signalCount\":{},\"truncated\":{},\"signals\":[{}]}}",
        result_manifest_json(manifest),
        escape(&icstudio_results::ResultStore::summary(results)),
        signal_count,
        signal_count > MAX_RESULT_SIGNALS,
        signals.join(",")
    )
}

/// Bounded per-signal summary statistics for one stored run, as one JSON
/// line `{"runId":...,"signals":[{...},...]}` (see `results_command`).
///
/// Every signal is summarised verbatim (no filtering) over its stored
/// values in `ResultSet` (`BTreeMap`) order, and the whole command fails
/// before anything is printed when any signal cannot be summarised:
/// a non-finite sample names the signal and its first non-finite index,
/// and any other `Summary` rejection (for example an empty signal)
/// names the signal likewise. This whole-command failure (rather than
/// skipping the offending signal) keeps a partial statistics line from
/// ever looking like a complete one.
///
/// Display is bounded exactly as in [`bounded_result_json`]: at most
/// [`MAX_RESULT_SIGNALS`] signals are shown, but every signal is
/// summarised (and so validated) first, so a failure beyond the cap
/// still fails the command and the `count` of each shown signal stays
/// exact regardless of truncation. Numbers use the same
/// [`result_json_number`] formatting as `results show`.
///
/// Finite inputs can still overflow inside the summary (for example the
/// mean of two `f64::MAX` values is infinite), which would make the
/// JSON invalid, so every computed statistic is checked finite first:
/// a non-finite result names the signal and the statistic rather than
/// ever emitting `NaN` or infinity. `runId` is the stored manifest's
/// run id, as in `results show`.
fn bounded_result_stats_json(
    results: &icstudio_results::ResultSet,
    run: &str,
) -> Result<String, CliError> {
    let mut computed: Vec<(String, icstudio_experiment::Summary)> = Vec::new();
    for signal in results.signals().values() {
        if let Some(index) = signal.values.iter().position(|value| !value.is_finite()) {
            return Err(CliError::Failure(format!(
                "cannot compute stats for run '{run}': signal '{}' has a non-finite sample at index {index} ({})",
                signal.name, signal.values[index]
            )));
        }
        let summary =
            icstudio_experiment::Summary::from_measurements(&signal.values).map_err(|error| {
                CliError::Failure(format!(
                    "cannot compute stats for run '{run}': signal '{}': {error}",
                    signal.name
                ))
            })?;
        for (field, value) in [
            ("mean", summary.mean),
            ("stddev", summary.stddev),
            ("min", summary.min),
            ("max", summary.max),
            ("p05", summary.p05),
            ("p50", summary.p50),
            ("p95", summary.p95),
        ] {
            if !value.is_finite() {
                return Err(CliError::Failure(format!(
                    "cannot compute stats for run '{run}': signal '{}' produces a non-finite {field} ({value})",
                    signal.name
                )));
            }
        }
        computed.push((signal.name.clone(), summary));
    }
    let signals = computed
        .iter()
        .take(MAX_RESULT_SIGNALS)
        .map(|(name, summary)| {
            format!(
                "{{\"name\":{},\"count\":{},\"mean\":{},\"stddev\":{},\"min\":{},\"max\":{},\"p05\":{},\"p50\":{},\"p95\":{}}}",
                json_string(name),
                summary.count,
                result_json_number(summary.mean),
                result_json_number(summary.stddev),
                result_json_number(summary.min),
                result_json_number(summary.max),
                result_json_number(summary.p05),
                result_json_number(summary.p50),
                result_json_number(summary.p95)
            )
        })
        .collect::<Vec<_>>();
    Ok(format!(
        "{{\"runId\":{},\"signals\":[{}]}}",
        json_string(&results.manifest().run_id),
        signals.join(",")
    ))
}

fn result_manifest_json(manifest: &icstudio_results::RunManifest) -> String {
    format!(
        "{{\"runId\":\"{}\",\"projectId\":\"{}\",\"projectRevision\":{},\"analysis\":\"{}\",\"inputHash\":\"{}\",\"solver\":\"{}\",\"solverVersion\":\"{}\"}}",
        escape(&manifest.run_id),
        escape(&manifest.project_id),
        manifest.project_revision,
        escape(&manifest.analysis),
        escape(&manifest.input_hash),
        escape(&manifest.solver),
        escape(&manifest.solver_version)
    )
}

/// Uniform-stride decimation of `(axis, values)` to at most `maximum` points.
fn decimate_result(axis: &[f64], values: &[f64], maximum: usize) -> Vec<(f64, f64)> {
    let samples = axis.len().min(values.len());
    result_sample_indices(samples, maximum)
        .into_iter()
        .map(|index| (axis[index], values[index]))
        .collect()
}

/// Uniform-stride indices into `len` samples, endpoints included.
fn result_sample_indices(len: usize, maximum: usize) -> Vec<usize> {
    if len == 0 || maximum == 0 {
        return Vec::new();
    }
    let kept = len.min(maximum);
    if kept == 1 {
        return vec![0];
    }
    (0..kept)
        .map(|index| ((index as f64) * ((len - 1) as f64) / ((kept - 1) as f64)).round() as usize)
        .collect()
}

fn optional_result_number(value: Option<f64>) -> String {
    value
        .map(result_json_number)
        .unwrap_or_else(|| "null".to_string())
}

/// A finite JSON number; non-finite values become `null`.
fn result_json_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    let plain = format!("{value}");
    if plain.len() <= 24 {
        plain
    } else {
        format!("{value:e}")
    }
}

/// The optional `--temperature-celsius` value in kelvin.
///
/// Absent is `None` (the historical behaviour on every run path). When
/// present the text must parse as a finite number and convert
/// (`CELSIUS + 273.15`) to a finite, strictly positive kelvin temperature
/// -- mirroring the spice validation (`finite/positive kelvin`) at the
/// Celsius surface: `-273.15` itself (0 K) is out of range, as is anything
/// below it. Every rejection is a usage error echoing the input text, a
/// missing value included (`take_option` reports it before any parsing).
fn optional_temperature_k(args: &mut Vec<String>) -> Result<Option<f64>, CliError> {
    let Some(text) = take_option(args, "--temperature-celsius")? else {
        return Ok(None);
    };
    let celsius = text.parse::<f64>().map_err(|_| {
        usage(format!(
            "--temperature-celsius requires a number, found '{text}'"
        ))
    })?;
    if !celsius.is_finite() {
        return Err(usage(format!(
            "--temperature-celsius requires a finite number, found '{text}'"
        )));
    }
    let kelvin = celsius + 273.15;
    if !kelvin.is_finite() || kelvin <= 0.0 {
        return Err(usage(format!(
            "--temperature-celsius must be greater than -273.15 degrees Celsius \
             (kelvin > 0), found '{text}' ({celsius} degrees Celsius = {kelvin} kelvin)"
        )));
    }
    Ok(Some(kelvin))
}

/// A finite numeric option value.
fn required_number(args: &mut Vec<String>, name: &str) -> Result<f64, CliError> {
    let text =
        take_option(args, name)?.ok_or_else(|| usage(format!("simulate requires {name}")))?;
    let value = text
        .parse::<f64>()
        .map_err(|_| usage(format!("{name} requires a number, found '{text}'")))?;
    if !value.is_finite() {
        return Err(usage(format!(
            "{name} requires a finite number, found '{text}'"
        )));
    }
    Ok(value)
}

/// A non-negative integer option value.
fn required_usize(args: &mut Vec<String>, name: &str) -> Result<usize, CliError> {
    let text =
        take_option(args, name)?.ok_or_else(|| usage(format!("simulate requires {name}")))?;
    text.parse::<usize>().map_err(|_| {
        usage(format!(
            "{name} requires a non-negative integer, found '{text}'"
        ))
    })
}

/// Removes a valueless flag, reporting whether it was present.
fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    match args.iter().position(|arg| arg == name) {
        Some(index) => {
            args.remove(index);
            true
        }
        None => false,
    }
}

fn licence_check(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    let sbom = take_option(args, "--sbom")?.map(|value| resolve(root, &value));
    require_empty(args)?;
    ProgrammeEvidence::static_licence_check(root)?;
    let lock = workspace_lock(root)?;
    let (licences, source) = DependencyLicences::load(root)?;
    let packages = parse_cargo_lock(&std::fs::read_to_string(&lock)?)?;
    check_dependency_licences(&packages, &licences)?;
    writeln!(
        out,
        "licence policy: MIT project code with a permissive dependency allowlist"
    )?;
    writeln!(
        out,
        "locked graph: {} packages checked against {source}",
        packages.len()
    )?;
    let Some(sbom) = sbom else {
        return Ok(());
    };
    for line in LicencePolicy::check(&sbom)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// `sbom [--output PATH]`: deterministic CycloneDX 1.5 for the locked graph.
fn sbom_command(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    let output = take_option(args, "--output")?.map(PathBuf::from);
    require_empty(args)?;
    let lock = workspace_lock(root)?;
    let (licences, _) = DependencyLicences::load(root)?;
    let packages = parse_cargo_lock(&std::fs::read_to_string(&lock)?)?;
    let sbom = generate_sbom(&packages, &licences)?;
    match output {
        Some(output) => {
            let destination = root.join(output);
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(destination, sbom)?;
        }
        None => write!(out, "{sbom}")?,
    }
    Ok(())
}

/// The locked dependency graph: `Cargo.lock` at the project root or under `rust/`.
fn workspace_lock(root: &Path) -> Result<PathBuf, CliError> {
    for candidate in [
        root.join("Cargo.lock"),
        root.join("rust").join("Cargo.lock"),
    ] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(CliError::Failure(format!(
        "Cargo.lock not found under {}",
        root.display()
    )))
}

fn required_revision(args: &mut Vec<String>) -> Result<Revision, CliError> {
    let value = take_option(args, "--expected-revision")?
        .ok_or_else(|| usage("mutating project command requires --expected-revision"))?;
    Revision::parse_unsigned(&value)
        .map_err(|error| usage(format!("invalid expected revision '{value}': {error}")))
}

/// Removes `name value` from the arguments. A value that is missing or begins
/// with `--` is an error, so an option can never consume the next option.
fn take_option(args: &mut Vec<String>, name: &str) -> Result<Option<String>, CliError> {
    let Some(index) = args.iter().position(|arg| arg == name) else {
        return Ok(None);
    };
    args.remove(index);
    if index >= args.len() || args[index].starts_with("--") {
        return Err(usage(format!("{name} requires a value")));
    }
    Ok(Some(args.remove(index)))
}

fn require_empty(args: &[String]) -> Result<(), CliError> {
    if !args.is_empty() {
        return Err(usage(format!("unexpected arguments: {}", args.join(" "))));
    }
    Ok(())
}

fn resolve(root: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

/// Random 128-bit project identity, seeded from the OS via `RandomState`.
fn random_object_id() -> ObjectId {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let state = RandomState::new();
    let mut high = state.build_hasher();
    high.write_u8(0x49);
    let mut low = state.build_hasher();
    low.write_u8(0x43);
    ObjectId::new(high.finish(), low.finish())
}

/// Convenience entry point mirroring `IcStudioCli.main`.
pub fn main_entry() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let status = run(&args, &mut out, &mut err);
    std::process::ExitCode::from(status as u8)
}

// Keep the unused-import lint honest when only the library is built.

#[cfg(test)]
mod tests {
    use super::*;

    fn run_capture(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = run(&args, &mut out, &mut err);
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn help_prints_usage() {
        let (status, out, err) = run_capture(&["help"]);
        assert_eq!(status, 0);
        assert_eq!(out, format!("{USAGE}\n"));
        assert!(err.is_empty());
    }

    #[test]
    fn usage_lists_every_dispatched_command() {
        for command in [
            "project",
            "validate",
            "truth",
            "capabilities",
            "checkpoint",
            "resume-check",
            "license-check",
            "sbom",
            "simulate",
            "experiment",
            "tapeout",
            "drc",
            "lvs",
            "pex",
            "schematic",
            "layout",
            "lef",
            "technology",
            "results",
            "help",
        ] {
            assert!(
                USAGE.contains(&format!("  {command}")),
                "USAGE omits the dispatched command '{command}'"
            );
        }
        // The simulate entry documents its analyses, DC source and transfer curve.
        for text in [
            "--analysis op|dc|tran|ac|noise",
            "--source NAME",
            "--output-node NODE",
            "--netlist PATH",
            "--solver dense|sparse",
            "--adaptive",
            "[--temperature-celsius CELSIUS]",
            "[--param NAME=VALUE]...",
            "experiment corners --path PATH --schematic NAME --param PARAM --values V1,V2,... --measure NODE",
            "experiment montecarlo --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA) [--variation PARAM=uniform(LO,HI)]...",
            "experiment yield --path PATH --schematic NAME --measure NODE --seed U64 --samples N --variation PARAM=normal(MU,SIGMA)|uniform(LO,HI) [--variation ...] --spec LOW:HIGH",
            "experiment optimize --path PATH --schematic NAME --measure NODE --target NUMBER --param PARAM=LOW:HIGH[:START]... [--max-iterations N] [--tolerance F64]",
            "experiment sensitivity --path PATH --schematic NAME --measure NODE --param PARAM [--param ...] [--step-scale F64]",
            "experiment save --path PATH --name NAME --kind KIND --spec FILE",
            "experiment list --path PATH",
            "experiment show --path PATH --name NAME",
            "experiment delete --path PATH --name NAME",
            "experiment run --path PATH --name NAME",
            "experiment history --path PATH [--schematic NAME] [--kind KIND] [--limit N]",
            "experiment check --path PATH [--schematic NAME] [--kind KIND] [--min-yield F64] [--mean-range LOW:HIGH] [--max-objective F64]",
        ] {
            assert!(USAGE.contains(text), "USAGE omits '{text}'");
        }
        // Every dispatched schematic/layout/results subcommand is documented.
        for text in [
            "schematic list --path PATH",
            "schematic show --path PATH --name NAME",
            "schematic create --path PATH --name NAME [--port P ...]",
            "schematic import --path PATH --input FILE --format cdl|spectre",
            "schematic export --path PATH --name NAME --output FILE --format cdl|spectre",
            "layout list --path PATH",
            "layout show --path PATH --name NAME",
            "layout create --path PATH --name NAME [--top CELL] [--dbu METERS]",
            "layout export --path PATH --name NAME --output FILE --format oasis|gds|def",
            "layout import --path PATH --name NAME --input FILE --format oasis|gds|def [--lef FILE]",
            "layout route --path PATH --name LAYOUT --schematic SCHEMATIC (--net NET | --all) [--width N] [--clearance N] [--via-cost N] [--ripup N] [--grid N] [--layer LAYER[/DATATYPE]]",
            "results list --path PATH",
            "results show --path PATH --run ID",
            "results stats --path PATH --run ID",
            "results export --path PATH --run ID --output FILE [--threshold N] [--format vcd|fst] [--analog]",
            "results import --path PATH --input FILE [--format vcd|fst]",
            "drc run --path PATH --layout NAME --rules FILE [--persist]",
            "lvs run --path PATH --layout NAME --schematic NAME --rules FILE [--persist]",
            "pex run --path PATH --layout NAME --rules FILE [--schematic NAME] [--persist]",
            "schematic patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]",
            "layout patch --path PATH --name NAME --expected-revision N --ops FILE [--dry-run]",
            "project link-view --path PATH --library LIB --cell CELL --view VIEW --kind schematic|layout|symbol --name NAME",
            "project unlink-view --path PATH --library LIB --cell CELL --view VIEW",
            "project links --path PATH",
            "lef inspect --input FILE",
            "lef emit --input FILE --output FILE",
            "lef technology --input FILE [--name NAME]",
            "technology import --path PATH --name NAME --input FILE",
            "technology list --path PATH",
            "technology show --path PATH --name NAME",
            "technology export --path PATH --name NAME --output FILE",
            "technology update --path PATH --name NAME --input FILE --expected-revision N",
            "technology attached --path PATH",
        ] {
            assert!(USAGE.contains(text), "USAGE omits '{text}'");
        }
    }

    #[test]
    fn unknown_command_is_a_usage_error() {
        let (status, out, err) = run_capture(&["frobnicate"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.starts_with("icstudio: unknown command 'frobnicate'\n\n"));
    }

    #[test]
    fn option_cannot_consume_the_next_option() {
        let (status, _, err) = run_capture(&["capabilities", "--output", "--project-root", "."]);
        assert_eq!(status, 1);
        assert!(err.starts_with("icstudio: --output requires a value\n"));
    }

    #[test]
    fn project_create_show_and_mutations_share_one_revision_chain() {
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-{}-{}",
            std::process::id(),
            icstudio_platform::evidence::fnv1a64(
                format!("{:?}", std::time::SystemTime::now()).as_bytes()
            )
        ));
        let path = directory.to_string_lossy().to_string();
        let (status, out, _) =
            run_capture(&["project", "create", "--path", &path, "--name", "demo"]);
        assert_eq!(status, 0, "{out}");
        assert!(out.contains("\"revision\":0"));

        let (status, out, _) = run_capture(&[
            "project",
            "add-library",
            "--path",
            &path,
            "--name",
            "analog",
            "--expected-revision",
            "0",
        ]);
        assert_eq!(status, 0, "{out}");
        assert!(out.contains("\"revision\":1"));

        let (status, _, err) = run_capture(&[
            "project",
            "add-library",
            "--path",
            &path,
            "--name",
            "digital",
            "--expected-revision",
            "0",
        ]);
        assert_eq!(status, 1);
        assert_eq!(err, "icstudio: revision conflict: expected 0, current 1\n");

        let (status, out, _) = run_capture(&["project", "show", "--path", &path]);
        assert_eq!(status, 0);
        assert!(out.contains("\"libraries\":1"));
        let _ = std::fs::remove_dir_all(directory);
    }

    /// A project root holding a stored divider: V1 drives `in`; R1/R2 divide
    /// it onto `out`.
    fn simulate_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-simulate-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // A leftover directory from an aborted run must not make `create` fail.
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "simulate-demo",
            icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let divider = Schematic::new("divider")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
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
        SchematicStore::save(&directory, 0, &divider).expect("save schematic");
        directory
    }

    fn summary(out: &str) -> icstudio_platform::json::JsonValue {
        icstudio_platform::json::parse(out.trim()).expect("summary JSON")
    }

    fn node_voltage(summary: &icstudio_platform::json::JsonValue, node: &str) -> f64 {
        summary
            .get("nodeVoltages")
            .expect("node voltages")
            .as_array()
            .expect("node voltage array")
            .iter()
            .find(|entry| entry.get("node").and_then(|value| value.as_str()) == Some(node))
            .and_then(|entry| entry.get("voltage"))
            .and_then(|value| value.as_f64())
            .unwrap_or_else(|| panic!("node '{node}' has no voltage"))
    }

    #[test]
    fn simulate_op_prints_the_shared_summary() {
        let root = simulate_project();
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "divider",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let summary = summary(&out);
        assert_eq!(
            summary.get("analysis").and_then(|value| value.as_str()),
            Some("op")
        );
        let run = summary
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("run id");
        assert!(run.starts_with("divider-op-"), "{run}");
        assert_eq!(node_voltage(&summary, "in"), 1.0);
        assert_eq!(node_voltage(&summary, "out"), 0.5);
        // No persistence requested: no result directory and no run member.
        assert!(summary.get("persistedRun").is_none());
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_dc_names_the_swept_node_and_offers_a_transfer_curve() {
        let root = simulate_project();
        let path = root.to_string_lossy().to_string();
        fn dc_args<'a>(path: &'a str, source: &'a str) -> Vec<&'a str> {
            vec![
                "simulate",
                "--path",
                path,
                "--schematic",
                "divider",
                "--analysis",
                "dc",
                "--source",
                source,
                "--start",
                "0",
                "--stop",
                "2",
                "--step",
                "1",
            ]
        }

        // The schematic instance name is accepted, not only the netlisted name.
        let (status, out, err) = run_capture(&dc_args(&path, "V1"));
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("analysis").and_then(|value| value.as_str()),
            Some("dc")
        );
        assert!(
            parsed
                .get("runId")
                .and_then(|value| value.as_str())
                .unwrap()
                .starts_with("divider-dc-")
        );
        assert_eq!(
            parsed.get("points").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            parsed.get("source").and_then(|value| value.as_str()),
            Some("V_V1")
        );
        // The swept node is the source's positive node, named explicitly.
        assert_eq!(
            parsed.get("sweptNode").and_then(|value| value.as_str()),
            Some("in")
        );
        let swept = parsed.get("output").expect("swept stimulus summary");
        assert_eq!(swept.get("min").and_then(|value| value.as_f64()), Some(0.0));
        assert_eq!(swept.get("max").and_then(|value| value.as_f64()), Some(2.0));
        assert_eq!(
            swept.get("final").and_then(|value| value.as_f64()),
            Some(2.0)
        );
        // The shared JSON keeps the legacy `output` block for compatibility;
        // `sweptNode` above says that its values are the swept stimulus.
        let output = parsed.get("output").expect("legacy output block");
        assert_eq!(
            output.get("final").and_then(|value| value.as_f64()),
            Some(2.0)
        );

        // The netlisted name keeps working.
        let (status, out, err) = run_capture(&dc_args(&path, "V_V1"));
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("sweptNode")
                .and_then(|value| value.as_str()),
            Some("in")
        );

        // An explicit output node adds the bounded transfer curve: the divider
        // halves a 2 V input.
        let mut arguments = dc_args(&path, "V1");
        arguments.extend(["--output-node", "out"]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let transfer = parsed.get("transfer").expect("transfer curve");
        assert_eq!(
            transfer.get("node").and_then(|value| value.as_str()),
            Some("out")
        );
        // `samples` proves the curve came from the shared per-node `outputs`
        // summary rather than the CLI's fallback sweep.
        assert_eq!(
            transfer.get("samples").and_then(|value| value.as_i64()),
            Some(3)
        );
        let points = transfer
            .get("points")
            .and_then(|value| value.as_array())
            .expect("transfer points");
        assert_eq!(points.len(), 3);
        let last = points.last().unwrap();
        assert_eq!(
            last.get("input").and_then(|value| value.as_f64()),
            Some(2.0)
        );
        let output = last
            .get("output")
            .and_then(|value| value.as_f64())
            .expect("transfer output");
        assert!((output - 1.0).abs() < 1e-6, "transfer output {output}");

        // Unknown source and node names are rejected with the valid names.
        let (status, out, err) = run_capture(&dc_args(&path, "NOPE"));
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown independent source 'NOPE'"), "{err}");
        assert!(err.contains("V_V1"), "{err}");

        let mut arguments = dc_args(&path, "V1");
        arguments.extend(["--output-node", "missing"]);
        let (status, _, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(err.contains("unknown output node 'missing'"), "{err}");

        // The swept source node is not an output.
        let mut arguments = dc_args(&path, "V1");
        arguments.extend(["--output-node", "in"]);
        let (status, _, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(err.contains("'in' is the swept source node"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A project root holding a stored inverter with a load capacitor:
    /// VDD/VIN sources and a PMOS/NMOS pair driving `out`.
    fn inverter_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-inverter-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "inverter-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let inverter = Schematic::new("inverter")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MP",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "0", "0"]),
                    "nmos",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("CL", DeviceKind::Capacitor, nets(&["out", "0"]), "1p")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&directory, 0, &inverter).expect("save schematic");
        directory
    }

    /// A project root holding a stored RC step: a pulse source (0 until a
    /// 1 ms delay, then a 10 us ramp to 1 V) through 1 k into 1 uF (tau
    /// 1 ms).
    fn rc_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-rc-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "rc-demo",
            icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let rc = Schematic::new("rc")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                    .unwrap()
                    .with_parameter("waveform", "pulse:0,1,1m,10u,10u,20,40")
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
            .unwrap();
        SchematicStore::save(&directory, 0, &rc).expect("save schematic");
        directory
    }

    /// The `last` value of one named sweep signal in a summary.
    fn signal_last(parsed: &icstudio_platform::json::JsonValue, name: &str) -> f64 {
        parsed
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some(name))
            .and_then(|signal| signal.get("last"))
            .and_then(|value| value.as_f64())
            .unwrap_or_else(|| panic!("signal '{name}' has no last value"))
    }

    #[test]
    fn simulate_sparse_op_matches_dense_voltages_with_a_different_run_id() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "inverter",
            "--analysis",
            "op",
        ];
        let (status, dense_out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        let dense = summary(&dense_out);
        assert_eq!(
            dense.get("solver").and_then(|value| value.as_str()),
            Some("dense")
        );

        let mut sparse_args: Vec<&str> = base.to_vec();
        sparse_args.extend(["--solver", "sparse"]);
        let (status, sparse_out, err) = run_capture(&sparse_args);
        assert_eq!(status, 0, "{err}");
        let sparse = summary(&sparse_out);
        assert_eq!(
            sparse.get("solver").and_then(|value| value.as_str()),
            Some("sparse")
        );
        let dense_run = dense.get("runId").and_then(|value| value.as_str()).unwrap();
        let sparse_run = sparse
            .get("runId")
            .and_then(|value| value.as_str())
            .unwrap();
        assert_ne!(dense_run, sparse_run);
        // Identical configuration, identical id and text.
        let (status, again, err) = run_capture(&sparse_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(again, sparse_out);

        // Node voltages agree. The summary JSON carries six significant
        // digits, so the CLI-level bound is the rounding unit; the
        // full-precision 1e-9 equivalence is asserted on the shared
        // summaries in icstudio-spice and the MCP manifest tests.
        for node in ["vdd", "in", "out"] {
            let difference = (node_voltage(&dense, node) - node_voltage(&sparse, node)).abs();
            assert!(difference <= 2e-6, "node {node}: difference {difference}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_adaptive_tran_reports_counts_and_matches_the_fixed_final() {
        let root = rc_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "rc",
            "--analysis",
            "tran",
            "--stop-time",
            "6e-3",
            "--time-step",
            "1e-5",
        ];
        let (status, fixed_out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        let fixed = summary(&fixed_out);
        assert!(fixed.get("adaptive").is_none(), "{fixed_out}");
        assert_eq!(
            fixed.get("solver").and_then(|value| value.as_str()),
            Some("dense")
        );

        let mut adaptive_args: Vec<&str> = base.to_vec();
        adaptive_args.push("--adaptive");
        let (status, adaptive_out, err) = run_capture(&adaptive_args);
        assert_eq!(status, 0, "{err}");
        let adaptive = summary(&adaptive_out);
        assert_eq!(
            adaptive.get("solver").and_then(|value| value.as_str()),
            Some("dense")
        );
        assert_ne!(
            adaptive.get("runId").and_then(|value| value.as_str()),
            fixed.get("runId").and_then(|value| value.as_str())
        );
        let counters = adaptive.get("adaptive").expect("adaptive counters");
        let accepted = counters
            .get("accepted")
            .and_then(|value| value.as_i64())
            .unwrap();
        let rejected = counters
            .get("rejected")
            .and_then(|value| value.as_i64())
            .unwrap();
        let min_step = counters
            .get("minStep")
            .and_then(|value| value.as_f64())
            .unwrap();
        let max_step = counters
            .get("maxStep")
            .and_then(|value| value.as_f64())
            .unwrap();
        assert!(accepted > 0, "accepted {accepted}");
        assert!(rejected > 0, "rejected {rejected}");
        assert!(
            min_step > 0.0 && min_step <= max_step,
            "{min_step}..{max_step}"
        );
        // Bounded preview logic is unchanged.
        assert!(
            adaptive
                .get("signals")
                .and_then(|value| value.as_array())
                .unwrap()
                .iter()
                .all(|signal| signal
                    .get("preview")
                    .and_then(|value| value.as_array())
                    .unwrap()
                    .len()
                    <= 16)
        );
        // Final RC output agrees with the fixed-step reference.
        let difference = (signal_last(&fixed, "out") - signal_last(&adaptive, "out")).abs();
        assert!(difference < 5e-3, "final difference {difference}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A project root holding a stored NMOS common-source stage: a 1.8 V
    /// supply through `rval` (default 10k, a schematic parameter so
    /// `--param` can override it) to drain `d`, gate biased at 0.6 V, source
    /// grounded. The `open_demo_bsim4` package declares only an `nmos`
    /// model, so this (not the PMOS inverter) is the BSIM4 temperature
    /// fixture; the drain voltage converts drain-current changes into a
    /// node voltage the summary can show.
    fn bsim_nmos_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-simulate-temperature-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "simulate-temperature-demo",
            icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let stage = Schematic::new("bsimnmos")
            .unwrap()
            .with_port("d")
            .unwrap()
            .with_parameter("rval", "10k")
            .unwrap()
            .with_instance(
                Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("VG", DeviceKind::VoltageSource, nets(&["g", "0"]), "0.6")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("RD", DeviceKind::Resistor, nets(&["vdd", "d"]), "rval")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["d", "g", "0", "0"]),
                    "nmos",
                )
                .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&directory, 0, &stage).expect("save schematic");
        directory
    }

    #[test]
    fn simulate_temperature_celsius_bsim_hot_drain_falls_and_run_id_changes() {
        let root = bsim_nmos_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "bsimnmos",
            "--analysis",
            "op",
            "--package",
            "open_demo_bsim4",
        ];

        // Absent temperature: the historical run, byte-identical on repeat
        // (existing default-run tests elsewhere pin the same property for
        // the Level-1 fixtures; here it is pinned for the BSIM4 package).
        let (status, default_out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        let (status, again_out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        assert_eq!(again_out, default_out);
        let default = summary(&default_out);
        let default_run = default
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("default run id")
            .to_string();
        assert!(default_run.starts_with("bsimnmos-op-"), "{default_run}");
        let nominal_drain = node_voltage(&default, "d");
        assert_eq!(node_voltage(&default, "g"), 0.6);

        // Explicit 27 C is the BSIM card nominal temperature (300.15 K):
        // the voltages reproduce the absent-temperature run exactly, but
        // the run id differs, because `Some(300.15)` is folded into the
        // identity while absent adds nothing (see `run_input_text`).
        let mut nominal_args: Vec<&str> = base.to_vec();
        nominal_args.extend(["--temperature-celsius", "27"]);
        let (status, out, err) = run_capture(&nominal_args);
        assert_eq!(status, 0, "{err}");
        let nominal = summary(&out);
        assert_eq!(node_voltage(&nominal, "d"), nominal_drain);
        assert_ne!(
            nominal.get("runId").and_then(|value| value.as_str()),
            Some(default_run.as_str())
        );

        // 125 C (398.15 K, +98 K over nominal). Direction from the BSIM4
        // demo card equations (`icstudio-models`): KT1 = -1e-3 V/K lowers
        // Vth by 98 mV, while UTE = -1.5 scales mobility by
        // (398.15/300.15)^-1.5 ~= 0.65. At this bias (Vg = 0.6 V, drain
        // near 1.4 V) the nominal overdrive is ~0.22 V, so the +98 mV
        // overdrive growth (factor ~1.4, squared ~2.0 in saturation)
        // outweighs the 0.65 mobility factor: drain current rises and
        // the drain node, pulled up through RD, falls.
        let mut hot_args: Vec<&str> = base.to_vec();
        hot_args.extend(["--temperature-celsius", "125"]);
        let (status, out, err) = run_capture(&hot_args);
        assert_eq!(status, 0, "{err}");
        let hot = summary(&out);
        let hot_run = hot
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("hot run id");
        assert!(hot_run.starts_with("bsimnmos-op-"), "{hot_run}");
        assert_ne!(hot_run, default_run);
        let hot_drain = node_voltage(&hot, "d");
        assert!(
            hot_drain < nominal_drain - 0.05,
            "hot drain {hot_drain} should fall well below nominal {nominal_drain}"
        );
        // The gate node is source-driven and does not move.
        assert_eq!(node_voltage(&hot, "g"), 0.6);
        // No new summary member: the shape is the default run's shape,
        // with only the run id (and the temperature-sensitive voltages)
        // changed. The absent-temperature identity is the record of the
        // corner, mirroring how solver/adaptive ride the run id.
        for key in ["temperatureCelsius", "temperatureK", "temperature"] {
            assert!(hot.get(key).is_none(), "summary gained '{key}': {out}");
            assert!(default.get(key).is_none(), "summary gained '{key}': {out}");
        }
        assert!(hot.get("nodeVoltages").is_some());
        assert_eq!(
            hot.get("solver").and_then(|value| value.as_str()),
            Some("dense")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_temperature_celsius_netlist_and_param_paths() {
        let root = bsim_nmos_project();
        let path = root.to_string_lossy().to_string();

        // Netlist mode: flatten the stored stage to a SPICE file (the same
        // helper pattern as the inverter netlist test) and run the file.
        let top =
            icstudio_schematic::SchematicStore::open(&root, "bsimnmos").expect("open bsimnmos");
        let library = icstudio_spice::schematic_library(&root).expect("schematic library");
        let flattened = icstudio_schematic::netlist(&top, &library).expect("flatten bsimnmos");
        let text =
            icstudio_netlist::SpiceWriter::canonical_text(&flattened).expect("canonical text");
        let file = root.join("bsimnmos.spice");
        std::fs::write(&file, text).expect("write netlist file");
        let netlist = file.to_string_lossy().to_string();
        let netlist_base = [
            "simulate",
            "--path",
            path.as_str(),
            "--netlist",
            netlist.as_str(),
            "--analysis",
            "op",
            "--package",
            "open_demo_bsim4",
        ];
        let (status, out, err) = run_capture(&netlist_base);
        assert_eq!(status, 0, "{err}");
        let netlist_default = summary(&out);
        let netlist_default_run = netlist_default
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("netlist default run id")
            .to_string();
        let mut hot_args: Vec<&str> = netlist_base.to_vec();
        hot_args.extend(["--temperature-celsius", "125"]);
        let (status, out, err) = run_capture(&hot_args);
        assert_eq!(status, 0, "{err}");
        let netlist_hot = summary(&out);
        // Same direction as schematic mode: hotter, more drain current,
        // lower drain node -- and its own run id.
        assert!(
            node_voltage(&netlist_hot, "d") < node_voltage(&netlist_default, "d") - 0.05,
            "netlist hot drain {} vs default {}",
            node_voltage(&netlist_hot, "d"),
            node_voltage(&netlist_default, "d")
        );
        assert_ne!(
            netlist_hot.get("runId").and_then(|value| value.as_str()),
            Some(netlist_default_run.as_str())
        );

        // `--param` overridden path: `rval=20k` alone lowers the drain
        // (larger drop across RD); adding 125 C lowers it further still
        // (the same KT1-driven current rise), with a distinct run id.
        let schematic_base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "bsimnmos",
            "--analysis",
            "op",
            "--package",
            "open_demo_bsim4",
            "--param",
            "rval=20k",
        ];
        let (status, out, err) = run_capture(&schematic_base);
        assert_eq!(status, 0, "{err}");
        let param_only = summary(&out);
        let param_run = param_only
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("param run id")
            .to_string();
        let param_drain = node_voltage(&param_only, "d");
        assert!(
            param_drain < node_voltage(&netlist_default, "d"),
            "20k drain {param_drain} should sit below the 10k drain {}",
            node_voltage(&netlist_default, "d")
        );

        let mut combined_args: Vec<&str> = schematic_base.to_vec();
        combined_args.extend(["--temperature-celsius", "125"]);
        let (status, out, err) = run_capture(&combined_args);
        assert_eq!(status, 0, "{err}");
        let combined = summary(&out);
        assert!(
            node_voltage(&combined, "d") < param_drain - 0.05,
            "combined hot drain {} vs param-only {param_drain}",
            node_voltage(&combined, "d")
        );
        assert_ne!(
            combined.get("runId").and_then(|value| value.as_str()),
            Some(param_run.as_str())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_temperature_celsius_rejects_invalid_values_before_any_run() {
        let root = bsim_nmos_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "bsimnmos",
            "--analysis",
            "op",
            "--package",
            "open_demo_bsim4",
        ];

        // Out-of-range (kelvin <= 0 after conversion), non-finite, and
        // unparseable inputs are named usage errors echoing the value.
        for value in ["-300", "-273.15", "abc", "inf", "nan"] {
            let mut arguments: Vec<&str> = base.to_vec();
            arguments.extend(["--temperature-celsius", value]);
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{value}");
            assert!(out.is_empty(), "{value}");
            assert!(err.contains("--temperature-celsius"), "{value}: {err}");
            assert!(err.contains(&format!("'{value}'")), "{value}: {err}");
            assert!(err.contains("Usage: icstudio"), "{value}: {err}");
        }

        // The out-of-range message names the Celsius input and the bound.
        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend(["--temperature-celsius", "-300"]);
        let (status, _, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(err.contains("-273.15"), "{err}");
        assert!(err.contains("kelvin"), "{err}");

        // A missing value never consumes the next option and is a usage
        // error naming the option.
        let mut arguments: Vec<&str> = base.to_vec();
        arguments.push("--temperature-celsius");
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("--temperature-celsius requires a value"),
            "{err}"
        );
        assert!(err.contains("Usage: icstudio"), "{err}");

        // No run was started: nothing was persisted.
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_rejects_a_bad_solver_and_adaptive_on_non_tran() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "inverter",
        ];

        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend(["--analysis", "op", "--solver", "iterative"]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("unknown solver 'iterative'; expected 'dense' or 'sparse'"),
            "{err}"
        );

        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend(["--analysis", "op", "--adaptive"]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("adaptive is only supported for tran"), "{err}");

        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend([
            "--analysis",
            "ac",
            "--start-frequency",
            "1e3",
            "--stop-frequency",
            "1e9",
            "--points",
            "5",
            "--adaptive",
        ]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("adaptive is only supported for tran"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_tran_prints_a_bounded_sweep_summary() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "inverter",
            "--analysis",
            "tran",
            "--stop-time",
            "1e-9",
            "--time-step",
            "1e-11",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("analysis").and_then(|value| value.as_str()),
            Some("tran")
        );
        assert!(
            parsed
                .get("runId")
                .and_then(|value| value.as_str())
                .unwrap()
                .starts_with("inverter-tran-")
        );
        // 101 time points, but at most 16 are kept per signal.
        assert_eq!(
            parsed.get("points").and_then(|value| value.as_i64()),
            Some(101)
        );
        assert_eq!(
            parsed.get("sampled").and_then(|value| value.as_i64()),
            Some(16)
        );
        let signals = parsed
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("signals");
        assert!(!signals.is_empty());
        for signal in signals {
            for member in ["min", "max", "first", "last"] {
                assert!(
                    signal
                        .get(member)
                        .and_then(|value| value.as_f64())
                        .is_some()
                );
            }
            assert!(
                signal
                    .get("preview")
                    .and_then(|value| value.as_array())
                    .unwrap()
                    .len()
                    <= 16
            );
        }
        // Persistence stores the exact transient result set under the run id.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "inverter",
            "--analysis",
            "tran",
            "--stop-time",
            "1e-9",
            "--time-step",
            "1e-11",
            "--persist",
        ]);
        assert_eq!(status, 0, "{err}");
        let persisted = summary(&out);
        let run = persisted
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run")
            .to_string();
        let stored =
            icstudio_results::ResultStore::open(&root.join(".icstudio/results").join(&run))
                .expect("persisted transient manifest");
        assert_eq!(stored.manifest().analysis, "tran");
        assert_eq!(stored.manifest().run_id, run);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_ac_and_noise_print_bounded_sweep_summaries() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();
        for analysis in ["ac", "noise"] {
            let mut arguments = vec![
                "simulate",
                "--path",
                path.as_str(),
                "--schematic",
                "inverter",
                "--analysis",
                analysis,
                "--start-frequency",
                "1e3",
                "--stop-frequency",
                "1e9",
                "--points",
                "5",
            ];
            if analysis == "noise" {
                arguments.extend(["--output-node", "out", "--input-source", "VIN"]);
            }
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 0, "{analysis}: {err}");
            let summary = summary(&out);
            assert_eq!(
                summary.get("analysis").and_then(|value| value.as_str()),
                Some(analysis)
            );
            assert!(
                summary
                    .get("runId")
                    .and_then(|value| value.as_str())
                    .unwrap()
                    .starts_with(&format!("inverter-{analysis}-"))
            );
            assert_eq!(
                summary.get("points").and_then(|value| value.as_i64()),
                Some(5)
            );
            let signals = summary
                .get("signals")
                .and_then(|value| value.as_array())
                .expect("signals");
            assert!(!signals.is_empty());
            for signal in signals {
                assert!(
                    signal
                        .get("preview")
                        .and_then(|value| value.as_array())
                        .unwrap()
                        .len()
                        <= 16
                );
            }
            if analysis == "noise" {
                assert_eq!(
                    summary.get("outputNode").and_then(|value| value.as_str()),
                    Some("out")
                );
                assert_eq!(
                    summary.get("inputSource").and_then(|value| value.as_str()),
                    Some("V_VIN")
                );
                assert!(summary.get("integratedOutputVariance").is_some());
            }
        }
        // An unknown noise input source is rejected with the valid names.
        let (status, _, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "inverter",
            "--analysis",
            "noise",
            "--start-frequency",
            "1e3",
            "--stop-frequency",
            "1e6",
            "--points",
            "3",
            "--input-source",
            "NOPE",
        ]);
        assert_eq!(status, 1);
        assert!(err.contains("unknown independent source 'NOPE'"), "{err}");
        assert!(err.contains("V_VIN"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_rejects_bad_analyses_and_parameters() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();
        let base = [
            "simulate",
            "--path",
            path.as_str(),
            "--schematic",
            "inverter",
        ];

        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend(["--analysis", "bogus"]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unsupported analysis 'bogus'"), "{err}");

        // Missing analysis parameters are usage errors.
        for (analysis, given, missing) in [
            ("tran", vec![], "--stop-time"),
            ("ac", vec![], "--start-frequency"),
            (
                "noise",
                vec!["--start-frequency", "1e3", "--stop-frequency", "1e6"],
                "--points",
            ),
        ] {
            let mut arguments: Vec<&str> = base.to_vec();
            arguments.push("--analysis");
            arguments.push(analysis);
            arguments.extend(given);
            let (status, _, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{analysis}");
            assert!(err.contains(missing), "{analysis}: {err}");
        }

        // Numeric ranges are rejected by the engine, not silently clamped.
        let mut arguments: Vec<&str> = base.to_vec();
        arguments.extend([
            "--analysis",
            "tran",
            "--stop-time",
            "0",
            "--time-step",
            "1e-11",
        ]);
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("must be positive"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_persist_writes_the_shared_result_manifest() {
        let root = simulate_project();
        let path = root.to_string_lossy().to_string();
        let arguments = [
            "simulate",
            "--path",
            &path,
            "--schematic",
            "divider",
            "--analysis",
            "op",
            "--persist",
        ];
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        let first = summary(&out);
        let run = first
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run");
        assert_eq!(
            first.get("runId").and_then(|value| value.as_str()),
            Some(run)
        );
        let directory = root.join(".icstudio/results").join(run);
        assert!(directory.join("manifest.icres").is_file());
        let stored = icstudio_results::ResultStore::open(&directory).expect("reopen results");
        assert_eq!(stored.manifest().run_id, run);
        assert_eq!(stored.manifest().analysis, "op");
        assert_eq!(stored.manifest().solver, icstudio_spice::SOLVER);
        // A second identical run is deterministic and idempotent.
        let (status, again, _) = run_capture(&arguments);
        assert_eq!(status, 0);
        let again = summary(&again);
        assert_eq!(
            again.get("persistedRun").and_then(|value| value.as_str()),
            Some(run)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_reports_the_mcp_messages_for_unknown_schematic_and_package() {
        let root = simulate_project();
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "missing",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: cannot read schematic 'missing':"),
            "{err}"
        );

        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "divider",
            "--analysis",
            "op",
            "--package",
            "acme",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert_eq!(
            err,
            "icstudio: unknown model package 'acme'; expected 'open_demo_level1' or 'open_demo_bsim4'\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// `simulate --schematic divider --analysis op` arguments for `path`,
    /// extended with `extra`.
    fn simulate_op_args<'a>(path: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
        let mut arguments = vec![
            "simulate",
            "--path",
            path,
            "--schematic",
            "divider",
            "--analysis",
            "op",
        ];
        arguments.extend(extra.iter().copied());
        arguments
    }

    /// A project root holding a divider whose resistors take their values
    /// from the schematic parameters `rval` and `r2val` (both `1k`), driven
    /// by a 1 V source: the output is 0.5 by default, 1/3 with `rval=2k`,
    /// and 0.6 with `rval=2k` and `r2val=3k`.
    fn simulate_param_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-simulate-param-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        // A leftover directory from an aborted run must not make `create` fail.
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "simulate-param-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let divider = Schematic::new("divider")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_parameter("rval", "1k")
            .unwrap()
            .with_parameter("r2val", "1k")
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&directory, 0, &divider).expect("save schematic");
        directory
    }

    #[test]
    fn simulate_param_override_changes_the_run_without_touching_the_stored_schematic() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let schematic_file = root.join(".icstudio/schematics/divider.icsch");
        let bytes_before = std::fs::read(&schematic_file).expect("stored schematic bytes");
        let stored_before =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");

        // Default run: a 1k/1k divider halves the 1 V input.
        let (status, out, err) = run_capture(&simulate_op_args(&path, &[]));
        assert_eq!(status, 0, "{err}");
        let default = summary(&out);
        assert_eq!(node_voltage(&default, "out"), 0.5);
        let default_run = default
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("default run id")
            .to_string();

        // Overriding `rval` to 2k moves the output to one third of the input
        // and gives the run its own identity.
        let (status, out, err) = run_capture(&simulate_op_args(&path, &["--param", "rval=2k"]));
        assert_eq!(status, 0, "{err}");
        let overridden = summary(&out);
        let output = node_voltage(&overridden, "out");
        assert!((output - 1.0 / 3.0).abs() < 1e-6, "output {output}");
        let overridden_run = overridden
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("overridden run id");
        assert!(
            overridden_run.starts_with("divider-op-"),
            "{overridden_run}"
        );
        assert_ne!(overridden_run, default_run);

        // Overriding with the declared value reproduces the default run
        // exactly, including its run id.
        let (status, out, err) = run_capture(&simulate_op_args(&path, &["--param", "rval=1k"]));
        assert_eq!(status, 0, "{err}");
        let same = summary(&out);
        assert_eq!(node_voltage(&same, "out"), 0.5);
        assert_eq!(
            same.get("runId").and_then(|value| value.as_str()),
            Some(default_run.as_str())
        );

        // The stored schematic is untouched: same bytes, revision, and
        // declared parameter values.
        let bytes_after = std::fs::read(&schematic_file).expect("stored schematic bytes");
        assert_eq!(bytes_after, bytes_before);
        let stored_after =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(stored_after.revision(), stored_before.revision());
        assert_eq!(
            stored_after.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        assert_eq!(
            stored_after.parameters().get("r2val").map(String::as_str),
            Some("1k")
        );

        // Persisted through the normal result persistence only.
        let (status, out, err) = run_capture(&simulate_op_args(
            &path,
            &["--param", "rval=2k", "--persist"],
        ));
        assert_eq!(status, 0, "{err}");
        let persisted = summary(&out);
        let run = persisted
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run");
        assert_eq!(
            persisted.get("runId").and_then(|value| value.as_str()),
            Some(run)
        );
        let directory = root.join(".icstudio/results").join(run);
        assert!(directory.join("manifest.icres").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_param_multiple_unknown_and_invalid_parameters() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Several overrides apply together: 2k over 3k gives 3/5 of 1 V.
        let (status, out, err) = run_capture(&simulate_op_args(
            &path,
            &["--param", "rval=2k", "--param", "r2val=3k"],
        ));
        assert_eq!(status, 0, "{err}");
        let output = node_voltage(&summary(&out), "out");
        assert!((output - 0.6).abs() < 1e-6, "output {output}");

        // A parameter the schematic does not declare is added, as
        // `with_parameter` allows; the netlister substitutes only
        // referenced parameters, so an unused new one changes nothing.
        let (status, out, err) = run_capture(&simulate_op_args(&path, &["--param", "unused=7k"]));
        assert_eq!(status, 0, "{err}");
        assert_eq!(node_voltage(&summary(&out), "out"), 0.5);

        // A name schematic validation rejects (embedded whitespace) is
        // reported named by its spec.
        let (status, out, err) = run_capture(&simulate_op_args(&path, &["--param", "my param=1k"]));
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("invalid --param 'my param=1k'"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_param_rejects_duplicate_and_malformed_specs() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // The same parameter twice is a usage error naming the repeat.
        let (status, out, err) = run_capture(&simulate_op_args(
            &path,
            &["--param", "rval=2k", "--param", "rval=3k"],
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("duplicate --param 'rval'"), "{err}");
        assert!(err.contains("'rval=3k'"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");

        // Missing `=`, empty name, and empty value are usage errors
        // echoing the spec.
        for spec in ["rval", "=2k", "rval="] {
            let (status, out, err) = run_capture(&simulate_op_args(&path, &["--param", spec]));
            assert_eq!(status, 1, "{spec}");
            assert!(out.is_empty(), "{spec}");
            assert!(
                err.contains(&format!("invalid --param '{spec}'")),
                "{spec}: {err}"
            );
            assert!(err.contains("Usage: icstudio"), "{spec}: {err}");
        }

        // Overrides apply to stored schematics only, never to netlist runs.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            "whatever.spice",
            "--analysis",
            "op",
            "--param",
            "rval=2k",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--param requires --schematic"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_dc_honours_param_overrides() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "divider",
            "--analysis",
            "dc",
            "--source",
            "V1",
            "--start",
            "0",
            "--stop",
            "2",
            "--step",
            "1",
            "--output-node",
            "out",
            "--param",
            "rval=2k",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let transfer = parsed.get("transfer").expect("transfer curve");
        let points = transfer
            .get("points")
            .and_then(|value| value.as_array())
            .expect("transfer points");
        let last = points.last().unwrap();
        assert_eq!(
            last.get("input").and_then(|value| value.as_f64()),
            Some(2.0)
        );
        // A 2k/1k divider delivers one third of the 2 V input, not one half.
        let output = last
            .get("output")
            .and_then(|value| value.as_f64())
            .expect("transfer output");
        assert!(
            (output - 2.0 / 3.0).abs() < 1e-6,
            "transfer output {output}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// `experiment corners` arguments for `path` and the given sweep.
    fn experiment_corners_args<'a>(
        path: &'a str,
        schematic: &'a str,
        parameter: &'a str,
        values: &'a str,
        measure: &'a str,
    ) -> Vec<&'a str> {
        vec![
            "experiment",
            "corners",
            "--path",
            path,
            "--schematic",
            schematic,
            "--param",
            parameter,
            "--values",
            values,
            "--measure",
            measure,
        ]
    }

    /// `experiment montecarlo` arguments for `path` and the given run.
    fn experiment_montecarlo_args<'a>(
        path: &'a str,
        schematic: &'a str,
        measure: &'a str,
        seed: &'a str,
        samples: &'a str,
        variations: &[&'a str],
    ) -> Vec<&'a str> {
        let mut args = vec![
            "experiment",
            "montecarlo",
            "--path",
            path,
            "--schematic",
            schematic,
            "--measure",
            measure,
            "--seed",
            seed,
            "--samples",
            samples,
        ];
        for variation in variations {
            args.push("--variation");
            args.push(variation);
        }
        args
    }

    #[test]
    fn experiment_corners_sweeps_a_declared_parameter_and_summarizes() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Sweeping `rval` over 1k/2k/3k against the fixed 1k `r2val` moves
        // the divider output through 1/2, 1/3, and 1/4 of the 1 V input.
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "rval", "1k,2k,3k", "out",
        ));
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider")
        );
        assert_eq!(
            parsed.get("parameter").and_then(|value| value.as_str()),
            Some("rval")
        );
        assert_eq!(
            parsed.get("measure").and_then(|value| value.as_str()),
            Some("out")
        );
        let corners = parsed
            .get("corners")
            .and_then(|value| value.as_array())
            .expect("corners array");
        assert_eq!(corners.len(), 3);
        let names: Vec<&str> = corners
            .iter()
            .map(|corner| {
                corner
                    .get("name")
                    .and_then(|value| value.as_str())
                    .expect("corner name")
            })
            .collect();
        assert_eq!(names, ["rval=1k", "rval=2k", "rval=3k"]);
        let values: Vec<f64> = corners
            .iter()
            .map(|corner| {
                assert_eq!(
                    corner.get("error"),
                    Some(&icstudio_platform::json::JsonValue::Null)
                );
                corner
                    .get("value")
                    .and_then(|value| value.as_f64())
                    .expect("corner value")
            })
            .collect();
        for (actual, expected) in values.iter().zip([0.5, 1.0 / 3.0, 0.25]) {
            assert!(
                (actual - expected).abs() < 1e-6,
                "corner value {actual}, expected {expected}"
            );
        }
        // The summary is exactly the direct summary of the corner values.
        let expected_summary =
            icstudio_experiment::Summary::from_measurements(&values).expect("direct summary");
        let actual_summary = parsed.get("summary").expect("summary object");
        assert_eq!(
            actual_summary.get("count").and_then(|value| value.as_i64()),
            Some(expected_summary.count as i64)
        );
        for (field, expected) in [
            ("mean", expected_summary.mean),
            ("stddev", expected_summary.stddev),
            ("min", expected_summary.min),
            ("max", expected_summary.max),
            ("p05", expected_summary.p05),
            ("p50", expected_summary.p50),
            ("p95", expected_summary.p95),
        ] {
            let actual = actual_summary
                .get(field)
                .and_then(|value| value.as_f64())
                .expect("summary field");
            assert!(
                (actual - expected).abs() <= 1e-12,
                "{field}: {actual} vs {expected}"
            );
        }
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        // No persistence was requested, and the stored schematic is untouched.
        assert!(!root.join(".icstudio/results").exists());
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_corners_unknown_measure_node_fails_every_corner_without_summary() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Documented choice (see `experiment_corners_command`): the sweep
        // exits 0 with structured per-corner errors, a null summary, and
        // failed=3, matching `run_corners_checked`'s non-aborting semantics.
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path,
            "divider",
            "rval",
            "1k,2k,3k",
            "missing-node",
        ));
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        let corners = parsed
            .get("corners")
            .and_then(|value| value.as_array())
            .expect("corners array");
        assert_eq!(corners.len(), 3);
        for corner in corners {
            assert_eq!(
                corner.get("value"),
                Some(&icstudio_platform::json::JsonValue::Null)
            );
            let error = corner
                .get("error")
                .and_then(|value| value.as_str())
                .expect("corner error");
            assert!(error.contains("missing-node"), "{error}");
        }
        assert_eq!(
            parsed.get("summary"),
            Some(&icstudio_platform::json::JsonValue::Null)
        );
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(3)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_corners_persist_stores_one_distinct_run_per_corner() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Without `--persist` the legacy output carries no `persistedRuns`
        // key and nothing is stored.
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "rval", "1k,2k,3k", "out",
        ));
        assert_eq!(status, 0, "{err}");
        assert!(summary(&out).get("persistedRuns").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());

        let mut args = experiment_corners_args(&path, "divider", "rval", "1k,2k,3k", "out");
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 3);
        let run_ids: Vec<&str> = persisted
            .iter()
            .map(|run| run.as_str().expect("persisted run id"))
            .collect();
        for run in &run_ids {
            assert!(run.starts_with("divider-op-"), "{run}");
        }
        // Distinct referenced overrides hash into distinct run ids (the
        // canonical flattened netlist text differs per corner).
        let distinct: std::collections::BTreeSet<&str> = run_ids.iter().copied().collect();
        assert_eq!(distinct.len(), 3, "{run_ids:?}");

        // `results list` gains exactly those three runs.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed_json = summary(&out);
        let listed = listed_json
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array")
            .iter()
            .map(|run| run.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed.len(), 3, "{out}");
        let listed_set: std::collections::BTreeSet<Option<&str>> = listed.iter().copied().collect();
        assert_eq!(
            listed_set,
            run_ids
                .iter()
                .map(|run| Some(*run))
                .collect::<std::collections::BTreeSet<_>>()
        );

        // `results show` and `results stats` on the middle persisted run
        // (`rval=2k`) report the corner's measured `out` voltage, 1/3.
        let run = run_ids[1];
        let (status, out, err) = run_capture(&["results", "show", "--path", &path, "--run", run]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        assert_eq!(
            shown
                .get("manifest")
                .and_then(|manifest| manifest.get("runId"))
                .and_then(|value| value.as_str()),
            Some(run)
        );
        let shown_out = shown
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("shown signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("shown `out` signal");
        for field in ["min", "max", "first", "last"] {
            let actual = shown_out
                .get(field)
                .and_then(|value| value.as_f64())
                .expect("shown field");
            assert!((actual - 1.0 / 3.0).abs() < 1e-9, "show {field}: {actual}");
        }
        let (status, out, err) = run_capture(&["results", "stats", "--path", &path, "--run", run]);
        assert_eq!(status, 0, "{err}");
        let stats = summary(&out);
        let stats_out = stats
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("stats signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("stats `out` signal");
        for field in ["mean", "min", "max", "p50"] {
            let actual = stats_out
                .get(field)
                .and_then(|value| value.as_f64())
                .expect("stats field");
            assert!((actual - 1.0 / 3.0).abs() < 1e-9, "stats {field}: {actual}");
        }

        // The stored schematic is untouched by persistence.
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_corners_persist_failed_measure_stores_no_run() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        let mut args =
            experiment_corners_args(&path, "divider", "rval", "1k,2k,3k", "missing-node");
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 3);
        for entry in persisted {
            assert_eq!(entry, &icstudio_platform::json::JsonValue::Null);
        }
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(3)
        );
        // No run was stored for any failed corner.
        assert!(!root.join(".icstudio/results").exists());
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("runIds")
                .and_then(|value| value.as_array())
                .expect("runIds array")
                .len(),
            0
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_corners_rejects_an_undeclared_parameter_before_simulating() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "nope", "1k,2k", "out",
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(
                "experiment corners --param 'nope' is not declared on schematic 'divider'"
            ),
            "{err}"
        );
        assert!(err.contains("rval"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_corners_usage_errors_and_unknown_schematic() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Empty list and empty entries are usage errors naming `--values`.
        for values in ["", "1k,,2k", "1k,", ",1k"] {
            let (status, out, err) = run_capture(&experiment_corners_args(
                &path, "divider", "rval", values, "out",
            ));
            assert_eq!(status, 1, "{values}");
            assert!(out.is_empty(), "{values}");
            assert!(err.contains("--values"), "{values}: {err}");
            assert!(err.contains("Usage: icstudio"), "{values}: {err}");
        }

        // More than the documented 64-value bound is a usage error.
        let many = vec!["1k"; 65].join(",");
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "rval", &many, "out",
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("--values accepts at most 64 values; got 65"),
            "{err}"
        );

        // Every missing option is a usage error naming that option.
        let missing_path: Vec<&str> = vec![
            "experiment",
            "corners",
            "--schematic",
            "divider",
            "--param",
            "rval",
            "--values",
            "1k",
            "--measure",
            "out",
        ];
        let (status, out, err) = run_capture(&missing_path);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("experiment corners requires --path"), "{err}");
        for (args, option) in [
            (
                vec![
                    "experiment",
                    "corners",
                    "--path",
                    path.as_str(),
                    "--param",
                    "rval",
                    "--values",
                    "1k",
                    "--measure",
                    "out",
                ],
                "--schematic",
            ),
            (
                vec![
                    "experiment",
                    "corners",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--values",
                    "1k",
                    "--measure",
                    "out",
                ],
                "--param",
            ),
            (
                vec![
                    "experiment",
                    "corners",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--param",
                    "rval",
                    "--measure",
                    "out",
                ],
                "--values",
            ),
            (
                vec![
                    "experiment",
                    "corners",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--param",
                    "rval",
                    "--values",
                    "1k",
                ],
                "--measure",
            ),
        ] {
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{option}");
            assert!(out.is_empty(), "{option}");
            assert!(
                err.contains(&format!("experiment corners requires {option}")),
                "{option}: {err}"
            );
            assert!(err.contains("Usage: icstudio"), "{option}: {err}");
        }

        // The group itself and its subcommands are usage-checked.
        for (args, text) in [
            (vec!["experiment"], "experiment requires a subcommand"),
            (
                vec!["experiment", "frobnicate"],
                "unknown experiment command 'frobnicate'",
            ),
        ] {
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{text}");
            assert!(out.is_empty(), "{text}");
            assert!(err.contains(text), "{text}: {err}");
        }

        // A nonexistent schematic keeps the existing named error.
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "missing", "rval", "1k", "out",
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("unknown schematic 'missing'; available: divider"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_uniform_draws_match_direct_samples_and_analytic_divider() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider")
        );
        assert_eq!(
            parsed.get("measure").and_then(|value| value.as_str()),
            Some("out")
        );
        assert_eq!(
            parsed.get("seed").and_then(|value| value.as_i64()),
            Some(42)
        );
        assert_eq!(
            parsed.get("algorithm").and_then(|value| value.as_str()),
            Some(icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION)
        );
        // The direct draws the CLI must reproduce, in order.
        let direct = icstudio_experiment::MonteCarlo {
            seed: 42,
            samples: 4,
            variations: vec![icstudio_experiment::Variation {
                parameter: "rval".to_string(),
                distribution: icstudio_experiment::Distribution::Uniform {
                    low: 1000.0,
                    high: 3000.0,
                },
            }],
        }
        .samples();
        let samples = parsed
            .get("samples")
            .and_then(|value| value.as_array())
            .expect("samples array");
        assert_eq!(samples.len(), 4);
        let mut values: Vec<f64> = Vec::new();
        for (index, sample) in samples.iter().enumerate() {
            assert_eq!(
                sample.get("index").and_then(|value| value.as_i64()),
                Some(index as i64)
            );
            assert_eq!(
                sample.get("error"),
                Some(&icstudio_platform::json::JsonValue::Null)
            );
            let parameters = sample.get("parameters").expect("parameters object");
            let drawn = parameters
                .get("rval")
                .and_then(|value| value.as_f64())
                .expect("drawn rval");
            let expected_draw = direct[index]["rval"];
            assert!(
                (drawn - expected_draw).abs() <= 1e-9,
                "sample {index}: drawn {drawn}, expected {expected_draw}"
            );
            let value = sample
                .get("value")
                .and_then(|value| value.as_f64())
                .expect("sample value");
            // Analytic divider: 1 V in, fixed r2val=1000, so
            // out = r2 / (rval + r2) with r2 = 1000.
            let expected_value = 1000.0 / (expected_draw + 1000.0);
            assert!(
                (value - expected_value).abs() <= 1e-9,
                "sample {index}: value {value}, expected {expected_value}"
            );
            values.push(value);
        }
        // The summary is exactly the direct summary of the sample values.
        let expected_summary =
            icstudio_experiment::Summary::from_measurements(&values).expect("direct summary");
        let actual_summary = parsed.get("summary").expect("summary object");
        assert_eq!(
            actual_summary.get("count").and_then(|value| value.as_i64()),
            Some(expected_summary.count as i64)
        );
        for (field, expected) in [
            ("mean", expected_summary.mean),
            ("stddev", expected_summary.stddev),
            ("min", expected_summary.min),
            ("max", expected_summary.max),
            ("p05", expected_summary.p05),
            ("p50", expected_summary.p50),
            ("p95", expected_summary.p95),
        ] {
            let actual = actual_summary
                .get(field)
                .and_then(|value| value.as_f64())
                .expect("summary field");
            assert!(
                (actual - expected).abs() <= 1e-12,
                "{field}: {actual} vs {expected}"
            );
        }
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        // No persistence was requested, and the stored schematic is untouched.
        assert!(!root.join(".icstudio/results").exists());
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        assert_eq!(
            stored.parameters().get("r2val").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_normal_draws_match_direct_samples_and_analytic_divider() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "7",
            "3",
            &["rval=normal(2000,250)"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        let direct = icstudio_experiment::MonteCarlo {
            seed: 7,
            samples: 3,
            variations: vec![icstudio_experiment::Variation {
                parameter: "rval".to_string(),
                distribution: icstudio_experiment::Distribution::Normal {
                    mean: 2000.0,
                    stddev: 250.0,
                },
            }],
        }
        .samples();
        let samples = parsed
            .get("samples")
            .and_then(|value| value.as_array())
            .expect("samples array");
        assert_eq!(samples.len(), 3);
        for (index, sample) in samples.iter().enumerate() {
            let drawn = sample
                .get("parameters")
                .expect("parameters object")
                .get("rval")
                .and_then(|value| value.as_f64())
                .expect("drawn rval");
            let expected_draw = direct[index]["rval"];
            assert!(
                (drawn - expected_draw).abs() <= 1e-9,
                "sample {index}: drawn {drawn}, expected {expected_draw}"
            );
            let value = sample
                .get("value")
                .and_then(|value| value.as_f64())
                .expect("sample value");
            let expected_value = 1000.0 / (expected_draw + 1000.0);
            assert!(
                (value - expected_value).abs() <= 1e-9,
                "sample {index}: value {value}, expected {expected_value}"
            );
        }
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_is_deterministic_for_the_same_seed() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let (status_again, out_again, err_again) = run_capture(&args);
        assert_eq!(status_again, 0, "{err_again}");
        assert_eq!(out, out_again);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_unknown_measure_node_fails_every_sample_without_summary() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "missing-node",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
        );
        // Documented structured-partial choice (see
        // `experiment_montecarlo_command`): exit 0 with per-sample errors,
        // a null summary, and failed=4.
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        let samples = parsed
            .get("samples")
            .and_then(|value| value.as_array())
            .expect("samples array");
        assert_eq!(samples.len(), 4);
        for (index, sample) in samples.iter().enumerate() {
            assert_eq!(
                sample.get("index").and_then(|value| value.as_i64()),
                Some(index as i64)
            );
            // The drawn parameters are still reported for failed samples.
            assert!(
                sample
                    .get("parameters")
                    .expect("parameters object")
                    .get("rval")
                    .and_then(|value| value.as_f64())
                    .is_some(),
                "sample {index} parameters"
            );
            assert_eq!(
                sample.get("value"),
                Some(&icstudio_platform::json::JsonValue::Null)
            );
            let error = sample
                .get("error")
                .and_then(|value| value.as_str())
                .expect("sample error");
            assert!(error.contains("missing-node"), "{error}");
        }
        assert_eq!(
            parsed.get("summary"),
            Some(&icstudio_platform::json::JsonValue::Null)
        );
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(4)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_persist_stores_one_run_per_sample() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let base = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
        );

        // Without `--persist`: no `persistedRuns` key, nothing stored.
        let (status, out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        assert!(summary(&out).get("persistedRuns").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());

        let mut args = base.clone();
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        let samples = parsed
            .get("samples")
            .and_then(|value| value.as_array())
            .expect("samples array");
        assert_eq!(samples.len(), 4);
        let first_value = samples[0]
            .get("value")
            .and_then(|value| value.as_f64())
            .expect("first sample value");
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        // One persisted entry per sample, in sample order.
        assert_eq!(persisted.len(), samples.len());
        let run_ids: Vec<&str> = persisted
            .iter()
            .map(|run| run.as_str().expect("persisted run id"))
            .collect();
        for run in &run_ids {
            assert!(run.starts_with("divider-op-"), "{run}");
        }
        let distinct: std::collections::BTreeSet<&str> = run_ids.iter().copied().collect();
        assert_eq!(distinct.len(), 4, "{run_ids:?}");

        // `results list` gains exactly the four sample runs.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed_json = summary(&out);
        let listed = listed_json
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array")
            .iter()
            .map(|run| run.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed.len(), 4, "{out}");
        let listed_set: std::collections::BTreeSet<Option<&str>> = listed.iter().copied().collect();
        assert_eq!(
            listed_set,
            run_ids
                .iter()
                .map(|run| Some(*run))
                .collect::<std::collections::BTreeSet<_>>()
        );

        // `results stats` on the first persisted run reproduces that
        // sample's measured `out` value.
        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", run_ids[0]]);
        assert_eq!(status, 0, "{err}");
        let stats = summary(&out);
        let stats_out = stats
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("stats signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("stats `out` signal");
        let mean = stats_out
            .get("mean")
            .and_then(|value| value.as_f64())
            .expect("stats mean");
        assert!(
            (mean - first_value).abs() < 1e-9,
            "stats mean {mean}, sample value {first_value}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_persist_failed_measure_stores_no_run() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let mut args = experiment_montecarlo_args(
            &path,
            "divider",
            "missing-node",
            "42",
            "3",
            &["rval=uniform(1000,3000)"],
        );
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 3);
        for entry in persisted {
            assert_eq!(entry, &icstudio_platform::json::JsonValue::Null);
        }
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_rejects_an_undeclared_varied_parameter_before_simulating() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // One declared and one undeclared variation: every varied parameter
        // is checked, so the error names the undeclared one.
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "2",
            &["rval=uniform(1000,2000)", "nope=normal(1,1)"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(
                "experiment montecarlo --variation 'nope' is not declared on schematic 'divider'"
            ),
            "{err}"
        );
        assert!(err.contains("rval"), "{err}");
        assert!(err.contains("r2val"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_bad_variation_specs_are_usage_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        for spec in [
            "rval=normal(1000,100",
            "rval=normal1000,100)",
            "rval=normal(1000)",
            "rval=normal(1000,100,5)",
            "rval=normal(1000,inf)",
            "rval=uniform(0,NaN)",
            "rval=uniform(a,b)",
            "rval=foo(1,2)",
            "rval=normal(1000,100)extra",
            "rval",
            "=normal(1,2)",
            "",
        ] {
            let args = experiment_montecarlo_args(&path, "divider", "out", "42", "1", &[spec]);
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{spec}");
            assert!(out.is_empty(), "{spec}");
            assert!(err.contains("--variation"), "{spec}: {err}");
            if !spec.is_empty() {
                assert!(err.contains(spec), "{spec}: {err}");
            }
            assert!(err.contains("Usage: icstudio"), "{spec}: {err}");
        }
        // A parameter varied twice is a named usage error (documented in
        // `parse_experiment_montecarlo_variations`).
        let args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "1",
            &["rval=uniform(1,2)", "rval=normal(1,1)"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("duplicate --variation parameter 'rval'"),
            "{err}"
        );
        assert!(err.contains("rval=normal(1,1)"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        // No --variation at all is a usage error.
        let args = experiment_montecarlo_args(&path, "divider", "out", "42", "1", &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("at least one --variation"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_montecarlo_samples_and_seed_usage_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // --samples must be an integer in 1..=256.
        for samples in ["0", "257", "1.5", "abc", "-1"] {
            let args = experiment_montecarlo_args(
                &path,
                "divider",
                "out",
                "42",
                samples,
                &["rval=uniform(1000,3000)"],
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{samples}");
            assert!(out.is_empty(), "{samples}");
            assert!(err.contains("--samples"), "{samples}: {err}");
            assert!(err.contains(samples), "{samples}: {err}");
            assert!(err.contains("Usage: icstudio"), "{samples}: {err}");
        }
        // --seed must be a u64.
        for seed in ["abc", "-1", "1.5", "18446744073709551616"] {
            let args = experiment_montecarlo_args(
                &path,
                "divider",
                "out",
                seed,
                "1",
                &["rval=uniform(1000,3000)"],
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{seed}");
            assert!(out.is_empty(), "{seed}");
            assert!(err.contains("--seed"), "{seed}: {err}");
            assert!(err.contains(seed), "{seed}: {err}");
            assert!(err.contains("Usage: icstudio"), "{seed}: {err}");
        }
        // Missing required options are usage errors naming the option.
        for (args, option) in [
            (
                vec![
                    "experiment",
                    "montecarlo",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--measure",
                    "out",
                    "--samples",
                    "1",
                    "--variation",
                    "rval=uniform(1,2)",
                ],
                "--seed",
            ),
            (
                vec![
                    "experiment",
                    "montecarlo",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--measure",
                    "out",
                    "--seed",
                    "42",
                    "--variation",
                    "rval=uniform(1,2)",
                ],
                "--samples",
            ),
            (
                vec![
                    "experiment",
                    "montecarlo",
                    "--path",
                    path.as_str(),
                    "--schematic",
                    "divider",
                    "--seed",
                    "42",
                    "--samples",
                    "1",
                    "--variation",
                    "rval=uniform(1,2)",
                ],
                "--measure",
            ),
        ] {
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{option}");
            assert!(out.is_empty(), "{option}");
            assert!(
                err.contains(&format!("experiment montecarlo requires {option}")),
                "{option}: {err}"
            );
            assert!(err.contains("Usage: icstudio"), "{option}: {err}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    /// `experiment yield` arguments for `path` and the given run.
    fn experiment_yield_args<'a>(
        path: &'a str,
        schematic: &'a str,
        measure: &'a str,
        seed: &'a str,
        samples: &'a str,
        variations: &[&'a str],
        spec: &'a str,
    ) -> Vec<&'a str> {
        let mut args = vec![
            "experiment",
            "yield",
            "--path",
            path,
            "--schematic",
            schematic,
            "--measure",
            measure,
            "--seed",
            seed,
            "--samples",
            samples,
        ];
        for variation in variations {
            args.push("--variation");
            args.push(variation);
        }
        args.push("--spec");
        args.push(spec);
        args
    }

    /// Direct Wilson 95% mirror used to check `experiment yield` output
    /// independently of the production helper (same formula as the
    /// library's `yield_estimate`: `z = 1.959963984540054`, clamped to
    /// `[0, 1]`, degenerate ends pinned).
    fn experiment_yield_direct_wilson(passing: usize, samples: usize) -> (f64, f64) {
        let n = samples as f64;
        let p = passing as f64 / n;
        let z: f64 = 1.959_963_984_540_054;
        let z_squared = z * z;
        let denominator = 1.0 + z_squared / n;
        let center = (p + z_squared / (2.0 * n)) / denominator;
        let half = z / denominator * (p * (1.0 - p) / n + z_squared / (4.0 * n * n)).sqrt();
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
        (lower, upper)
    }

    #[test]
    fn experiment_yield_wilson_mirror_matches_library_yield_estimate() {
        // `--spec` parser: equal bounds are allowed (exact-value pass).
        assert_eq!(
            parse_experiment_yield_spec("0.5:0.5").expect("equal spec bounds"),
            (0.5, 0.5)
        );
        assert_eq!(
            parse_experiment_yield_spec("0.25:0.5").expect("spec bounds"),
            (0.25, 0.5)
        );
        for bad in ["0.5", "0.5:0.25", "0.1:inf", "NaN:0.5", "0.1:0.2:0.3"] {
            assert!(
                parse_experiment_yield_spec(bad).is_err(),
                "bad spec {bad} must be rejected"
            );
        }
        // The production Wilson mirror agrees with the library's
        // `yield_estimate` on a synthetic analytic predicate (the divider
        // formula on the draws), including the degenerate ends and the
        // empty run.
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

    #[test]
    fn experiment_yield_partial_passes_match_analytic_divider_and_library() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // rval uniform(1000,3000) against the fixed 1k r2val: the analytic
        // output 1000/(rval+1000) lies in [0.25, 0.5]. The narrower spec
        // 0.3:0.45 cuts that range, so only some draws pass.
        let (spec_low, spec_high): (f64, f64) = (0.3, 0.45);
        let args = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "16",
            &["rval=uniform(1000,3000)"],
            "0.3:0.45",
        );
        // Independent expectation from direct Monte Carlo draws plus the
        // analytic divider formula.
        let direct = icstudio_experiment::MonteCarlo {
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
        let analytic_values: Vec<f64> = direct
            .samples()
            .iter()
            .map(|draw| 1000.0 / (draw["rval"] + 1000.0))
            .collect();
        let expected_passing = analytic_values
            .iter()
            .filter(|&value| (spec_low..=spec_high).contains(value))
            .count();
        assert!(
            expected_passing > 0 && expected_passing < 16,
            "spec {spec_low}:{spec_high} must partially pass, got {expected_passing}/16 \
             from analytic values {analytic_values:?}"
        );
        // Cross-check: the library's yield_estimate on the analytic
        // (draw) predicate agrees with the direct count and, through the
        // direct Wilson mirror below, with the CLI's measured outcomes.
        let library = icstudio_experiment::yield_estimate(
            |draw| {
                let out = 1000.0 / (draw["rval"] + 1000.0);
                (spec_low..=spec_high).contains(&out)
            },
            &direct,
        );
        assert_eq!(library.samples, 16);
        assert_eq!(library.passing, expected_passing);
        let expected_ci = experiment_yield_direct_wilson(expected_passing, 16);
        assert!(
            (expected_ci.0 - library.confidence_interval_95.0).abs() <= 1e-12,
            "direct Wilson low {} vs library {}",
            expected_ci.0,
            library.confidence_interval_95.0
        );
        assert!(
            (expected_ci.1 - library.confidence_interval_95.1).abs() <= 1e-12,
            "direct Wilson high {} vs library {}",
            expected_ci.1,
            library.confidence_interval_95.1
        );

        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider")
        );
        assert_eq!(
            parsed.get("measure").and_then(|value| value.as_str()),
            Some("out")
        );
        let spec = parsed.get("spec").expect("spec object");
        assert_eq!(
            spec.get("low").and_then(|value| value.as_f64()),
            Some(spec_low)
        );
        assert_eq!(
            spec.get("high").and_then(|value| value.as_f64()),
            Some(spec_high)
        );
        assert_eq!(
            parsed.get("seed").and_then(|value| value.as_i64()),
            Some(42)
        );
        assert_eq!(
            parsed.get("samples").and_then(|value| value.as_i64()),
            Some(16)
        );
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(expected_passing as i64)
        );
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        let expected_yield = expected_passing as f64 / 16.0;
        let yielded = parsed
            .get("yield")
            .and_then(|value| value.as_f64())
            .expect("yield");
        assert!(
            (yielded - expected_yield).abs() <= 1e-12,
            "yield {yielded} vs expected {expected_yield}"
        );
        assert!(
            (yielded - library.yield_fraction).abs() <= 1e-12,
            "yield {yielded} vs library {}",
            library.yield_fraction
        );
        let interval = parsed
            .get("confidenceInterval95")
            .and_then(|value| value.as_array())
            .expect("confidence interval array");
        assert_eq!(interval.len(), 2);
        let low = interval[0].as_f64().expect("CI low");
        let high = interval[1].as_f64().expect("CI high");
        assert!(
            (low - expected_ci.0).abs() <= 1e-12,
            "CI low {low} vs expected {}",
            expected_ci.0
        );
        assert!(
            (high - expected_ci.1).abs() <= 1e-12,
            "CI high {high} vs expected {}",
            expected_ci.1
        );
        assert!(
            (low - library.confidence_interval_95.0).abs() <= 1e-12,
            "CI low {low} vs library {}",
            library.confidence_interval_95.0
        );
        assert!(
            (high - library.confidence_interval_95.1).abs() <= 1e-12,
            "CI high {high} vs library {}",
            library.confidence_interval_95.1
        );
        // No persistence was requested, and the stored schematic is untouched.
        assert!(!root.join(".icstudio/results").exists());
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        assert_eq!(
            stored.parameters().get("r2val").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_none_and_all_pass_pin_the_interval_ends() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // No pass: the analytic output never exceeds 0.5, so a spec above
        // that range passes nothing. The Wilson lower bound is pinned to
        // exactly 0.0, as in the library.
        let args = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.6:0.7",
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed.get("samples").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed.get("yield").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        let interval = parsed
            .get("confidenceInterval95")
            .and_then(|value| value.as_array())
            .expect("confidence interval array");
        assert_eq!(interval[0].as_f64(), Some(0.0));
        let expected_upper = experiment_yield_direct_wilson(0, 4).1;
        let upper = interval[1].as_f64().expect("CI high");
        assert!(
            (upper - expected_upper).abs() <= 1e-12,
            "CI high {upper} vs expected {expected_upper}"
        );
        assert!(upper < 1.0, "CI high {upper}");

        // Every pass: the spec 0.25:0.5 is the whole analytic range
        // [1000/4000, 1000/2000], so every draw passes. The Wilson upper
        // bound is pinned to exactly 1.0, as in the library.
        let args = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed.get("yield").and_then(|value| value.as_f64()),
            Some(1.0)
        );
        let interval = parsed
            .get("confidenceInterval95")
            .and_then(|value| value.as_array())
            .expect("confidence interval array");
        assert_eq!(interval[1].as_f64(), Some(1.0));
        let expected_lower = experiment_yield_direct_wilson(4, 4).0;
        let lower = interval[0].as_f64().expect("CI low");
        assert!(
            (lower - expected_lower).abs() <= 1e-12,
            "CI low {lower} vs expected {expected_lower}"
        );
        assert!(lower > 0.0, "CI low {lower}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_unknown_measure_node_counts_every_measure_as_failed() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_yield_args(
            &path,
            "divider",
            "missing-node",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        );
        // Documented choice (see `experiment_yield_command`): failed
        // measures count as not passing, are tallied in `failedMeasures`,
        // and keep the total draw count as the denominator. The command
        // still exits 0 with structured results.
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed.get("samples").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed.get("yield").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        let interval = parsed
            .get("confidenceInterval95")
            .and_then(|value| value.as_array())
            .expect("confidence interval array");
        assert_eq!(interval[0].as_f64(), Some(0.0));
        let expected_upper = experiment_yield_direct_wilson(0, 4).1;
        let upper = interval[1].as_f64().expect("CI high");
        assert!(
            (upper - expected_upper).abs() <= 1e-12,
            "CI high {upper} vs expected {expected_upper}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_persist_stores_one_run_per_sample() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let base = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        );

        // Without `--persist`: no `persistedRuns` key, nothing stored.
        let (status, out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        let legacy = summary(&out);
        assert!(legacy.get("persistedRuns").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());
        let legacy_passing = legacy
            .get("passing")
            .and_then(|value| value.as_i64())
            .expect("legacy passing");

        // With `--persist`: one stored run per successfully measured
        // sample, exactly as `experiment montecarlo --persist`.
        let mut args = base.clone();
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(legacy_passing),
            "{out}"
        );
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(0),
            "{out}"
        );
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 4, "{out}");
        let run_ids: Vec<&str> = persisted
            .iter()
            .map(|run| run.as_str().expect("persisted run id"))
            .collect();
        for run in &run_ids {
            assert!(run.starts_with("divider-op-"), "{run}");
        }
        // Distinct draws of a referenced parameter store distinct runs.
        let distinct: std::collections::BTreeSet<&str> = run_ids.iter().copied().collect();
        assert_eq!(distinct.len(), 4, "{run_ids:?}");
        // Placement is pinned: `persistedRuns` last, after
        // `confidenceInterval95` (the last legacy key).
        let interval_at = out
            .find("\"confidenceInterval95\"")
            .expect("confidenceInterval95 key");
        let persisted_at = out.find("\"persistedRuns\"").expect("persistedRuns key");
        assert!(interval_at < persisted_at, "{out}");

        // `results list` gains exactly the four sample runs.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed_json = summary(&out);
        let listed = listed_json
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array")
            .iter()
            .map(|run| run.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed.len(), 4, "{out}");
        let listed_set: std::collections::BTreeSet<Option<&str>> = listed.iter().copied().collect();
        assert_eq!(
            listed_set,
            run_ids
                .iter()
                .map(|run| Some(*run))
                .collect::<std::collections::BTreeSet<_>>()
        );

        // `results stats` on the first persisted run reproduces the
        // first draw's analytic divider output.
        let direct = icstudio_experiment::MonteCarlo {
            seed: 42,
            samples: 4,
            variations: vec![icstudio_experiment::Variation {
                parameter: "rval".to_string(),
                distribution: icstudio_experiment::Distribution::Uniform {
                    low: 1000.0,
                    high: 3000.0,
                },
            }],
        };
        let draws = direct.samples();
        let expected_first = 1000.0 / (draws[0]["rval"] + 1000.0);
        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", run_ids[0]]);
        assert_eq!(status, 0, "{err}");
        let stats = summary(&out);
        let stats_out = stats
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("stats signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("stats `out` signal");
        let mean = stats_out
            .get("mean")
            .and_then(|value| value.as_f64())
            .expect("stats mean");
        assert!(
            (mean - expected_first).abs() < 1e-9,
            "stored first-sample mean {mean} vs analytic {expected_first}"
        );

        // The stored schematic is untouched by persistence.
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_persist_failed_measure_stores_no_run() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let mut args = experiment_yield_args(
            &path,
            "divider",
            "missing-node",
            "42",
            "3",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        );
        args.push("--persist");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 3, "{out}");
        for entry in persisted {
            assert_eq!(entry, &icstudio_platform::json::JsonValue::Null);
        }
        assert_eq!(
            parsed
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(3),
            "{out}"
        );
        assert_eq!(
            parsed.get("passing").and_then(|value| value.as_i64()),
            Some(0),
            "{out}"
        );
        // No run was stored for any failed measure.
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_rejects_an_undeclared_varied_parameter_before_simulating() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "2",
            &["rval=uniform(1000,2000)", "nope=normal(1,1)"],
            "0.25:0.5",
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(
                "experiment yield --variation 'nope' is not declared on schematic 'divider'"
            ),
            "{err}"
        );
        assert!(err.contains("rval"), "{err}");
        assert!(err.contains("r2val"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_yield_bad_spec_samples_and_seed_usage_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // Bad `--spec` shapes: missing colon, low > high, non-finite or
        // unparseable bounds, and extra parts are all usage errors.
        for spec in [
            "0.5",
            "0.5:0.25",
            "0.1:inf",
            "NaN:0.5",
            "0.1:0.2:0.3",
            ":0.5",
            "0.1:",
            "abc:0.5",
            "0.1:xyz",
            "",
        ] {
            let args = experiment_yield_args(
                &path,
                "divider",
                "out",
                "42",
                "1",
                &["rval=uniform(1000,3000)"],
                spec,
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{spec}");
            assert!(out.is_empty(), "{spec}");
            assert!(err.contains("--spec"), "{spec}: {err}");
            if !spec.is_empty() {
                assert!(err.contains(spec), "{spec}: {err}");
            }
            assert!(err.contains("Usage: icstudio"), "{spec}: {err}");
            if spec == "0.5:0.25" {
                assert!(err.contains("low <= high"), "{spec}: {err}");
                assert!(err.contains("low > high"), "{spec}: {err}");
            }
        }
        // Missing `--spec` is a usage error naming the option.
        let missing_spec: Vec<&str> = vec![
            "experiment",
            "yield",
            "--path",
            &path,
            "--schematic",
            "divider",
            "--measure",
            "out",
            "--seed",
            "42",
            "--samples",
            "1",
            "--variation",
            "rval=uniform(1000,3000)",
        ];
        let (status, out, err) = run_capture(&missing_spec);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("experiment yield requires --spec"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        // `--samples` keeps the Monte Carlo bounds: an integer in 1..=256.
        for samples in ["0", "257", "1.5", "abc", "-1"] {
            let args = experiment_yield_args(
                &path,
                "divider",
                "out",
                "42",
                samples,
                &["rval=uniform(1000,3000)"],
                "0.25:0.5",
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{samples}");
            assert!(out.is_empty(), "{samples}");
            assert!(err.contains("--samples"), "{samples}: {err}");
            assert!(err.contains(samples), "{samples}: {err}");
            assert!(err.contains("Usage: icstudio"), "{samples}: {err}");
        }
        // `--seed` keeps the Monte Carlo discipline: a u64.
        for seed in ["abc", "-1", "1.5"] {
            let args = experiment_yield_args(
                &path,
                "divider",
                "out",
                seed,
                "1",
                &["rval=uniform(1000,3000)"],
                "0.25:0.5",
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{seed}");
            assert!(out.is_empty(), "{seed}");
            assert!(err.contains("--seed"), "{seed}: {err}");
            assert!(err.contains(seed), "{seed}: {err}");
            assert!(err.contains("Usage: icstudio"), "{seed}: {err}");
        }
        // No `--variation` at all is a usage error, as for Monte Carlo.
        let args = experiment_yield_args(&path, "divider", "out", "42", "1", &[], "0.25:0.5");
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("at least one --variation"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// `experiment optimize` arguments for `path` and the given run.
    fn experiment_optimize_args<'a>(
        path: &'a str,
        schematic: &'a str,
        measure: &'a str,
        target: &'a str,
        params: &[&'a str],
        extra: &[&'a str],
    ) -> Vec<&'a str> {
        let mut args = vec![
            "experiment",
            "optimize",
            "--path",
            path,
            "--schematic",
            schematic,
            "--measure",
            measure,
            "--target",
            target,
        ];
        for param in params {
            args.push("--param");
            args.push(param);
        }
        args.extend(extra.iter().copied());
        args
    }

    #[test]
    fn experiment_optimize_reduces_the_divider_objective_toward_the_target() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let schematic_file = root.join(".icstudio/schematics/divider.icsch");
        let bytes_before = std::fs::read(&schematic_file).expect("stored schematic bytes");

        // One parameter, `rval` in absolute ohms starting at 1000 against the
        // fixed 1k `r2val`: the start output is 0.5 and the target 1/3 is met
        // at rval=2000. The CLI minimizes over normalized unit-box
        // coordinates (see `experiment_optimize_command`), so this run
        // converges for real. Measured on this fixture (deterministic): best
        // rval 1999.9997824785112 (within 0.00022 ohms of 2000), objective
        // 5.734508514016131e-16, 85 iterations. The assertions below use
        // those measured values with comfortable margin (0.01-ohm tolerance
        // on the best value, objective <= 1e-9, iterations < 500), rather
        // than exact equality.
        let initial_objective = (0.5f64 - 1.0 / 3.0).powi(2);
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider")
        );
        assert_eq!(
            parsed.get("measure").and_then(|value| value.as_str()),
            Some("out")
        );
        let target = parsed
            .get("target")
            .and_then(|value| value.as_f64())
            .expect("target");
        assert!((target - 1.0 / 3.0).abs() < 1e-12, "target {target}");
        let parameters = parsed.get("parameters").expect("parameters object");
        let best = parameters
            .get("rval")
            .and_then(|value| value.as_f64())
            .expect("best rval");
        // Measured best 1999.9997824785112: within 0.00022 ohms of the 2000
        // optimum; asserted here with a 0.01-ohm tolerance.
        assert!(
            (best - 2000.0).abs() < 0.01,
            "best rval {best} vs the 2000 optimum (out: {})",
            out.trim()
        );
        let objective = parsed
            .get("objective")
            .and_then(|value| value.as_f64())
            .expect("objective");
        // Measured objective 5.734508514016131e-16.
        assert!(
            (0.0..=1e-9).contains(&objective),
            "objective {objective} (out: {})",
            out.trim()
        );
        assert!(
            objective < initial_objective,
            "objective {objective} vs initial {initial_objective}"
        );
        // sqrt(objective) is |out - target| at the best parameters: measured
        // ~2.4e-8, asserted < 1e-4 (and far below the starting error of 1/6).
        let residual = objective.sqrt();
        assert!(
            residual < 1e-4,
            "residual {residual} vs asserted bound 1e-4"
        );
        let iterations = parsed
            .get("iterations")
            .and_then(|value| value.as_i64())
            .expect("iterations");
        // Measured 85 iterations, converged: far below the default cap of
        // 1000.
        assert!(
            iterations > 0 && iterations < 500,
            "iterations {iterations} (out: {})",
            out.trim()
        );
        assert_eq!(
            parsed.get("converged"),
            Some(&icstudio_platform::json::JsonValue::Bool(true)),
            "{out}"
        );
        let history = parsed
            .get("history")
            .and_then(|value| value.as_array())
            .expect("history array");
        let history_length = parsed
            .get("historyLength")
            .and_then(|value| value.as_i64())
            .expect("historyLength");
        assert_eq!(
            history_length,
            iterations + 1,
            "historyLength {history_length} vs iterations {iterations}"
        );
        // The shown history is capped at the first 64 entries; the exact
        // length (measured 86 = 85 iterations + the initial value) is in
        // `historyLength`.
        assert_eq!(
            history.len() as i64,
            history_length.min(MAX_EXPERIMENT_OPTIMIZE_HISTORY as i64),
            "shown history {} vs historyLength {history_length}",
            history.len()
        );
        let history_values: Vec<f64> = history
            .iter()
            .map(|value| value.as_f64().expect("history entry"))
            .collect();
        assert!(
            (history_values[0] - initial_objective).abs() < 1e-9,
            "history[0] {} vs initial objective {initial_objective}",
            history_values[0]
        );
        assert!(
            history_values.windows(2).all(|pair| pair[1] <= pair[0]),
            "history is not non-increasing: {history_values:?}"
        );
        // The shown history stops at entry 64 (measured last shown value
        // 9.151323359570237e-13), before the final accepted objective, so
        // the objective is at or below the last shown entry by monotonicity.
        assert!(
            objective <= history_values.last().copied().unwrap(),
            "objective {objective} vs last shown history value {}",
            history_values.last().copied().unwrap()
        );
        // No persistence was requested, and the stored schematic is untouched.
        assert!(!root.join(".icstudio/results").exists());
        assert_eq!(
            std::fs::read(&schematic_file).expect("stored schematic bytes"),
            bytes_before
        );
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        assert_eq!(
            stored.parameters().get("r2val").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_converges_immediately_when_the_start_is_already_optimal() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Both resistors start at 1k, so the output is already the target
        // 0.5: the projected gradient is ~0 and the run converges at the
        // start with a zero objective.
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:2000:1000", "r2val=500:2000:1000"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("converged"),
            Some(&icstudio_platform::json::JsonValue::Bool(true)),
            "{out}"
        );
        let objective = parsed
            .get("objective")
            .and_then(|value| value.as_f64())
            .expect("objective");
        assert!(objective.abs() < 1e-12, "objective {objective}");
        let iterations = parsed
            .get("iterations")
            .and_then(|value| value.as_i64())
            .expect("iterations");
        assert_eq!(iterations, 0, "{out}");
        assert_eq!(
            parsed.get("historyLength").and_then(|value| value.as_i64()),
            Some(1)
        );
        let parameters = parsed.get("parameters").expect("parameters object");
        for name in ["rval", "r2val"] {
            let best = parameters
                .get(name)
                .and_then(|value| value.as_f64())
                .expect("best parameter");
            assert!((best - 1000.0).abs() < 1e-9, "{name} {best}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_defaults_the_start_to_the_bounds_midpoint() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // No `:START`: the start defaults to the midpoint of 500:3000, i.e.
        // 1750 ohms, where the divider output is 1000/(1750+1000) = 4/11.
        // Targeting exactly that voltage makes the default start optimal,
        // so the run converges at iteration 0 with the midpoint reported.
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.36363636363636365",
            &["rval=500:3000"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("converged"),
            Some(&icstudio_platform::json::JsonValue::Bool(true)),
            "{out}"
        );
        let best = parsed
            .get("parameters")
            .expect("parameters object")
            .get("rval")
            .and_then(|value| value.as_f64())
            .expect("best rval");
        assert!((best - 1750.0).abs() < 1e-9, "best rval {best}");
        let objective = parsed
            .get("objective")
            .and_then(|value| value.as_f64())
            .expect("objective");
        assert!(objective.abs() < 1e-12, "objective {objective}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_rejects_an_undeclared_parameter_before_simulating() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:3000:1000", "nope=1:2"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(
                "experiment optimize --param 'nope' is not declared on schematic 'divider'"
            ),
            "{err}"
        );
        assert!(err.contains("rval"), "{err}");
        assert!(err.contains("r2val"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_bad_param_specs_are_usage_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        for spec in [
            "rval",
            "=500:3000",
            "rval=500",
            "rval=500:",
            "rval=:3000",
            "rval=500:3000:",
            "rval=500:3000:1000:5",
            "rval=3000:500",
            "rval=500:500",
            "rval=inf:3000",
            "rval=500:NaN",
            "rval=500:3000:inf",
            "rval=abc:3000",
            "rval=500:xyz",
            "",
        ] {
            let args = experiment_optimize_args(&path, "divider", "out", "0.5", &[spec], &[]);
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{spec}");
            assert!(out.is_empty(), "{spec}");
            assert!(err.contains("--param"), "{spec}: {err}");
            if !spec.is_empty() {
                assert!(err.contains(spec), "{spec}: {err}");
            }
            assert!(err.contains("Usage: icstudio"), "{spec}: {err}");
        }
        // `low >= high` surfaces the Parameters::validate wording.
        let args =
            experiment_optimize_args(&path, "divider", "out", "0.5", &["rval=3000:500"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("must satisfy low < high"), "{err}");
        // A parameter optimized twice is a named usage error.
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:3000", "rval=600:3000"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("duplicate --param 'rval'"), "{err}");
        assert!(err.contains("rval=600:3000"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        // No --param at all is a usage error.
        let args = experiment_optimize_args(&path, "divider", "out", "0.5", &[], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("at least one --param"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_target_and_tuning_usage_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // --target must be present and finite.
        for args in [
            vec![
                "experiment",
                "optimize",
                "--path",
                path.as_str(),
                "--schematic",
                "divider",
                "--measure",
                "out",
                "--param",
                "rval=500:3000",
            ],
            experiment_optimize_args(&path, "divider", "out", "abc", &["rval=500:3000"], &[]),
            experiment_optimize_args(&path, "divider", "out", "inf", &["rval=500:3000"], &[]),
            experiment_optimize_args(&path, "divider", "out", "NaN", &["rval=500:3000"], &[]),
        ] {
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{args:?}");
            assert!(out.is_empty(), "{args:?}");
            assert!(err.contains("--target"), "{args:?}: {err}");
            assert!(err.contains("Usage: icstudio"), "{args:?}: {err}");
        }
        // --max-iterations must be a positive integer.
        for value in ["0", "-1", "1.5", "abc"] {
            let args = experiment_optimize_args(
                &path,
                "divider",
                "out",
                "0.5",
                &["rval=500:3000"],
                &["--max-iterations", value],
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{value}");
            assert!(out.is_empty(), "{value}");
            assert!(err.contains("--max-iterations"), "{value}: {err}");
            assert!(err.contains(value), "{value}: {err}");
            assert!(err.contains("Usage: icstudio"), "{value}: {err}");
        }
        // --tolerance must be positive and finite.
        for value in ["0", "-1", "inf", "abc"] {
            let args = experiment_optimize_args(
                &path,
                "divider",
                "out",
                "0.5",
                &["rval=500:3000"],
                &["--tolerance", value],
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{value}");
            assert!(out.is_empty(), "{value}");
            assert!(err.contains("--tolerance"), "{value}: {err}");
            assert!(err.contains(value), "{value}: {err}");
            assert!(err.contains("Usage: icstudio"), "{value}: {err}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_unknown_measure_node_exits_zero_with_a_null_objective() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let schematic_file = root.join(".icstudio/schematics/divider.icsch");
        let bytes_before = std::fs::read(&schematic_file).expect("stored schematic bytes");

        // Documented structured-partial choice (see
        // `experiment_optimize_command`): the first objective evaluation
        // errors on the unknown node, so the library run fails with a NaN
        // objective, no history, and the clamped start as the best
        // parameters; the command prints objective:null and exits 0.
        let args = experiment_optimize_args(
            &path,
            "divider",
            "missing-node",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &[],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("objective"),
            Some(&icstudio_platform::json::JsonValue::Null)
        );
        assert_eq!(
            parsed.get("converged"),
            Some(&icstudio_platform::json::JsonValue::Bool(false))
        );
        assert_eq!(
            parsed.get("iterations").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed.get("historyLength").and_then(|value| value.as_i64()),
            Some(0)
        );
        let history = parsed
            .get("history")
            .and_then(|value| value.as_array())
            .expect("history array");
        assert!(history.is_empty(), "{out}");
        let best = parsed
            .get("parameters")
            .expect("parameters object")
            .get("rval")
            .and_then(|value| value.as_f64())
            .expect("best rval");
        assert!((best - 1000.0).abs() < 1e-9, "best rval {best}");
        // The stored schematic is untouched.
        assert_eq!(
            std::fs::read(&schematic_file).expect("stored schematic bytes"),
            bytes_before
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_persist_stores_the_best_run() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Without `--persist` the legacy output carries no `persistedRun`
        // key and nothing is stored.
        let base = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &[],
        );
        let (status, out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err}");
        let legacy = summary(&out);
        assert!(legacy.get("persistedRun").is_none(), "{out}");
        assert!(legacy.get("persistError").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());

        // With `--persist`: the minimization evaluations never persist;
        // only the best point is re-run persisted once (best ~2000 ohms,
        // as in `experiment_optimize_reduces_the_divider_objective...`).
        let args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &["--persist"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("converged"),
            Some(&icstudio_platform::json::JsonValue::Bool(true)),
            "{out}"
        );
        let target = parsed
            .get("target")
            .and_then(|value| value.as_f64())
            .expect("target");
        let best = parsed
            .get("parameters")
            .expect("parameters object")
            .get("rval")
            .and_then(|value| value.as_f64())
            .expect("best rval");
        assert!(
            (best - 2000.0).abs() < 0.01,
            "best rval {best} vs the 2000 optimum (out: {})",
            out.trim()
        );
        let objective = parsed
            .get("objective")
            .and_then(|value| value.as_f64())
            .expect("objective");
        assert!(
            (0.0..=1e-9).contains(&objective),
            "objective {objective} (out: {})",
            out.trim()
        );
        let run_id = parsed
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persistedRun id");
        assert!(run_id.starts_with("divider-op-"), "{run_id}");
        assert!(parsed.get("persistError").is_none(), "{out}");
        // Placement is pinned: after `historyLength`, the last legacy key.
        let history_length_at = out.find("\"historyLength\"").expect("historyLength key");
        let persisted_at = out.find("\"persistedRun\"").expect("persistedRun key");
        assert!(history_length_at < persisted_at, "{out}");

        // `results list` gains exactly the one best-point run: no
        // minimization evaluation persisted.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed_json = summary(&out);
        let listed = listed_json
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array")
            .iter()
            .map(|run| run.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed, [Some(run_id)], "{out}");

        // `results stats` on the persisted run reproduces the best
        // point: its `out` mean is the analytic divider output at the
        // best `rval`, and its distance from the target is
        // sqrt(objective).
        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", run_id]);
        assert_eq!(status, 0, "{err}");
        let stats = summary(&out);
        let stats_out = stats
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("stats signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("stats `out` signal");
        let mean = stats_out
            .get("mean")
            .and_then(|value| value.as_f64())
            .expect("stats mean");
        let expected_out = 1000.0 / (best + 1000.0);
        assert!(
            (mean - expected_out).abs() < 1e-9,
            "stored out mean {mean} vs analytic {expected_out} at best rval {best}"
        );
        let residual = (mean - target).abs();
        assert!(
            (residual - objective.sqrt()).abs() < 1e-6,
            "stored residual {residual} vs sqrt(objective) {}",
            objective.sqrt()
        );

        // The stored schematic is untouched by persistence.
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_optimize_persist_null_objective_stores_nothing() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // A null objective (unknown measure node) with `--persist`:
        // `persistedRun` null with no `persistError`, nothing stored,
        // still exit 0 as without the flag.
        let args = experiment_optimize_args(
            &path,
            "divider",
            "missing-node",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &["--persist"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("objective"),
            Some(&icstudio_platform::json::JsonValue::Null)
        );
        assert_eq!(
            parsed.get("persistedRun"),
            Some(&icstudio_platform::json::JsonValue::Null),
            "{out}"
        );
        assert!(parsed.get("persistError").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    /// `experiment sensitivity` arguments for `path` and the given run.
    fn experiment_sensitivity_args<'a>(
        path: &'a str,
        schematic: &'a str,
        measure: &'a str,
        params: &[&'a str],
        extra: &[&'a str],
    ) -> Vec<&'a str> {
        let mut args = vec![
            "experiment",
            "sensitivity",
            "--path",
            path,
            "--schematic",
            schematic,
            "--measure",
            measure,
        ];
        for param in params {
            args.push("--param");
            args.push(param);
        }
        args.extend(extra.iter().copied());
        args
    }

    /// A project root holding a divider like `simulate_param_project`, but
    /// with `rval` declared as the unparseable string `nope`.
    fn simulate_bad_param_project() -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-simulate-bad-param-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            "simulate-bad-param-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .expect("create project");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let divider = Schematic::new("divider")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_parameter("rval", "nope")
            .unwrap()
            .with_parameter("r2val", "1k")
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&directory, 0, &divider).expect("save schematic");
        directory
    }

    #[test]
    fn experiment_sensitivity_reports_analytic_divider_sensitivities_in_sorted_order() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // The 1k/1k divider (rval/r2val = 1k, as in `simulate_param_project`)
        // at 1 V in: out = r2/(rval+r2) = 0.5.
        //   d(out)/d(rval) = -r2/(rval+r2)^2 = -1000/4e6 = -2.5e-4, so the
        //     relative sensitivity is -2.5e-4 * 1000 / 0.5 = -0.5.
        //   d(out)/d(r2val) = rval/(rval+r2)^2 = +2.5e-4, relative +0.5.
        // The parameters are requested in reverse sorted order to prove the
        // output follows the library's sorted order, not the CLI order.
        // Tolerances are derived from the actual run on this fixture
        // (measured output: nominal 0.49999999975, r2val sensitivity
        // 0.4999999997511354 with gradient 0.0002499999997505677, rval
        // sensitivity -0.5000000003056924 with gradient
        // -0.00025000000002784617): the largest deviation from analytic
        // is ~3.1e-10 (the rval sensitivity), so the assertions use
        // 1e-6 on sensitivities/gradients/nominal, a >1000x margin over
        // the measured deviation for the central difference with
        // h ~= 1e-6 * 1001 and the Moderate-accuracy OP solve.
        let args = experiment_sensitivity_args(&path, "divider", "out", &["rval", "r2val"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err} (out: {out})");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider"),
            "{out}"
        );
        assert_eq!(
            parsed.get("measure").and_then(|value| value.as_str()),
            Some("out"),
            "{out}"
        );
        let nominal = parsed
            .get("nominal")
            .and_then(|value| value.as_f64())
            .expect("nominal output");
        assert!(
            (nominal - 0.5).abs() < 1e-6,
            "nominal {nominal} (out: {out})"
        );
        assert_eq!(
            parsed.get("stepScale").and_then(|value| value.as_f64()),
            Some(1.0),
            "{out}"
        );
        let entries = parsed
            .get("sensitivities")
            .and_then(|value| value.as_array())
            .expect("sensitivities array");
        assert_eq!(entries.len(), 2, "{out}");
        // Sorted parameter order: r2val before rval ('2' < 'v').
        let names: Vec<&str> = entries
            .iter()
            .map(|entry| {
                entry
                    .get("parameter")
                    .and_then(|value| value.as_str())
                    .expect("entry parameter")
            })
            .collect();
        assert_eq!(names, ["r2val", "rval"], "{out}");
        for (entry, expected_gradient, expected_value) in
            [(&entries[0], 2.5e-4, 0.5), (&entries[1], -2.5e-4, -0.5)]
        {
            let gradient = entry
                .get("gradient")
                .and_then(|value| value.as_f64())
                .expect("entry gradient");
            assert!(
                (gradient - expected_gradient).abs() < 1e-6,
                "gradient {gradient} vs analytic {expected_gradient} (out: {out})"
            );
            let entry_nominal = entry
                .get("nominal")
                .and_then(|value| value.as_f64())
                .expect("entry nominal");
            assert!(
                (entry_nominal - 1000.0).abs() < 1e-9,
                "entry nominal {entry_nominal} (out: {out})"
            );
            let value = entry
                .get("value")
                .and_then(|value| value.as_f64())
                .expect("entry value");
            assert!(
                (value - expected_value).abs() < 1e-6,
                "value {value} vs analytic {expected_value} (out: {out})"
            );
            assert_eq!(
                entry.get("nonFinite"),
                Some(&icstudio_platform::json::JsonValue::Bool(false)),
                "{out}"
            );
        }
        // No persistence was requested, and the stored schematic is untouched.
        assert!(!root.join(".icstudio/results").exists());
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        assert_eq!(
            stored.parameters().get("r2val").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_persist_stores_only_the_nominal_run() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Without `--persist` the legacy output carries no `persistedRun`
        // key and nothing is stored.
        let base = experiment_sensitivity_args(&path, "divider", "out", &["rval", "r2val"], &[]);
        let (status, out, err) = run_capture(&base);
        assert_eq!(status, 0, "{err} (out: {out})");
        let legacy = summary(&out);
        assert!(legacy.get("persistedRun").is_none(), "{out}");
        assert!(legacy.get("persistError").is_none(), "{out}");
        assert!(!root.join(".icstudio/results").exists());
        let legacy_nominal = legacy
            .get("nominal")
            .and_then(|value| value.as_f64())
            .expect("legacy nominal output");

        // With `--persist`: only the nominal run is stored — the
        // perturbed evaluations never persist, so exactly one run
        // exists afterwards for two measured parameters.
        let args = experiment_sensitivity_args(
            &path,
            "divider",
            "out",
            &["rval", "r2val"],
            &["--persist"],
        );
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err} (out: {out})");
        let parsed = summary(&out);
        let nominal = parsed
            .get("nominal")
            .and_then(|value| value.as_f64())
            .expect("nominal output");
        assert!(
            (nominal - legacy_nominal).abs() < 1e-12,
            "persist nominal {nominal} vs legacy {legacy_nominal} (out: {out})"
        );
        let entries = parsed
            .get("sensitivities")
            .and_then(|value| value.as_array())
            .expect("sensitivities array");
        assert_eq!(entries.len(), 2, "{out}");
        for (entry, expected_value) in [(&entries[0], 0.5), (&entries[1], -0.5)] {
            let value = entry
                .get("value")
                .and_then(|value| value.as_f64())
                .expect("entry value");
            assert!(
                (value - expected_value).abs() < 1e-6,
                "sensitivity {value} vs analytic {expected_value} (out: {out})"
            );
        }
        let run_id = parsed
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persistedRun id");
        assert!(run_id.starts_with("divider-op-"), "{run_id}");
        assert!(parsed.get("persistError").is_none(), "{out}");
        // Placement is pinned: after `sensitivities`, the last legacy key.
        let sensitivities_at = out.find("\"sensitivities\"").expect("sensitivities key");
        let persisted_at = out.find("\"persistedRun\"").expect("persistedRun key");
        assert!(sensitivities_at < persisted_at, "{out}");

        // `results list` gains exactly the one nominal run.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed_json = summary(&out);
        let listed = listed_json
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array")
            .iter()
            .map(|run| run.as_str())
            .collect::<Vec<_>>();
        assert_eq!(listed, [Some(run_id)], "{out}");

        // `results stats` on the persisted run reproduces the nominal
        // output `f(x)` exactly (the identical operating point).
        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", run_id]);
        assert_eq!(status, 0, "{err}");
        let stats = summary(&out);
        let stats_out = stats
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("stats signals")
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("out"))
            .expect("stats `out` signal");
        let mean = stats_out
            .get("mean")
            .and_then(|value| value.as_f64())
            .expect("stats mean");
        assert!(
            (mean - nominal).abs() < 1e-9,
            "stored nominal mean {mean} vs nominal output {nominal}"
        );

        // The stored schematic is untouched by persistence.
        let stored =
            icstudio_schematic::SchematicStore::open(&root, "divider").expect("stored divider");
        assert_eq!(
            stored.parameters().get("rval").map(String::as_str),
            Some("1k")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_zero_output_uses_null_with_nonfinite_marker() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Measuring the ground node `0` gives a nominal output of exactly
        // 0 V and a zero gradient for every parameter, so the library's
        // relative sensitivity is 0 * 1000 / 0 = NaN (IEEE). The
        // documented representation is `"value":null` with
        // `"nonFinite":true` (never an invalid JSON number).
        let args = experiment_sensitivity_args(&path, "divider", "0", &["rval"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err} (out: {out})");
        assert!(err.is_empty(), "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("nominal").and_then(|value| value.as_f64()),
            Some(0.0),
            "{out}"
        );
        let entries = parsed
            .get("sensitivities")
            .and_then(|value| value.as_array())
            .expect("sensitivities array");
        assert_eq!(entries.len(), 1, "{out}");
        let entry = &entries[0];
        assert_eq!(
            entry.get("parameter").and_then(|value| value.as_str()),
            Some("rval"),
            "{out}"
        );
        assert_eq!(
            entry.get("value"),
            Some(&icstudio_platform::json::JsonValue::Null),
            "{out}"
        );
        assert_eq!(
            entry.get("nonFinite"),
            Some(&icstudio_platform::json::JsonValue::Bool(true)),
            "{out}"
        );
        assert_eq!(
            entry.get("gradient").and_then(|value| value.as_f64()),
            Some(0.0),
            "{out}"
        );
        assert_eq!(
            entry.get("nominal").and_then(|value| value.as_f64()),
            Some(1000.0),
            "{out}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_rejects_undeclared_duplicate_and_missing_params() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // An undeclared parameter is a named usage error listing the
        // declared ones, before any simulation.
        let args = experiment_sensitivity_args(&path, "divider", "out", &["nope"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(
                "experiment sensitivity --param 'nope' is not declared on schematic 'divider'"
            ),
            "{err}"
        );
        assert!(err.contains("rval"), "{err}");
        assert!(err.contains("r2val"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");

        // A duplicate `--param` is refused with a named usage error.
        let args = experiment_sensitivity_args(&path, "divider", "out", &["rval", "rval"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("duplicate --param 'rval'"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");

        // No `--param` at all is a usage error, as is an empty one.
        let args = experiment_sensitivity_args(&path, "divider", "out", &[], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("at least one --param"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");
        let args = experiment_sensitivity_args(&path, "divider", "out", &[""], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("--param"), "{err}");
        assert!(err.contains("Usage: icstudio"), "{err}");

        // A nonexistent schematic keeps the existing named error.
        let args = experiment_sensitivity_args(&path, "missing", "out", &["rval"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("unknown schematic 'missing'; available: divider"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_bad_step_scale_is_a_usage_error_and_valid_one_applies() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // `--step-scale` must be positive and finite.
        for value in ["0", "-1", "inf", "NaN", "abc"] {
            let args = experiment_sensitivity_args(
                &path,
                "divider",
                "out",
                &["rval"],
                &["--step-scale", value],
            );
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{value}");
            assert!(out.is_empty(), "{value}");
            assert!(err.contains("--step-scale"), "{value}: {err}");
            assert!(err.contains(value), "{value}: {err}");
            assert!(err.contains("Usage: icstudio"), "{value}: {err}");
        }

        // A valid `--step-scale` is reported back and still gives the
        // analytic -0.5 for `rval` (tolerance as in the main test).
        let args =
            experiment_sensitivity_args(&path, "divider", "out", &["rval"], &["--step-scale", "2"]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 0, "{err} (out: {out})");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("stepScale").and_then(|value| value.as_f64()),
            Some(2.0),
            "{out}"
        );
        let entries = parsed
            .get("sensitivities")
            .and_then(|value| value.as_array())
            .expect("sensitivities array");
        let value = entries[0]
            .get("value")
            .and_then(|value| value.as_f64())
            .expect("entry value");
        assert!(
            (value - (-0.5)).abs() < 1e-6,
            "value {value} vs analytic -0.5 (out: {out})"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_unknown_measure_node_fails_the_whole_command() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // No partial sensitivities: the nominal evaluation fails on the
        // unknown node and the whole command exits 1 with a named error
        // and no JSON on stdout.
        let args = experiment_sensitivity_args(&path, "divider", "missing-node", &["rval"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown measure node 'missing-node'"), "{err}");
        assert!(err.contains("available:"), "{err}");
        assert!(err.contains("out"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_sensitivity_unparseable_declared_value_is_a_named_error() {
        let root = simulate_bad_param_project();
        let path = root.to_string_lossy().to_string();

        // `rval` is declared as `nope`, which `parse_spice_value`
        // rejects: the error names the parameter and its string, and no
        // simulation is attempted (no JSON, exit 1).
        let args = experiment_sensitivity_args(&path, "divider", "out", &["rval"], &[]);
        let (status, out, err) = run_capture(&args);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("declared parameter 'rval'"), "{err}");
        assert!(err.contains("'nope'"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Writes a saved-experiment spec file under `root` and returns its path.
    fn experiment_setup_spec_file(root: &Path, file_name: &str, text: &str) -> String {
        let file = root.join(file_name);
        std::fs::write(&file, text).expect("write experiment spec");
        file.to_string_lossy().into_owned()
    }

    /// `experiment save` arguments for `path`, `name`, `kind`, and `spec`.
    fn experiment_save_args<'a>(
        path: &'a str,
        name: &'a str,
        kind: &'a str,
        spec: &'a str,
    ) -> Vec<&'a str> {
        vec![
            "experiment",
            "save",
            "--path",
            path,
            "--name",
            name,
            "--kind",
            kind,
            "--spec",
            spec,
        ]
    }

    /// Path of the stored setup `name` in project `root`.
    fn experiment_setup_stored_file(root: &Path, name: &str) -> PathBuf {
        root.join(".icstudio/experiments")
            .join(format!("{name}.json"))
    }

    #[test]
    fn saved_corners_setup_lifecycle_runs_and_deletes() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "corners-spec.json",
            r#"{"schematic":"divider","param":"rval","values":["1k","2k","3k"],"measure":"out"}"#,
        );

        let (status, out, err) = run_capture(&experiment_save_args(
            &path,
            "corners-setup",
            "corners",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let saved = summary(&out);
        assert_eq!(
            saved.get("name").and_then(|value| value.as_str()),
            Some("corners-setup"),
            "{out}"
        );
        assert_eq!(
            saved.get("kind").and_then(|value| value.as_str()),
            Some("corners"),
            "{out}"
        );
        let stored_file = experiment_setup_stored_file(&root, "corners-setup");
        let stored_before = std::fs::read(&stored_file).expect("stored setup bytes");

        // A duplicate save is refused create-only and leaves the file alone.
        let other_spec = experiment_setup_spec_file(
            &root,
            "corners-spec-other.json",
            r#"{"schematic":"divider","param":"rval","values":["7k"],"measure":"out"}"#,
        );
        let (status, out, err) = run_capture(&experiment_save_args(
            &path,
            "corners-setup",
            "corners",
            &other_spec,
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("experiment 'corners-setup' already exists"),
            "{err}"
        );
        assert_eq!(std::fs::read(&stored_file).unwrap(), stored_before);

        // List shows the one setup, kind read from its file.
        let (status, out, err) = run_capture(&["experiment", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let experiments = listed
            .get("experiments")
            .and_then(|value| value.as_array())
            .expect("experiments array");
        assert_eq!(experiments.len(), 1, "{out}");
        assert_eq!(
            experiments[0].get("name").and_then(|value| value.as_str()),
            Some("corners-setup"),
            "{out}"
        );
        assert_eq!(
            experiments[0].get("kind").and_then(|value| value.as_str()),
            Some("corners"),
            "{out}"
        );

        // Show round-trips the stored document (kind + spec values).
        let (status, out, err) = run_capture(&[
            "experiment",
            "show",
            "--path",
            &path,
            "--name",
            "corners-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        assert_eq!(
            shown.get("kind").and_then(|value| value.as_str()),
            Some("corners"),
            "{out}"
        );
        let shown_spec = shown.get("spec").expect("shown spec");
        assert_eq!(
            shown_spec.get("param").and_then(|value| value.as_str()),
            Some("rval"),
            "{out}"
        );
        assert_eq!(
            shown_spec.get("schematic").and_then(|value| value.as_str()),
            Some("divider"),
            "{out}"
        );
        assert_eq!(
            shown_spec.get("measure").and_then(|value| value.as_str()),
            Some("out"),
            "{out}"
        );
        let shown_values = shown_spec
            .get("values")
            .and_then(|value| value.as_array())
            .expect("shown values")
            .iter()
            .map(|value| value.as_str().expect("shown value").to_string())
            .collect::<Vec<_>>();
        assert_eq!(shown_values, ["1k", "2k", "3k"], "{out}");

        // Run executes the corners arm: analytic divider values.
        let (status, out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "corners-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let corners = parsed
            .get("corners")
            .and_then(|value| value.as_array())
            .expect("corners array");
        let values: Vec<f64> = corners
            .iter()
            .map(|corner| {
                corner
                    .get("value")
                    .and_then(|value| value.as_f64())
                    .expect("corner value")
            })
            .collect();
        assert_eq!(values.len(), 3, "{out}");
        for (actual, expected) in values.iter().zip([0.5, 1.0 / 3.0, 0.25]) {
            assert!(
                (actual - expected).abs() < 1e-6,
                "corner value {actual}, expected {expected}"
            );
        }

        // Deleting a missing setup is a named error; deleting the saved
        // one works, then list is empty and run reports it missing.
        let (status, out, err) = run_capture(&[
            "experiment",
            "delete",
            "--path",
            &path,
            "--name",
            "missing-setup",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown experiment 'missing-setup'"), "{err}");

        let (status, out, err) = run_capture(&[
            "experiment",
            "delete",
            "--path",
            &path,
            "--name",
            "corners-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(out.contains("\"deleted\":true"), "{out}");
        assert!(!stored_file.exists());

        let (status, out, err) = run_capture(&["experiment", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim(), "{\"experiments\":[]}", "{out}");

        let (status, out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "corners-setup",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown experiment 'corners-setup'"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_montecarlo_setup_run_matches_direct_invocation_byte_for_byte() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "montecarlo-spec.json",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
        );
        let (status, _out, err) = run_capture(&experiment_save_args(
            &path,
            "mc-setup",
            "montecarlo",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");

        let (status, saved_out, err) =
            run_capture(&["experiment", "run", "--path", &path, "--name", "mc-setup"]);
        assert_eq!(status, 0, "{err}");
        // Deterministic: a second saved run is byte-identical.
        let (status, again_out, err) =
            run_capture(&["experiment", "run", "--path", &path, "--name", "mc-setup"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, again_out);

        // And identical to the equivalent direct one-shot invocation.
        let (status, direct_out, err) = run_capture(&experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_persist_true_specs_persist_exactly_like_direct_persist_runs() {
        // Corners: a saved spec with `"persist":true` stores one distinct
        // result run per corner and reports `persistedRuns`, byte-identical
        // to the direct `experiment corners --persist` invocation.
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "corners-persist-spec.json",
            r#"{"schematic":"divider","param":"rval","values":["1k","2k","3k"],"measure":"out","persist":true}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "corners-persist-setup",
            "corners",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "corners-persist-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&saved_out);
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 3, "{saved_out}");
        let run_ids: Vec<&str> = persisted
            .iter()
            .map(|run| run.as_str().expect("persisted run id"))
            .collect();
        let distinct: std::collections::BTreeSet<&str> = run_ids.iter().copied().collect();
        assert_eq!(distinct.len(), 3, "{run_ids:?}");
        // The result store gains exactly those runs.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let listed_ids = listed
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array");
        assert_eq!(listed_ids.len(), 3, "{out}");
        // Output is byte-identical to the direct `--persist` invocation.
        let mut direct_args = experiment_corners_args(&path, "divider", "rval", "1k,2k,3k", "out");
        direct_args.push("--persist");
        let (status, direct_out, err) = run_capture(&direct_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);

        // Montecarlo: the same threading, one persisted run per sample.
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "mc-persist-spec.json",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":true}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "mc-persist-setup",
            "montecarlo",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "mc-persist-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&saved_out);
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 2, "{saved_out}");
        assert!(
            persisted.iter().all(|run| run.as_str().is_some()),
            "{saved_out}"
        );
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("runIds")
                .and_then(|value| value.as_array())
                .map(|ids| ids.len()),
            Some(2),
            "{out}"
        );
        let mut direct_args = experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "2",
            &["rval=uniform(1000,3000)"],
        );
        direct_args.push("--persist");
        let (status, direct_out, err) = run_capture(&direct_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_persist_false_and_absent_specs_match_direct_runs() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        for (setup, file, text) in [
            (
                "corners-false-setup",
                "corners-false-spec.json",
                r#"{"schematic":"divider","param":"rval","values":["1k","2k","3k"],"measure":"out","persist":false}"#,
            ),
            (
                "corners-absent-setup",
                "corners-absent-spec.json",
                r#"{"schematic":"divider","param":"rval","values":["1k","2k","3k"],"measure":"out"}"#,
            ),
        ] {
            let spec = experiment_setup_spec_file(&root, file, text);
            let (status, _, err) =
                run_capture(&experiment_save_args(&path, setup, "corners", &spec));
            assert_eq!(status, 0, "{err}");
            let (status, saved_out, err) =
                run_capture(&["experiment", "run", "--path", &path, "--name", setup]);
            assert_eq!(status, 0, "{err}");
            assert!(
                summary(&saved_out).get("persistedRuns").is_none(),
                "{saved_out}"
            );
            let (status, direct_out, err) = run_capture(&experiment_corners_args(
                &path, "divider", "rval", "1k,2k,3k", "out",
            ));
            assert_eq!(status, 0, "{err}");
            assert_eq!(saved_out, direct_out);
            assert!(!root.join(".icstudio/results").exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_persist_true_optimize_sensitivity_and_yield_specs_persist_like_direct_runs() {
        // Optimize: a saved spec with `"persist":true` stores exactly the
        // one best-point run and reports `persistedRun`, byte-identical
        // to the direct `experiment optimize --persist` invocation.
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "optimize-persist-spec.json",
            r#"{"schematic":"divider","measure":"out","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":true}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "optimize-persist-setup",
            "optimize",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "optimize-persist-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&saved_out);
        let run_id = parsed
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persistedRun id");
        assert!(run_id.starts_with("divider-op-"), "{run_id}");
        assert!(parsed.get("persistError").is_none(), "{saved_out}");
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let listed_ids = listed
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array");
        assert_eq!(listed_ids.len(), 1, "{out}");
        assert_eq!(
            listed_ids.first().and_then(|value| value.as_str()),
            Some(run_id),
            "{out}"
        );
        let direct_args = experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.3333333333333333",
            &["rval=500:3000:1000"],
            &["--persist"],
        );
        let (status, direct_out, err) = run_capture(&direct_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);

        // Sensitivity: a saved spec with `"persist":true` stores exactly
        // the one nominal run and reports `persistedRun`.
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "sensitivity-persist-spec.json",
            r#"{"schematic":"divider","measure":"out","parameters":["rval","r2val"],"persist":true}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "sensitivity-persist-setup",
            "sensitivity",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "sensitivity-persist-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&saved_out);
        let run_id = parsed
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persistedRun id");
        assert!(run_id.starts_with("divider-op-"), "{run_id}");
        assert!(parsed.get("persistError").is_none(), "{saved_out}");
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let listed_ids = listed
            .get("runIds")
            .and_then(|value| value.as_array())
            .expect("runIds array");
        assert_eq!(listed_ids.len(), 1, "{out}");
        assert_eq!(
            listed_ids.first().and_then(|value| value.as_str()),
            Some(run_id),
            "{out}"
        );
        let direct_args = experiment_sensitivity_args(
            &path,
            "divider",
            "out",
            &["rval", "r2val"],
            &["--persist"],
        );
        let (status, direct_out, err) = run_capture(&direct_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);

        // Yield: a saved spec with `"persist":true` stores one run per
        // sample and reports `persistedRuns`.
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "yield-persist-spec.json",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "yield-persist-setup",
            "yield",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "yield-persist-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&saved_out);
        let persisted = parsed
            .get("persistedRuns")
            .and_then(|value| value.as_array())
            .expect("persistedRuns array");
        assert_eq!(persisted.len(), 2, "{saved_out}");
        assert!(
            persisted.iter().all(|run| run.as_str().is_some()),
            "{saved_out}"
        );
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("runIds")
                .and_then(|value| value.as_array())
                .map(|ids| ids.len()),
            Some(2),
            "{out}"
        );
        let mut direct_args = experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "2",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        );
        direct_args.push("--persist");
        let (status, direct_out, err) = run_capture(&direct_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_persist_false_optimize_sensitivity_and_yield_specs_match_direct_runs() {
        // `"persist":false` synthesizes no flag on these kinds either:
        // no persisted key, nothing stored, and byte-identical output
        // to the direct invocation without `--persist` (absent persist
        // is covered by the saved-run equivalence tests).
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        let spec = experiment_setup_spec_file(
            &root,
            "yield-false-spec.json",
            r#"{"schematic":"divider","measure":"out","seed":7,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":false}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "yield-false-setup",
            "yield",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "yield-false-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(
            summary(&saved_out).get("persistedRuns").is_none(),
            "{saved_out}"
        );
        let (status, direct_out, err) = run_capture(&experiment_yield_args(
            &path,
            "divider",
            "out",
            "7",
            "3",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);

        let spec = experiment_setup_spec_file(
            &root,
            "sensitivity-false-spec.json",
            r#"{"schematic":"divider","measure":"out","parameters":["rval","r2val"],"persist":false}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "sensitivity-false-setup",
            "sensitivity",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "sensitivity-false-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(
            summary(&saved_out).get("persistedRun").is_none(),
            "{saved_out}"
        );
        let (status, direct_out, err) = run_capture(&experiment_sensitivity_args(
            &path,
            "divider",
            "out",
            &["rval", "r2val"],
            &[],
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);

        let spec = experiment_setup_spec_file(
            &root,
            "optimize-false-spec.json",
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"maxIterations":5,"tolerance":1e-8,"persist":false}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "optimize-false-setup",
            "optimize",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "optimize-false-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(
            summary(&saved_out).get("persistedRun").is_none(),
            "{saved_out}"
        );
        let (status, direct_out, err) = run_capture(&experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:3000:1000"],
            &["--max-iterations", "5", "--tolerance", "1e-8"],
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_persist_wrong_type_is_refused_for_all_kinds() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // (name, kind, spec text, expected stderr fragment). A boolean
        // `persist` is accepted on every kind; a wrong-typed one is the
        // named boolean error at save and stores nothing.
        let cases: [(&str, &str, &str, &str); 5] = [
            (
                "optimize-bad-persist",
                "optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}],"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
            (
                "sensitivity-bad-persist",
                "sensitivity",
                r#"{"schematic":"divider","measure":"out","parameters":["rval"],"persist":1}"#,
                "'persist' must be a boolean",
            ),
            (
                "yield-bad-persist",
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
            (
                "corners-bad-persist",
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","persist":"yes"}"#,
                "'persist' must be a boolean",
            ),
            (
                "mc-bad-persist",
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":1}"#,
                "'persist' must be a boolean",
            ),
        ];
        for (name, kind, text, needle) in cases {
            let spec = experiment_setup_spec_file(&root, "persist-bad-spec.json", text);
            let (status, out, err) = run_capture(&experiment_save_args(&path, name, kind, &spec));
            assert_eq!(status, 1, "{name}");
            assert!(out.is_empty(), "{name}: {out}");
            assert!(err.contains(needle), "{name}: {err}");
            assert!(
                !experiment_setup_stored_file(&root, name).exists(),
                "{name} must store nothing"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saved_yield_optimize_and_sensitivity_runs_match_direct_invocations() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Yield: nested spec object -> `--spec LOW:HIGH`.
        let yield_spec = experiment_setup_spec_file(
            &root,
            "yield-spec.json",
            r#"{"schematic":"divider","measure":"out","seed":7,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "yield-setup",
            "yield",
            &yield_spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "yield-setup",
        ]);
        assert_eq!(status, 0, "{err} (out: {saved_out})");
        let (status, direct_out, err) = run_capture(&experiment_yield_args(
            &path,
            "divider",
            "out",
            "7",
            "3",
            &["rval=uniform(1000,3000)"],
            "0.25:0.5",
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);

        // Sensitivity: parameters[] -> repeated --param, stepScale -> --step-scale.
        let sensitivity_spec = experiment_setup_spec_file(
            &root,
            "sensitivity-spec.json",
            r#"{"schematic":"divider","measure":"out","parameters":["rval","r2val"],"stepScale":2}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "sensitivity-setup",
            "sensitivity",
            &sensitivity_spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "sensitivity-setup",
        ]);
        assert_eq!(status, 0, "{err} (out: {saved_out})");
        let (status, direct_out, err) = run_capture(&experiment_sensitivity_args(
            &path,
            "divider",
            "out",
            &["rval", "r2val"],
            &["--step-scale", "2"],
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);

        // Optimize: parameters[] -> --param NAME=LOW:HIGH:START, plus the
        // optional maxIterations/tolerance scalars.
        let optimize_spec = experiment_setup_spec_file(
            &root,
            "optimize-spec.json",
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"maxIterations":5,"tolerance":1e-8}"#,
        );
        let (status, _, err) = run_capture(&experiment_save_args(
            &path,
            "optimize-setup",
            "optimize",
            &optimize_spec,
        ));
        assert_eq!(status, 0, "{err}");
        let (status, saved_out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "optimize-setup",
        ]);
        assert_eq!(status, 0, "{err} (out: {saved_out})");
        let (status, direct_out, err) = run_capture(&experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:3000:1000"],
            &["--max-iterations", "5", "--tolerance", "1e-8"],
        ));
        assert_eq!(status, 0, "{err}");
        assert_eq!(saved_out, direct_out);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn malformed_saved_setup_specs_are_named_errors_and_store_nothing() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let corners_spec =
            r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"}"#;
        // (name, kind, spec text, expected stderr fragment)
        let cases: [(&str, &str, &str, &str); 9] = [
            (
                "bad-kind",
                "bogus",
                corners_spec,
                "unknown experiment kind 'bogus'",
            ),
            (
                "bad-json",
                "corners",
                "{not json",
                "invalid experiment spec '",
            ),
            (
                "missing-keys",
                "corners",
                r#"{"schematic":"divider"}"#,
                "missing required field 'param'",
            ),
            (
                "wrong-type",
                "corners",
                r#"{"schematic":"divider","param":3,"values":["1k"],"measure":"out"}"#,
                "'param' must be a string",
            ),
            (
                "wrong-array",
                "corners",
                r#"{"schematic":"divider","param":"rval","values":"1k","measure":"out"}"#,
                "'values' must be an array",
            ),
            (
                "bad-seed",
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":"42","samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "'seed' must be an unsigned 64-bit integer",
            ),
            (
                "bad-variation",
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000}}]}"#,
                "missing required field 'variations[0].normal.stddev'",
            ),
            (
                "both-distributions",
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000},"normal":{"mean":2000,"stddev":100}}]}"#,
                "must contain exactly one of 'uniform' or 'normal'",
            ),
            (
                "missing-yield-spec",
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "missing required field 'spec'",
            ),
        ];
        for (name, kind, text, needle) in cases {
            let spec = experiment_setup_spec_file(&root, "bad-spec.json", text);
            let (status, out, err) = run_capture(&experiment_save_args(&path, name, kind, &spec));
            assert_eq!(status, 1, "{name}");
            assert!(out.is_empty(), "{name}: {out}");
            assert!(err.contains(needle), "{name}: {err}");
            assert!(
                !experiment_setup_stored_file(&root, name).exists(),
                "{name} must store nothing"
            );
        }

        // A missing spec file is a named read error.
        let missing = root
            .join("no-such-spec.json")
            .to_string_lossy()
            .into_owned();
        let (status, out, err) = run_capture(&experiment_save_args(
            &path,
            "missing-file",
            "corners",
            &missing,
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("cannot read experiment spec '"), "{err}");
        assert!(err.contains("no-such-spec.json"), "{err}");

        // A path-like name is refused by the technology-style validation.
        let spec = experiment_setup_spec_file(&root, "ok-spec.json", corners_spec);
        let (status, out, err) =
            run_capture(&experiment_save_args(&path, "../evil", "corners", &spec));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("experiment name '../evil'"), "{err}");
        assert!(err.contains("unsupported characters"), "{err}");

        // An oversized spec file is refused with its size named.
        let oversized = format!("{{}} {}", " ".repeat(MAX_EXPERIMENT_SETUP_BYTES));
        let spec = experiment_setup_spec_file(&root, "oversized-spec.json", &oversized);
        let (status, out, err) =
            run_capture(&experiment_save_args(&path, "oversize", "corners", &spec));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains(&format!("exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes")),
            "{err}"
        );
        assert!(!experiment_setup_stored_file(&root, "oversize").exists());

        // Nothing from any case above was stored.
        let (status, out, err) = run_capture(&["experiment", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim(), "{\"experiments\":[]}", "{out}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_saved_setup_files_fail_list_show_and_run_with_named_errors() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let directory = root.join(".icstudio/experiments");
        std::fs::create_dir_all(&directory).expect("experiments directory");
        std::fs::write(directory.join("corrupt.json"), "not json").expect("corrupt setup");

        // The documented choice: a corrupt stored file fails the whole
        // command with `invalid experiment '<name>': ...` (never skipped).
        for args in [
            vec!["experiment", "list", "--path", &path],
            vec!["experiment", "show", "--path", &path, "--name", "corrupt"],
            vec!["experiment", "run", "--path", &path, "--name", "corrupt"],
        ] {
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{args:?}");
            assert!(out.is_empty(), "{args:?}: {out}");
            assert!(err.contains("invalid experiment 'corrupt'"), "{err}");
        }

        // An unknown stored kind is likewise a named corrupt-file error.
        std::fs::remove_file(directory.join("corrupt.json")).expect("remove corrupt setup");
        std::fs::write(
            directory.join("bogus.json"),
            r#"{"kind":"bogus","spec":{}}"#,
        )
        .expect("bogus-kind setup");
        let (status, out, err) =
            run_capture(&["experiment", "run", "--path", &path, "--name", "bogus"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment 'bogus'"), "{err}");
        assert!(err.contains("unknown kind 'bogus'"), "{err}");
        let (status, out, err) = run_capture(&["experiment", "list", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment 'bogus'"), "{err}");
        assert!(err.contains("unknown kind 'bogus'"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Path of the experiment history log in project `root`.
    fn experiment_history_file(root: &Path) -> PathBuf {
        root.join(".icstudio/experiments/history.jsonl")
    }

    /// The parsed records of `root`'s history log, in file order.
    fn experiment_history_records(root: &Path) -> Vec<JsonValue> {
        let text =
            std::fs::read_to_string(experiment_history_file(root)).expect("history log text");
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| icstudio_platform::json::parse(line).expect("history record JSON"))
            .collect()
    }

    #[test]
    fn experiment_history_records_corners_twice_with_seq_and_shapes() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        for _ in 0..2 {
            let (status, out, err) = run_capture(&experiment_corners_args(
                &path, "divider", "rval", "1k,2k", "out",
            ));
            assert_eq!(status, 0, "{err}");
            assert!(err.is_empty(), "{err}");
            assert_eq!(out.trim().lines().count(), 1, "{out}");
        }

        let records = experiment_history_records(&root);
        assert_eq!(records.len(), 2);
        for (index, record) in records.iter().enumerate() {
            assert_eq!(
                record.get("seq").and_then(|value| value.as_i64()),
                Some(index as i64 + 1),
                "{record:?}"
            );
            assert_eq!(
                record.get("kind").and_then(|value| value.as_str()),
                Some("corners")
            );
            assert_eq!(
                record.get("schematic").and_then(|value| value.as_str()),
                Some("divider")
            );
            assert_eq!(
                record.get("measure").and_then(|value| value.as_str()),
                Some("out")
            );
            // Direct arm runs record no saved setup.
            assert_eq!(record.get("setup"), Some(&JsonValue::Null));
            let summary = record.get("summary").expect("record summary");
            assert_eq!(
                summary.get("failed").and_then(|value| value.as_i64()),
                Some(0)
            );
            let inner = summary.get("summary").expect("corners summary object");
            assert_eq!(inner.get("count").and_then(|value| value.as_i64()), Some(2));
            let mean = inner
                .get("mean")
                .and_then(|value| value.as_f64())
                .expect("corners summary mean");
            // Corner values are 0.5 (1k) and 1/3 (2k) of the 1 V input.
            assert!((mean - (0.5 + 1.0 / 3.0) / 2.0).abs() < 1e-9, "mean {mean}");
            let hash = record
                .get("inputHash")
                .and_then(|value| value.as_str())
                .expect("inputHash");
            assert_eq!(hash.len(), 16, "{hash}");
            assert!(
                hash.chars().all(|c| c.is_ascii_hexdigit()),
                "inputHash {hash}"
            );
        }
        // The same input run twice hashes identically.
        assert_eq!(
            records[0].get("inputHash"),
            records[1].get("inputHash"),
            "same corners input must hash the same"
        );

        // A usage/validation failure before execution records nothing.
        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "nope", "1k,2k", "out",
        ));
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("not declared"), "{err}");
        assert_eq!(experiment_history_records(&root).len(), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_history_records_saved_setup_name() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let spec = experiment_setup_spec_file(
            &root,
            "history-corners-spec.json",
            r#"{"schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#,
        );
        let (status, _out, err) = run_capture(&experiment_save_args(
            &path,
            "corners-setup",
            "corners",
            &spec,
        ));
        assert_eq!(status, 0, "{err}");

        let (status, _out, err) = run_capture(&[
            "experiment",
            "run",
            "--path",
            &path,
            "--name",
            "corners-setup",
        ]);
        assert_eq!(status, 0, "{err}");
        // Contrast with the equivalent direct arm run.
        let (status, _out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "rval", "1k,2k", "out",
        ));
        assert_eq!(status, 0, "{err}");

        let records = experiment_history_records(&root);
        assert_eq!(records.len(), 2);
        assert_eq!(
            records[0].get("seq").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            records[0].get("setup").and_then(|value| value.as_str()),
            Some("corners-setup")
        );
        assert_eq!(
            records[1].get("seq").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(records[1].get("setup"), Some(&JsonValue::Null));
        // The same inputs hash the same whether run saved or direct.
        assert_eq!(records[0].get("inputHash"), records[1].get("inputHash"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_history_records_yield_passing_and_failed_measures() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Divider outputs for rval in [1000, 3000] ohms lie in [0.25, 0.5],
        // so a 0.4:0.6 spec passes only the low-ratio draws.
        let (status, out, err) = run_capture(&experiment_yield_args(
            &path,
            "divider",
            "out",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.4:0.6",
        ));
        assert_eq!(status, 0, "{err}");
        let printed = summary(&out);
        // Every measure succeeds here, so failedMeasures is 0 and some
        // (but by the analytic range, not necessarily all) draws pass.
        let (status, out2, err) = run_capture(&experiment_yield_args(
            &path,
            "divider",
            "missing-node",
            "42",
            "4",
            &["rval=uniform(1000,3000)"],
            "0.4:0.6",
        ));
        assert_eq!(status, 0, "{err}");
        let printed_failed = summary(&out2);

        let records = experiment_history_records(&root);
        assert_eq!(records.len(), 2);
        let first = records[0].get("summary").expect("yield summary");
        assert_eq!(
            records[0].get("kind").and_then(|value| value.as_str()),
            Some("yield")
        );
        assert_eq!(
            first.get("passing"),
            printed.get("passing"),
            "recorded passing copies the printed output"
        );
        assert_eq!(
            first.get("failedMeasures"),
            printed.get("failedMeasures"),
            "recorded failedMeasures copies the printed output"
        );
        assert_eq!(
            first.get("failedMeasures").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(first.get("samples"), printed.get("samples"));
        let yield_fraction = first
            .get("yield")
            .and_then(|value| value.as_f64())
            .expect("yield fraction");
        let passing = first
            .get("passing")
            .and_then(|value| value.as_i64())
            .expect("passing") as f64;
        assert!(
            (yield_fraction - passing / 4.0).abs() < 1e-12,
            "{yield_fraction}"
        );

        // The total-failure structured result also records, with every
        // measure failed and nothing passing.
        assert_eq!(
            records[1].get("kind").and_then(|value| value.as_str()),
            Some("yield")
        );
        let second = records[1].get("summary").expect("yield summary");
        assert_eq!(second.get("passing"), printed_failed.get("passing"));
        assert_eq!(
            second.get("passing").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            second
                .get("failedMeasures")
                .and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            second.get("samples").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            second.get("yield").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_history_records_montecarlo_optimize_and_sensitivity_summaries() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        let (status, mc_out, err) = run_capture(&experiment_montecarlo_args(
            &path,
            "divider",
            "out",
            "42",
            "2",
            &["rval=uniform(1000,3000)"],
        ));
        assert_eq!(status, 0, "{err}");
        let (status, opt_out, err) = run_capture(&experiment_optimize_args(
            &path,
            "divider",
            "out",
            "0.5",
            &["rval=500:2000:1000", "r2val=500:2000:1000"],
            &[],
        ));
        assert_eq!(status, 0, "{err}");
        let (status, sens_out, err) = run_capture(&experiment_sensitivity_args(
            &path,
            "divider",
            "out",
            &["rval"],
            &[],
        ));
        assert_eq!(status, 0, "{err}");

        let records = experiment_history_records(&root);
        assert_eq!(records.len(), 3);
        let kinds: Vec<Option<&str>> = records
            .iter()
            .map(|record| record.get("kind").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [Some("montecarlo"), Some("optimize"), Some("sensitivity")]
        );
        for (index, record) in records.iter().enumerate() {
            assert_eq!(
                record.get("seq").and_then(|value| value.as_i64()),
                Some(index as i64 + 1)
            );
            assert_eq!(
                record.get("schematic").and_then(|value| value.as_str()),
                Some("divider")
            );
            assert_eq!(
                record.get("measure").and_then(|value| value.as_str()),
                Some("out")
            );
            assert_eq!(record.get("setup"), Some(&JsonValue::Null));
        }

        // Montecarlo: failed count + summary-or-null, copied from output.
        let mc_printed = summary(&mc_out);
        let mc_summary = records[0].get("summary").expect("montecarlo summary");
        assert_eq!(mc_summary.get("failed"), mc_printed.get("failed"));
        assert_eq!(mc_summary.get("summary"), mc_printed.get("summary"));
        assert_eq!(
            mc_summary.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );

        // Optimize: objective/iterations/converged, copied from output.
        // This fixture starts at the target, so it converges at iteration 0.
        let opt_printed = summary(&opt_out);
        let opt_summary = records[1].get("summary").expect("optimize summary");
        assert_eq!(opt_summary.get("objective"), opt_printed.get("objective"));
        assert_eq!(opt_summary.get("iterations"), opt_printed.get("iterations"));
        assert_eq!(opt_summary.get("converged"), opt_printed.get("converged"));
        assert_eq!(opt_summary.get("converged"), Some(&JsonValue::Bool(true)));
        assert_eq!(
            opt_summary
                .get("iterations")
                .and_then(|value| value.as_i64()),
            Some(0)
        );

        // Sensitivity: the nominal output, copied from output (0.5 here).
        let sens_printed = summary(&sens_out);
        let sens_summary = records[2].get("summary").expect("sensitivity summary");
        assert_eq!(sens_summary.get("nominal"), sens_printed.get("nominal"));
        let nominal = sens_summary
            .get("nominal")
            .and_then(|value| value.as_f64())
            .expect("sensitivity nominal");
        assert!((nominal - 0.5).abs() < 1e-6, "nominal {nominal}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_history_filters_limit_missing_corrupt_and_usage() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let history_file = experiment_history_file(&root);

        // A missing history file is an empty history, not an error, and
        // listing it creates nothing.
        let (status, out, err) = run_capture(&["experiment", "history", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            out.trim(),
            "{\"entries\":[],\"total\":0,\"shown\":0}",
            "{out}"
        );
        assert!(!history_file.exists());

        // Seed a log with distinguishable records (full record shape).
        let lines = [
            r#"{"seq":1,"kind":"corners","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":null},"inputHash":"0000000000000001"}"#,
            r#"{"seq":2,"kind":"montecarlo","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":null},"inputHash":"0000000000000002"}"#,
            r#"{"seq":3,"kind":"corners","schematic":"other","measure":"out","setup":"s1","summary":{"failed":1,"summary":null},"inputHash":"0000000000000003"}"#,
            r#"{"seq":4,"kind":"yield","schematic":"divider","measure":"out","setup":null,"summary":{"passing":2,"samples":4,"yield":0.5,"failedMeasures":0},"inputHash":"0000000000000004"}"#,
        ];
        std::fs::create_dir_all(history_file.parent().unwrap()).unwrap();
        std::fs::write(&history_file, format!("{}\n", lines.join("\n"))).unwrap();

        let history = |extra: &[&str]| {
            let mut args: Vec<&str> = vec!["experiment", "history", "--path", &path];
            args.extend(extra.iter().copied());
            run_capture(&args)
        };
        let seqs_of = |out: &str| -> Vec<i64> {
            let parsed = summary(out);
            parsed
                .get("entries")
                .and_then(|value| value.as_array())
                .expect("entries array")
                .iter()
                .map(|entry| {
                    entry
                        .get("seq")
                        .and_then(|value| value.as_i64())
                        .expect("entry seq")
                })
                .collect()
        };

        // Unfiltered: every record, verbatim, in log order.
        let (status, out, err) = history(&[]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(seqs_of(&out), [1, 2, 3, 4]);
        for line in lines {
            assert!(
                out.contains(line),
                "entry must be verbatim: {line} in {out}"
            );
        }

        // Exact-match schematic filter.
        let (status, out, err) = history(&["--schematic", "divider"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(seqs_of(&out), [1, 2, 4]);

        // Exact-match kind filter.
        let (status, out, err) = history(&["--kind", "corners"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(seqs_of(&out), [1, 3]);

        // Both filters combine (exact match on both fields).
        let (status, out, err) = history(&["--schematic", "divider", "--kind", "corners"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(seqs_of(&out), [1]);

        // A schematic with no records matches nothing (not an error).
        let (status, out, err) = history(&["--schematic", "absent"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(seqs_of(&out), Vec::<i64>::new());

        // Limit shows the last N matching; total stays exact.
        let (status, out, err) = history(&["--limit", "2"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(4)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(seqs_of(&out), [3, 4]);

        let (status, out, err) = history(&["--schematic", "divider", "--limit", "1"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("total").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            parsed.get("shown").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(seqs_of(&out), [4]);

        // A limit at or above the match count shows everything matching.
        let (status, out, err) = history(&["--kind", "corners", "--limit", "99"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(seqs_of(&out), [1, 3]);

        // Usage errors: unknown kind lists the kinds; bad limits name --limit.
        let (status, out, err) = history(&["--kind", "bogus"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown experiment kind 'bogus'"), "{err}");
        for kind in ["corners", "montecarlo", "optimize", "sensitivity", "yield"] {
            assert!(err.contains(kind), "{err}");
        }
        assert!(err.contains("Usage: icstudio"), "{err}");
        for bad in ["0", "-1", "abc", "1.5", ""] {
            let (status, out, err) = history(&["--limit", bad]);
            assert_eq!(status, 1, "--limit '{bad}'");
            assert!(out.is_empty(), "--limit '{bad}': {out}");
            assert!(
                err.contains("--limit requires a positive integer"),
                "--limit '{bad}': {err}"
            );
            assert!(err.contains("Usage: icstudio"), "--limit '{bad}': {err}");
        }
        let (status, out, err) = run_capture(&["experiment", "history"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("experiment history requires --path"), "{err}");

        // Corrupt line: the whole command fails naming the line number.
        std::fs::write(&history_file, format!("{}\nnot json\n", lines[0])).unwrap();
        let (status, out, err) = history(&[]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment history line 2"), "{err}");

        // A valid-JSON non-record line is corrupt at its line too.
        std::fs::write(&history_file, format!("{}\n[1,2]\n", lines[0])).unwrap();
        let (status, out, err) = history(&[]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment history line 2"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_history_recording_failure_warns_but_the_command_succeeds() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        // Make the history path a directory: recording must fail, the
        // documented choice is a named warning on stderr and exit 0.
        std::fs::create_dir_all(experiment_history_file(&root)).unwrap();

        let (status, out, err) = run_capture(&experiment_corners_args(
            &path, "divider", "rval", "1k,2k", "out",
        ));
        assert_eq!(status, 0, "{err}");
        // The normal result is printed unchanged.
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("divider")
        );
        assert_eq!(
            parsed.get("failed").and_then(|value| value.as_i64()),
            Some(0)
        );
        // ... and the recording failure surfaces as a named warning.
        assert!(
            err.contains("warning: cannot record experiment history:"),
            "{err}"
        );
        assert!(experiment_history_file(&root).is_dir());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_check_evaluates_seeded_history_per_entry() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();

        // Seed the history with actual experiment runs, one per shape:
        // a good corners sweep (mean of 0.5 and 1/3), a yield run
        // passing everything (yield 1), an optimize run starting at
        // its target (objective ~0), a sensitivity run (nominal 0.5),
        // then the structured-partial failures: corners with no
        // successful corner (null summary), a yield run with every
        // measure failed (yield 0), and an optimize run whose first
        // objective evaluation fails (null objective).
        let seed_runs = [
            experiment_corners_args(&path, "divider", "rval", "1k,2k", "out"),
            experiment_yield_args(
                &path,
                "divider",
                "out",
                "42",
                "4",
                &["rval=uniform(1000,3000)"],
                "0.25:0.5",
            ),
            experiment_optimize_args(
                &path,
                "divider",
                "out",
                "0.5",
                &["rval=500:2000:1000", "r2val=500:2000:1000"],
                &[],
            ),
            experiment_sensitivity_args(&path, "divider", "out", &["rval"], &[]),
            experiment_corners_args(&path, "divider", "rval", "1k,2k", "missing-node"),
            experiment_yield_args(
                &path,
                "divider",
                "missing-node",
                "42",
                "4",
                &["rval=uniform(1000,3000)"],
                "0.25:0.5",
            ),
            experiment_optimize_args(
                &path,
                "divider",
                "missing-node",
                "0.5",
                &["rval=500:3000:1000"],
                &[],
            ),
        ];
        for args in &seed_runs {
            let (status, _out, err) = run_capture(args);
            assert_eq!(status, 0, "{err}");
        }
        // Ground the expectations in the recorded shapes themselves.
        let records = experiment_history_records(&root);
        assert_eq!(records.len(), 7);
        let kinds: Vec<Option<&str>> = records
            .iter()
            .map(|record| record.get("kind").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                Some("corners"),
                Some("yield"),
                Some("optimize"),
                Some("sensitivity"),
                Some("corners"),
                Some("yield"),
                Some("optimize"),
            ]
        );
        let corners_mean = records[0]
            .get("summary")
            .and_then(|summary| summary.get("summary"))
            .and_then(|summary| summary.get("mean"))
            .and_then(|mean| mean.as_f64())
            .expect("corners mean");
        assert!(
            (corners_mean - (0.5 + 1.0 / 3.0) / 2.0).abs() < 1e-9,
            "corners mean {corners_mean}"
        );
        assert_eq!(
            records[1]
                .get("summary")
                .and_then(|summary| summary.get("yield"))
                .and_then(|value| value.as_f64()),
            Some(1.0)
        );
        // Starting at the target, the recorded objective is the
        // squared SPICE residual at the start (numerically ~1e-19
        // here, not bit-exact 0); keep its exact recorded text for
        // the inclusive-bound check below.
        let optimize_objective_text = match records[2]
            .get("summary")
            .and_then(|summary| summary.get("objective"))
        {
            Some(JsonValue::Number(raw)) => raw.clone(),
            other => panic!("optimize objective number, got {other:?}"),
        };
        let optimize_objective: f64 = optimize_objective_text.parse().expect("objective f64");
        assert!(
            (0.0..1e-12).contains(&optimize_objective),
            "objective {optimize_objective}"
        );
        let sensitivity_nominal = records[3]
            .get("summary")
            .and_then(|summary| summary.get("nominal"))
            .and_then(|value| value.as_f64())
            .expect("sensitivity nominal");
        assert!(
            (sensitivity_nominal - 0.5).abs() < 1e-6,
            "nominal {sensitivity_nominal}"
        );
        assert_eq!(
            records[4]
                .get("summary")
                .and_then(|summary| summary.get("summary")),
            Some(&JsonValue::Null)
        );
        assert_eq!(
            records[5]
                .get("summary")
                .and_then(|summary| summary.get("yield"))
                .and_then(|value| value.as_f64()),
            Some(0.0)
        );
        assert_eq!(
            records[6]
                .get("summary")
                .and_then(|summary| summary.get("objective")),
            Some(&JsonValue::Null)
        );

        let check = |extra: &[&str]| {
            let mut args: Vec<&str> = vec!["experiment", "check", "--path", &path];
            args.extend(extra.iter().copied());
            run_capture(&args)
        };
        // (seq, kind, schematic, status, reason) per printed entry.
        let entries_of = |out: &str| -> Vec<(i64, String, String, String, String)> {
            let parsed = summary(out);
            parsed
                .get("entries")
                .and_then(|value| value.as_array())
                .expect("entries array")
                .iter()
                .map(|entry| {
                    (
                        entry
                            .get("seq")
                            .and_then(|value| value.as_i64())
                            .expect("entry seq"),
                        entry
                            .get("kind")
                            .and_then(|value| value.as_str())
                            .expect("entry kind")
                            .to_string(),
                        entry
                            .get("schematic")
                            .and_then(|value| value.as_str())
                            .expect("entry schematic")
                            .to_string(),
                        entry
                            .get("status")
                            .and_then(|value| value.as_str())
                            .expect("entry status")
                            .to_string(),
                        entry
                            .get("reason")
                            .and_then(|value| value.as_str())
                            .expect("entry reason")
                            .to_string(),
                    )
                })
                .collect()
        };
        // (total, evaluated, passed, failed, skipped) of a check output.
        let counts_of = |out: &str| -> (i64, i64, i64, i64, i64) {
            let parsed = summary(out);
            let count = |field: &str| {
                parsed
                    .get(field)
                    .and_then(|value| value.as_i64())
                    .unwrap_or_else(|| panic!("count {field}"))
            };
            (
                count("total"),
                count("evaluated"),
                count("passed"),
                count("failed"),
                count("skipped"),
            )
        };
        let statuses_of = |out: &str| -> Vec<(i64, String, String)> {
            entries_of(out)
                .into_iter()
                .map(|(seq, kind, _schematic, status, _reason)| (seq, kind, status))
                .collect()
        };

        // All three bounds: corners mean in range, yield above the
        // minimum, objective at/below the cap pass; the sensitivity
        // nominal is out of range, the null-summary corners and
        // null-objective entries fail with their distinct reasons,
        // and the zero yield fails. Any failure exits 1.
        let (status, out, err) = check(&[
            "--min-yield",
            "0.5",
            "--mean-range",
            "0.4:0.45",
            "--max-objective",
            "0.1",
        ]);
        assert_eq!(status, 1, "{out} {err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        assert_eq!(counts_of(&out), (7, 7, 3, 4, 0), "{out}");
        assert_eq!(
            statuses_of(&out),
            [
                (1, "corners".to_string(), "pass".to_string()),
                (2, "yield".to_string(), "pass".to_string()),
                (3, "optimize".to_string(), "pass".to_string()),
                (4, "sensitivity".to_string(), "fail".to_string()),
                (5, "corners".to_string(), "fail".to_string()),
                (6, "yield".to_string(), "fail".to_string()),
                (7, "optimize".to_string(), "fail".to_string()),
            ]
        );
        let entries = entries_of(&out);
        assert!(entries.iter().all(|entry| entry.2 == "divider"), "{out}");
        assert!(
            entries[0].4.contains("within --mean-range 0.4:0.45"),
            "{out}"
        );
        assert_eq!(entries[1].4, "yield 1 >= --min-yield 0.5", "{out}");
        assert!(entries[2].4.contains("<= --max-objective 0.1"), "{out}");
        assert!(
            entries[3].4.contains("outside --mean-range 0.4:0.45"),
            "{out}"
        );
        assert_eq!(entries[4].4, "no successful corners/samples", "{out}");
        assert_eq!(entries[5].4, "yield 0 below --min-yield 0.5", "{out}");
        assert_eq!(entries[6].4, "no recorded objective", "{out}");

        // Only --min-yield: corners/sensitivity entries skip for the
        // missing --mean-range (including the null-summary corners,
        // whose missing bound takes precedence over its null
        // summary), optimize entries skip for --max-objective, and
        // the two yield entries are evaluated.
        let (status, out, err) = check(&["--min-yield", "0.5"]);
        assert_eq!(status, 1, "{out} {err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(counts_of(&out), (7, 2, 1, 1, 5), "{out}");
        assert_eq!(
            statuses_of(&out),
            [
                (1, "corners".to_string(), "skipped".to_string()),
                (2, "yield".to_string(), "pass".to_string()),
                (3, "optimize".to_string(), "skipped".to_string()),
                (4, "sensitivity".to_string(), "skipped".to_string()),
                (5, "corners".to_string(), "skipped".to_string()),
                (6, "yield".to_string(), "fail".to_string()),
                (7, "optimize".to_string(), "skipped".to_string()),
            ]
        );
        let entries = entries_of(&out);
        assert!(
            entries[0].4.contains("--mean-range"),
            "corners skip: {}",
            entries[0].4
        );
        assert!(
            entries[2].4.contains("--max-objective"),
            "optimize skip: {}",
            entries[2].4
        );
        assert!(
            entries[3].4.contains("--mean-range"),
            "sensitivity skip: {}",
            entries[3].4
        );
        assert!(
            entries[4].4.contains("--mean-range"),
            "null-summary corners skip names the missing bound: {}",
            entries[4].4
        );

        // Only skipped entries: nothing evaluated, nothing fails,
        // exit 0.
        let (status, out, err) = check(&["--kind", "corners", "--min-yield", "0.5"]);
        assert_eq!(status, 0, "{out} {err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(counts_of(&out), (2, 0, 0, 0, 2), "{out}");
        assert_eq!(
            statuses_of(&out),
            [
                (1, "corners".to_string(), "skipped".to_string()),
                (5, "corners".to_string(), "skipped".to_string()),
            ]
        );

        // Yield entries skip naming --min-yield when only another
        // bound is given.
        let (status, out, err) = check(&["--kind", "yield", "--max-objective", "0.1"]);
        assert_eq!(status, 0, "{out} {err}");
        assert_eq!(counts_of(&out), (2, 0, 0, 0, 2), "{out}");
        for entry in entries_of(&out) {
            assert!(entry.4.contains("--min-yield"), "{}", entry.4);
        }

        // Bounds are inclusive: yield exactly at --min-yield and
        // objective exactly at --max-objective pass.
        let (status, out, err) = check(&["--kind", "yield", "--min-yield", "1"]);
        assert_eq!(status, 1, "{out} {err}");
        assert_eq!(
            statuses_of(&out),
            [
                (2, "yield".to_string(), "pass".to_string()),
                (6, "yield".to_string(), "fail".to_string()),
            ]
        );
        assert_eq!(entries_of(&out)[0].4, "yield 1 >= --min-yield 1", "{out}");
        let (status, out, err) = check(&[
            "--kind",
            "optimize",
            "--max-objective",
            &optimize_objective_text,
        ]);
        assert_eq!(status, 1, "{out} {err}");
        assert_eq!(
            statuses_of(&out),
            [
                (3, "optimize".to_string(), "pass".to_string()),
                (7, "optimize".to_string(), "fail".to_string()),
            ]
        );
        assert_eq!(
            entries_of(&out)[0].4,
            format!(
                "objective {} <= --max-objective {}",
                json_number(optimize_objective),
                json_number(optimize_objective)
            ),
            "{out}"
        );

        // The sensitivity nominal passes inside --mean-range (the
        // documented reuse of the mean bound for a measured voltage).
        let (status, out, err) = check(&["--kind", "sensitivity", "--mean-range", "0.4:0.6"]);
        assert_eq!(status, 0, "{out} {err}");
        assert_eq!(counts_of(&out), (1, 1, 1, 0, 0), "{out}");
        assert!(
            entries_of(&out)[0]
                .4
                .contains("within --mean-range 0.4:0.6"),
            "{out}"
        );

        // Filters combine by exact match, as in `experiment history`.
        let (status, out, err) = check(&[
            "--schematic",
            "divider",
            "--kind",
            "yield",
            "--min-yield",
            "0.5",
        ]);
        assert_eq!(status, 1, "{out} {err}");
        assert_eq!(counts_of(&out), (2, 2, 1, 1, 0), "{out}");
        assert_eq!(
            statuses_of(&out),
            [
                (2, "yield".to_string(), "pass".to_string()),
                (6, "yield".to_string(), "fail".to_string()),
            ]
        );
        // A schematic with no records matches nothing (not an error).
        let (status, out, err) = check(&["--schematic", "absent", "--min-yield", "0.5"]);
        assert_eq!(status, 0, "{out} {err}");
        assert_eq!(
            out.trim(),
            "{\"total\":0,\"evaluated\":0,\"passed\":0,\"failed\":0,\"skipped\":0,\"entries\":[]}",
            "{out}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn experiment_check_missing_history_no_bounds_usage_and_corrupt() {
        let root = simulate_param_project();
        let path = root.to_string_lossy().to_string();
        let history_file = experiment_history_file(&root);

        // A missing history file is an empty history: success with
        // every count zero, and checking creates nothing.
        let (status, out, err) =
            run_capture(&["experiment", "check", "--path", &path, "--min-yield", "0.5"]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(
            out.trim(),
            "{\"total\":0,\"evaluated\":0,\"passed\":0,\"failed\":0,\"skipped\":0,\"entries\":[]}",
            "{out}"
        );
        assert!(!history_file.exists());

        // No spec bound at all is a usage error listing the three
        // spec options.
        let (status, out, err) = run_capture(&["experiment", "check", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("experiment check requires at least one spec bound"),
            "{err}"
        );
        for option in ["--min-yield", "--mean-range", "--max-objective"] {
            assert!(err.contains(option), "{err}");
        }
        assert!(err.contains("Usage: icstudio"), "{err}");

        // Missing --path.
        let (status, out, err) = run_capture(&["experiment", "check", "--min-yield", "0.5"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("experiment check requires --path"), "{err}");

        // Unknown --kind lists the kinds, as in `experiment history`.
        let (status, out, err) = run_capture(&[
            "experiment",
            "check",
            "--path",
            &path,
            "--kind",
            "bogus",
            "--min-yield",
            "0.5",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown experiment kind 'bogus'"), "{err}");
        for kind in ["corners", "montecarlo", "optimize", "sensitivity", "yield"] {
            assert!(err.contains(kind), "{err}");
        }
        assert!(err.contains("Usage: icstudio"), "{err}");

        // Malformed bounds are usage errors naming the option.
        for (extra, expected) in [
            (
                &["--min-yield", "abc"][..],
                "--min-yield requires a finite number",
            ),
            (
                &["--min-yield", "NaN"][..],
                "--min-yield requires a finite number",
            ),
            (
                &["--max-objective", "inf"][..],
                "--max-objective requires a finite number",
            ),
            (&["--mean-range", "0.5"][..], "invalid --mean-range '0.5'"),
            (
                &["--mean-range", "0.6:0.5"][..],
                "invalid --mean-range '0.6:0.5'",
            ),
            (
                &["--mean-range", "inf:1"][..],
                "invalid --mean-range 'inf:1'",
            ),
        ] {
            let mut args: Vec<&str> = vec!["experiment", "check", "--path", &path];
            args.extend(extra.iter().copied());
            let (status, out, err) = run_capture(&args);
            assert_eq!(status, 1, "{extra:?}");
            assert!(out.is_empty(), "{extra:?}: {out}");
            assert!(err.contains(expected), "{extra:?}: {err}");
            assert!(err.contains("Usage: icstudio"), "{extra:?}: {err}");
        }

        // Corrupt line: the whole command fails naming the line
        // number, exactly as `experiment history` does.
        let valid = r#"{"seq":1,"kind":"corners","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":{"count":2,"mean":0.5,"stddev":0,"min":0.5,"max":0.5,"p05":0.5,"p50":0.5,"p95":0.5}},"inputHash":"0000000000000001"}"#;
        std::fs::create_dir_all(history_file.parent().unwrap()).unwrap();
        std::fs::write(&history_file, format!("{valid}\nnot json\n")).unwrap();
        let (status, out, err) =
            run_capture(&["experiment", "check", "--path", &path, "--min-yield", "0.5"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment history line 2"), "{err}");

        // A valid-JSON non-record line is corrupt at its line too.
        std::fs::write(&history_file, format!("{valid}\n[1,2]\n")).unwrap();
        let (status, out, err) =
            run_capture(&["experiment", "check", "--path", &path, "--min-yield", "0.5"]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("invalid experiment history line 2"), "{err}");

        // Entries are reported in `seq` order even when a
        // hand-edited log lists them out of order.
        let second = r#"{"seq":2,"kind":"yield","schematic":"divider","measure":"out","setup":null,"summary":{"passing":4,"samples":4,"yield":1,"failedMeasures":0},"inputHash":"0000000000000002"}"#;
        std::fs::write(&history_file, format!("{second}\n{valid}\n")).unwrap();
        let (status, out, err) = run_capture(&[
            "experiment",
            "check",
            "--path",
            &path,
            "--min-yield",
            "0.5",
            "--mean-range",
            "0:1",
        ]);
        assert_eq!(status, 0, "{out} {err}");
        let parsed = summary(&out);
        let seqs: Vec<i64> = parsed
            .get("entries")
            .and_then(|value| value.as_array())
            .expect("entries array")
            .iter()
            .map(|entry| {
                entry
                    .get("seq")
                    .and_then(|value| value.as_i64())
                    .expect("entry seq")
            })
            .collect();
        assert_eq!(seqs, [1, 2], "{out}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Writes the canonical SPICE text of the stored `inverter` schematic to
    /// `backannotated.spice` in the project root and returns its path.
    fn inverter_netlist_file(root: &Path) -> PathBuf {
        use icstudio_schematic::{SchematicStore, netlist};

        let top = SchematicStore::open(root, "inverter").expect("open inverter");
        let library = icstudio_spice::schematic_library(root).expect("schematic library");
        let flattened = netlist(&top, &library).expect("flatten inverter");
        let text =
            icstudio_netlist::SpiceWriter::canonical_text(&flattened).expect("canonical text");
        let file = root.join("backannotated.spice");
        std::fs::write(&file, text).expect("write netlist file");
        file
    }

    #[test]
    fn simulate_netlist_op_and_dc_print_the_shared_summary() {
        let root = inverter_project();
        let file = inverter_netlist_file(&root);
        let path = root.to_string_lossy().to_string();
        let netlist = file.to_string_lossy().to_string();

        // Operating point from the netlist file, run identity from its top
        // circuit name and canonical text.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            &netlist,
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("analysis").and_then(|value| value.as_str()),
            Some("op")
        );
        let run = parsed
            .get("runId")
            .and_then(|value| value.as_str())
            .expect("run id");
        assert!(run.starts_with("inverter-op-"), "{run}");
        assert_eq!(node_voltage(&parsed, "vdd"), 1.8);
        assert_eq!(node_voltage(&parsed, "in"), 0.9);

        // A path relative to the project resolves to the same file and run.
        let (status, relative, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            "backannotated.spice",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(summary(&relative), parsed);

        // DC from the file: the schematic instance name VIN resolves to the
        // netlisted source, and the transfer curve comes from the summary.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            &netlist,
            "--analysis",
            "dc",
            "--source",
            "VIN",
            "--start",
            "0",
            "--stop",
            "1.8",
            "--step",
            "0.9",
            "--output-node",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("analysis").and_then(|value| value.as_str()),
            Some("dc")
        );
        assert!(
            parsed
                .get("runId")
                .and_then(|value| value.as_str())
                .unwrap()
                .starts_with("inverter-dc-")
        );
        assert_eq!(
            parsed.get("sweptNode").and_then(|value| value.as_str()),
            Some("in")
        );
        let transfer = parsed.get("transfer").expect("transfer curve");
        assert_eq!(
            transfer.get("node").and_then(|value| value.as_str()),
            Some("out")
        );
        assert_eq!(
            transfer.get("samples").and_then(|value| value.as_i64()),
            Some(3)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn simulate_netlist_rejects_both_neither_missing_and_malformed() {
        let root = inverter_project();
        let path = root.to_string_lossy().to_string();

        // Both targets are a usage error.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--schematic",
            "inverter",
            "--netlist",
            "backannotated.spice",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("either --schematic or --netlist, not both"),
            "{err}"
        );

        // Neither target is a usage error naming both options.
        let (status, out, err) = run_capture(&["simulate", "--path", &path, "--analysis", "op"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("requires --schematic NAME or --netlist PATH"),
            "{err}"
        );

        // A missing file names the path as given.
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            "nope.spice",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read netlist 'nope.spice'"), "{err}");

        // Malformed SPICE is an invalid-netlist error naming the path.
        std::fs::write(root.join("bad.spice"), "junk\n").expect("write bad netlist");
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            "bad.spice",
            "--analysis",
            "op",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("invalid netlist 'bad.spice'"), "{err}");

        // An unknown model package reports the shared message, as one line.
        let file = inverter_netlist_file(&root);
        let netlist = file.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "simulate",
            "--path",
            &path,
            "--netlist",
            &netlist,
            "--analysis",
            "op",
            "--package",
            "acme",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert_eq!(
            err,
            "icstudio: unknown model package 'acme'; \
             expected 'open_demo_level1' or 'open_demo_bsim4'\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// A temporary project root with a two-package lock and the given allowlist.
    fn sbom_project(label: &str, allowlist: &str) -> PathBuf {
        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "icstudio-cli-{label}-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".project")).unwrap();
        std::fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n\
             [[package]]\nname = \"alpha\"\nversion = \"1.0.0\"\n\n\
             [[package]]\nname = \"beta\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        std::fs::write(root.join(".project/dependency-licences.txt"), allowlist).unwrap();
        root
    }

    /// Adds the MIT project licence and one MIT workspace crate manifest.
    fn mit_project_licence(root: &Path) {
        std::fs::write(
            root.join("LICENSE"),
            "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("rust/icstudio-fixture")).unwrap();
        std::fs::write(
            root.join("rust/icstudio-fixture/Cargo.toml"),
            "[package]\nname = \"icstudio-fixture\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\n",
        )
        .unwrap();
    }

    const PERMISSIVE_ALLOWLIST: &str = "alpha 1.0.0 MIT\nbeta 0.2.0 Apache-2.0\n";

    #[test]
    fn sbom_prints_cyclonedx_json_to_stdout() {
        let root = sbom_project("sbom-stdout", PERMISSIVE_ALLOWLIST);
        let (status, out, err) = run_capture(&["--project-root", root.to_str().unwrap(), "sbom"]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let parsed = icstudio_platform::json::parse(&out).expect("strict JSON");
        assert_eq!(
            parsed.get("specVersion").and_then(|value| value.as_str()),
            Some("1.5")
        );
        let components = parsed.get("components").unwrap().as_array().unwrap();
        assert_eq!(components.len(), 2);
        assert_eq!(
            components[0].get("purl").and_then(|value| value.as_str()),
            Some("pkg:cargo/alpha@1.0.0")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn sbom_writes_the_document_to_a_file() {
        let root = sbom_project("sbom-file", PERMISSIVE_ALLOWLIST);
        let (status, out, err) = run_capture(&[
            "--project-root",
            root.to_str().unwrap(),
            "sbom",
            "--output",
            "out/bom.json",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(out.is_empty());
        let text = std::fs::read_to_string(root.join("out/bom.json")).expect("SBOM file");
        let parsed = icstudio_platform::json::parse(&text).expect("strict JSON");
        assert_eq!(
            parsed
                .get("metadata")
                .and_then(|metadata| metadata.get("component"))
                .and_then(|component| component.get("bom-ref"))
                .and_then(|value| value.as_str()),
            Some("pkg:cargo/icstudio@0.1.0")
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn license_check_accepts_the_locked_graph_and_the_mit_project_licence() {
        let root = sbom_project("licence-ok", PERMISSIVE_ALLOWLIST);
        mit_project_licence(&root);
        let (status, out, err) =
            run_capture(&["--project-root", root.to_str().unwrap(), "license-check"]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert!(
            out.contains("licence policy: MIT project code with a permissive dependency allowlist")
        );
        assert!(out.contains("locked graph: 2 packages"), "{out}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn license_check_rejects_a_disallowed_locked_crate() {
        let root = sbom_project("licence-bad", "alpha 1.0.0 MIT\nbeta 0.2.0 GPL-3.0-only\n");
        mit_project_licence(&root);
        let (status, out, err) =
            run_capture(&["--project-root", root.to_str().unwrap(), "license-check"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("beta@0.2.0"), "{err}");
        assert!(err.contains("GPL-3.0-only"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn license_check_requires_the_mit_project_licence() {
        let root = sbom_project("licence-project", PERMISSIVE_ALLOWLIST);
        mit_project_licence(&root);
        std::fs::write(root.join("LICENSE"), "All rights reserved\n").unwrap();
        let (status, _, err) =
            run_capture(&["--project-root", root.to_str().unwrap(), "license-check"]);
        assert_eq!(status, 1);
        assert!(err.contains("workspace licence is not MIT"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A fresh temporary project root for the schematic/layout/results tests.
    fn new_commands_project(label: &str) -> PathBuf {
        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        icstudio_project::ProjectStore::create(
            &directory,
            label,
            icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
        )
        .expect("create project");
        directory
    }

    #[test]
    fn schematic_create_list_show_and_unknown() {
        let root = new_commands_project("schematicdemo");
        let path = root.to_string_lossy().to_string();

        // An empty project lists no schematics.
        let (status, out, err) = run_capture(&["schematic", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("schematics")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );

        // Create out of sorted order: `beta` first, then `amp` with ports.
        // Creation saves through SchematicStore at expected revision 0, which
        // the store assigns to revision 1.
        let (status, out, err) =
            run_capture(&["schematic", "create", "--path", &path, "--name", "beta"]);
        assert_eq!(status, 0, "{err}");
        let created = summary(&out);
        assert_eq!(
            created.get("name").and_then(|value| value.as_str()),
            Some("beta")
        );
        assert_eq!(
            created.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );

        let (status, out, err) = run_capture(&[
            "schematic",
            "create",
            "--path",
            &path,
            "--name",
            "amp",
            "--port",
            "in",
            "--port",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        let created = summary(&out);
        assert_eq!(
            created.get("name").and_then(|value| value.as_str()),
            Some("amp")
        );
        let ports: Vec<&str> = created
            .get("ports")
            .and_then(|value| value.as_array())
            .unwrap()
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert_eq!(ports, ["in", "out"]);

        // List is sorted by name and carries each revision.
        let (status, out, err) = run_capture(&["schematic", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let entries = listed
            .get("schematics")
            .and_then(|value| value.as_array())
            .unwrap();
        let names: Vec<Option<&str>> = entries
            .iter()
            .map(|entry| entry.get("name").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(names, [Some("amp"), Some("beta")]);
        assert!(
            entries
                .iter()
                .all(|entry| entry.get("revision").and_then(|value| value.as_i64()) == Some(1))
        );

        // Show returns the bounded summary with ports and instances.
        let (status, out, err) =
            run_capture(&["schematic", "show", "--path", &path, "--name", "amp"]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        assert_eq!(
            shown.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            shown
                .get("instances")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );

        // Creating an existing schematic is an error naming what exists.
        let (status, out, err) =
            run_capture(&["schematic", "create", "--path", &path, "--name", "amp"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("schematic 'amp' already exists"), "{err}");
        assert!(err.contains("amp"), "{err}");

        // An unknown schematic names the missing item and lists what exists.
        let (status, out, err) =
            run_capture(&["schematic", "show", "--path", &path, "--name", "missing"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown schematic 'missing'"), "{err}");
        assert!(err.contains("amp"), "{err}");
        assert!(err.contains("beta"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_import_cdl_two_subckts() {
        let root = new_commands_project("schematicimportcdl");
        let path = root.to_string_lossy().to_string();
        let input_file = root.join("import.cdl");
        std::fs::write(
            &input_file,
            "* imported inverter\n\
             *.SUBCKT inv in out vdd vss\n\
             *.PARAM w=1u l=0.15u\n\
             M1 out in vdd vdd pmos w=2u l=0.15u\n\
             R1 out vss 1k\n\
             *.ENDS inv\n\
             *.SUBCKT top a y vdd vss\n\
             X1 a y vdd vss inv\n\
             R2 y vss 2k\n\
             *.ENDS top\n",
        )
        .unwrap();
        let input = input_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            &input,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let created = summary(&out);
        let entries = created
            .get("schematics")
            .and_then(|value| value.as_array())
            .unwrap();
        let names: Vec<Option<&str>> = entries
            .iter()
            .map(|entry| entry.get("name").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(names, [Some("inv"), Some("top")]);
        assert!(
            entries
                .iter()
                .all(|entry| entry.get("revision").and_then(|value| value.as_i64()) == Some(1))
        );
        assert_eq!(
            icstudio_schematic::SchematicStore::list(&root).unwrap(),
            ["inv", "top"]
        );

        let inv = icstudio_schematic::SchematicStore::open(&root, "inv").unwrap();
        assert_eq!(inv.revision(), 1);
        assert_eq!(inv.ports(), ["in", "out", "vdd", "vss"]);
        assert_eq!(inv.parameters().get("w").unwrap(), "1u");
        assert_eq!(inv.parameters().get("l").unwrap(), "0.15u");
        // Imported schematics are structural only: no graphical data.
        assert!(inv.positions().is_empty());
        assert!(inv.wires().is_empty());
        assert!(inv.labels().is_empty());
        let m1 = inv.instances().get("M1").unwrap();
        assert_eq!(
            m1.master(),
            &icstudio_schematic::Master::Primitive(icstudio_netlist::DeviceKind::Mosfet)
        );
        assert_eq!(m1.terminals(), ["out", "in", "vdd", "vdd"]);
        assert_eq!(m1.model_or_value(), "pmos");
        assert_eq!(m1.parameters().get("w").unwrap(), "2u");
        assert_eq!(m1.parameters().get("l").unwrap(), "0.15u");
        let r1 = inv.instances().get("R1").unwrap();
        assert_eq!(
            r1.master(),
            &icstudio_schematic::Master::Primitive(icstudio_netlist::DeviceKind::Resistor)
        );
        assert_eq!(r1.terminals(), ["out", "vss"]);
        assert_eq!(r1.model_or_value(), "1k");

        let top = icstudio_schematic::SchematicStore::open(&root, "top").unwrap();
        assert_eq!(top.revision(), 1);
        assert_eq!(top.ports(), ["a", "y", "vdd", "vss"]);
        let x1 = top.instances().get("X1").unwrap();
        assert_eq!(
            x1.master(),
            &icstudio_schematic::Master::Subcircuit("inv".to_string())
        );
        assert_eq!(x1.terminals(), ["a", "y", "vdd", "vss"]);
        assert_eq!(x1.model_or_value(), "");
        let r2 = top.instances().get("R2").unwrap();
        assert_eq!(
            r2.master(),
            &icstudio_schematic::Master::Primitive(icstudio_netlist::DeviceKind::Resistor)
        );
        assert_eq!(r2.terminals(), ["y", "vss"]);
        assert_eq!(r2.model_or_value(), "2k");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_import_spectre_two_subckts() {
        let root = new_commands_project("schematicimportspectre");
        let path = root.to_string_lossy().to_string();
        let input_file = root.join("import.spectre");
        std::fs::write(
            &input_file,
            "simulator lang=spectre insensitive=yes\n\
             subckt inv (in out vdd vss)\n\
             parameters w=1u l=0.15u\n\
             M1 (out in vdd vdd) pmos w=2u l=0.15u\n\
             R1 (out vss) resistor r=1k\n\
             ends inv\n\
             subckt top (a y vdd vss)\n\
             X1 (a y vdd vss) inv\n\
             ends top\n",
        )
        .unwrap();
        let input = input_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            &input,
            "--format",
            "spectre",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim().lines().count(), 1, "{out}");
        let created = summary(&out);
        let entries = created
            .get("schematics")
            .and_then(|value| value.as_array())
            .unwrap();
        let names: Vec<Option<&str>> = entries
            .iter()
            .map(|entry| entry.get("name").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(names, [Some("inv"), Some("top")]);
        assert!(
            entries
                .iter()
                .all(|entry| entry.get("revision").and_then(|value| value.as_i64()) == Some(1))
        );
        assert_eq!(
            icstudio_schematic::SchematicStore::list(&root).unwrap(),
            ["inv", "top"]
        );

        let inv = icstudio_schematic::SchematicStore::open(&root, "inv").unwrap();
        assert_eq!(inv.revision(), 1);
        assert_eq!(inv.ports(), ["in", "out", "vdd", "vss"]);
        assert_eq!(inv.parameters().get("w").unwrap(), "1u");
        assert_eq!(inv.parameters().get("l").unwrap(), "0.15u");
        assert!(inv.positions().is_empty());
        assert!(inv.wires().is_empty());
        assert!(inv.labels().is_empty());
        let m1 = inv.instances().get("M1").unwrap();
        assert_eq!(
            m1.master(),
            &icstudio_schematic::Master::Primitive(icstudio_netlist::DeviceKind::Mosfet)
        );
        assert_eq!(m1.terminals(), ["out", "in", "vdd", "vdd"]);
        assert_eq!(m1.model_or_value(), "pmos");
        assert_eq!(m1.parameters().get("w").unwrap(), "2u");
        assert_eq!(m1.parameters().get("l").unwrap(), "0.15u");
        let r1 = inv.instances().get("R1").unwrap();
        assert_eq!(
            r1.master(),
            &icstudio_schematic::Master::Primitive(icstudio_netlist::DeviceKind::Resistor)
        );
        assert_eq!(r1.terminals(), ["out", "vss"]);
        assert_eq!(r1.model_or_value(), "resistor");
        assert_eq!(r1.parameters().get("r").unwrap(), "1k");

        let top = icstudio_schematic::SchematicStore::open(&root, "top").unwrap();
        assert_eq!(top.revision(), 1);
        assert_eq!(top.ports(), ["a", "y", "vdd", "vss"]);
        let x1 = top.instances().get("X1").unwrap();
        assert_eq!(
            x1.master(),
            &icstudio_schematic::Master::Subcircuit("inv".to_string())
        );
        assert_eq!(x1.terminals(), ["a", "y", "vdd", "vss"]);
        assert_eq!(x1.model_or_value(), "");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_import_malformed_input_writes_nothing() {
        let root = new_commands_project("schematicimportbad");
        let path = root.to_string_lossy().to_string();
        let (status, _, err) =
            run_capture(&["schematic", "create", "--path", &path, "--name", "keep"]);
        assert_eq!(status, 0, "{err}");
        let input_file = root.join("bad.cdl");
        std::fs::write(
            &input_file,
            "*.SUBCKT bad a b\nQ1 a b c model\n*.ENDS bad\n",
        )
        .unwrap();
        let input = input_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            &input,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("invalid cdl netlist"), "{err}");
        assert!(err.contains("bad.cdl"), "{err}");
        assert_eq!(
            icstudio_schematic::SchematicStore::list(&root).unwrap(),
            ["keep"]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_import_duplicate_name_is_atomic() {
        let root = new_commands_project("schematicimportdup");
        let path = root.to_string_lossy().to_string();
        let (status, _, err) =
            run_capture(&["schematic", "create", "--path", &path, "--name", "top"]);
        assert_eq!(status, 0, "{err}");
        let input_file = root.join("import.cdl");
        std::fs::write(
            &input_file,
            "*.SUBCKT inv in out vdd vss\n\
             M1 out in vdd vdd pmos w=2u\n\
             *.ENDS inv\n\
             *.SUBCKT top a y vdd vss\n\
             X1 a y vdd vss inv\n\
             *.ENDS top\n",
        )
        .unwrap();
        let input = input_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            &input,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("schematic 'top' already exists"), "{err}");
        // Atomicity: the clashing `top` is one of several circuits, yet
        // nothing was written -- `inv` is absent and `top` is untouched.
        assert_eq!(
            icstudio_schematic::SchematicStore::list(&root).unwrap(),
            ["top"]
        );
        let top = icstudio_schematic::SchematicStore::open(&root, "top").unwrap();
        assert_eq!(top.revision(), 1);
        assert!(top.instances().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_import_unknown_format_missing_options_and_missing_input() {
        let root = new_commands_project("schematicimportusage");
        let path = root.to_string_lossy().to_string();
        let input_file = root.join("import.cdl");
        std::fs::write(&input_file, "*.SUBCKT inv a b\nR1 a b 1k\n*.ENDS inv\n").unwrap();
        let input = input_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            &input,
            "--format",
            "verilog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("unknown schematic import format 'verilog'"),
            "{err}"
        );
        assert!(err.contains("expected 'cdl|spectre'"), "{err}");

        let (status, _, err) =
            run_capture(&["schematic", "import", "--path", &path, "--format", "cdl"]);
        assert_eq!(status, 1);
        assert!(err.contains("schematic import requires --input"), "{err}");

        let (status, _, err) =
            run_capture(&["schematic", "import", "--path", &path, "--input", &input]);
        assert_eq!(status, 1);
        assert!(err.contains("schematic import requires --format"), "{err}");

        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &path,
            "--input",
            "no-such.cdl",
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read input 'no-such.cdl'"), "{err}");

        assert!(
            icstudio_schematic::SchematicStore::list(&root)
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// A project root holding a two-level hierarchy: `top` instantiates the
    /// child schematic `stage` (instance `X1`) and adds its own resistor.
    /// `stage` declares the parameter `rval=1k` and uses it as `R1`'s
    /// model-or-value, so flattening must substitute `1k` (no parameter
    /// reference survives into the exported text).
    fn schematic_export_project(label: &str) -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        let root = new_commands_project(label);
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let stage = Schematic::new("stage")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_port("vss")
            .unwrap()
            .with_parameter("rval", "1k")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "M1",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap()
                .with_parameter("w", "2u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["out", "vss"]), "rval")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &stage).expect("save child schematic");
        let top = Schematic::new("top")
            .unwrap()
            .with_port("a")
            .unwrap()
            .with_port("y")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_port("vss")
            .unwrap()
            .with_instance(
                Instance::subcircuit("X1", "stage", nets(&["a", "y", "vdd", "vss"])).unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R2", DeviceKind::Resistor, nets(&["y", "vss"]), "2k").unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &top).expect("save top schematic");
        root
    }

    /// `(kind, terminals, model-or-value)` of every device, in the
    /// name-sorted order of the IR instance maps.
    fn netlist_devices(
        netlist: &icstudio_netlist::Netlist,
    ) -> Vec<(icstudio_netlist::DeviceKind, Vec<String>, String)> {
        netlist
            .circuits()
            .values()
            .flat_map(|circuit| circuit.instances().values())
            .map(|instance| {
                (
                    instance.kind,
                    instance.terminals.clone(),
                    instance.model_or_value.clone(),
                )
            })
            .collect()
    }

    /// The exported `text` parses back (in `format`) to exactly the
    /// flattened netlist of the stored `top` schematic, and the export is
    /// flattened: one circuit, no subcircuit instance of the child `stage`
    /// (the child name and an `X` instance are absent from the text), and
    /// the substituted parameter value (`1k`, not `rval`) is what survives.
    fn assert_export_matches_flattened(root: &Path, format: &str, text: &str) {
        let top = icstudio_schematic::SchematicStore::open(root, "top").unwrap();
        let library = icstudio_spice::schematic_library(root).unwrap();
        let flattened = icstudio_schematic::netlist(&top, &library).unwrap();
        let parsed = if format == "cdl" {
            icstudio_netlist::cdl::parse(text).expect("parse exported CDL")
        } else {
            icstudio_netlist::spectre::parse(text).expect("parse exported Spectre")
        };
        assert_eq!(parsed.top(), flattened.top(), "{format}");
        assert_eq!(parsed.circuits().len(), 1, "{format}");
        assert!(!parsed.circuits().contains_key("stage"), "{format}");
        assert_eq!(
            netlist_devices(&parsed),
            netlist_devices(&flattened),
            "{format}"
        );
        // Flattening asserted on the text itself: no subcircuit instance
        // of the child remains and no parameter reference survives.
        assert!(!text.contains("stage"), "{format}: {text}");
        assert!(
            !text
                .lines()
                .any(|line| line.starts_with("X1 ") || line.starts_with("X1 (")),
            "{format}: {text}"
        );
        assert!(!text.contains("rval"), "{format}: {text}");
        assert!(text.contains("1k"), "{format}: {text}");
        assert!(
            parsed
                .circuits()
                .values()
                .flat_map(|circuit| circuit.instances().values())
                .all(|instance| instance.kind != icstudio_netlist::DeviceKind::Subcircuit),
            "{format}"
        );
    }

    #[test]
    fn schematic_export_cdl_parses_back_to_the_flattened_netlist() {
        let root = schematic_export_project("schematicexportcdl");
        let path = root.to_string_lossy().to_string();
        // A nested output exercises parent-directory creation, and the
        // pre-existing sentinel exercises the truncate/replace policy
        // (mirroring `layout export`/`results export`).
        let output = root.join("nested").join("top.cdl");
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(&output, "sentinel-to-be-replaced").unwrap();
        let output_text = output.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "export",
            "--path",
            &path,
            "--name",
            "top",
            "--output",
            &output_text,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let exported = summary(&out);
        assert_eq!(
            exported.get("name").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            exported.get("format").and_then(|value| value.as_str()),
            Some("cdl")
        );
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some(output_text.as_str())
        );
        assert_eq!(
            exported.get("top").and_then(|value| value.as_str()),
            Some("top")
        );
        // Two devices from `stage` (M1, R1) plus `top`'s own R2.
        assert_eq!(
            exported.get("devices").and_then(|value| value.as_i64()),
            Some(3)
        );
        let text = std::fs::read_to_string(&output).expect("read exported CDL");
        assert_ne!(text, "sentinel-to-be-replaced");
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(text.len() as i64)
        );
        assert_export_matches_flattened(&root, "cdl", &text);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_export_spectre_parses_back_to_the_flattened_netlist() {
        let root = schematic_export_project("schematicexportspectre");
        let path = root.to_string_lossy().to_string();
        let output = root.join("top.spectre");
        let output_text = output.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "schematic",
            "export",
            "--path",
            &path,
            "--name",
            "top",
            "--output",
            &output_text,
            "--format",
            "spectre",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let exported = summary(&out);
        assert_eq!(
            exported.get("name").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            exported.get("format").and_then(|value| value.as_str()),
            Some("spectre")
        );
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some(output_text.as_str())
        );
        assert_eq!(
            exported.get("top").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            exported.get("devices").and_then(|value| value.as_i64()),
            Some(3)
        );
        let text = std::fs::read_to_string(&output).expect("read exported Spectre");
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(text.len() as i64)
        );
        assert_export_matches_flattened(&root, "spectre", &text);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_export_unknown_schematic_format_and_missing_options_write_nothing() {
        let root = schematic_export_project("schematicexportusage");
        let path = root.to_string_lossy().to_string();

        // An unknown schematic names the missing schematic, lists what
        // exists (the same error as `schematic show`), and writes nothing.
        let missing_output = root.join("missing.cdl");
        let missing_text = missing_output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "schematic",
            "export",
            "--path",
            &path,
            "--name",
            "missing",
            "--output",
            &missing_text,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown schematic 'missing'"), "{err}");
        assert!(err.contains("stage"), "{err}");
        assert!(err.contains("top"), "{err}");
        assert!(!missing_output.exists());

        // An unknown format is a usage error listing cdl|spectre and
        // writes nothing.
        let bad_output = root.join("top.v");
        let bad_text = bad_output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "schematic",
            "export",
            "--path",
            &path,
            "--name",
            "top",
            "--output",
            &bad_text,
            "--format",
            "verilog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("unknown schematic export format 'verilog'"),
            "{err}"
        );
        assert!(err.contains("expected 'cdl|spectre'"), "{err}");
        assert!(!bad_output.exists());

        // Missing --name/--output/--format are usage errors in sibling style.
        let output = root.join("top.cdl");
        let output_text = output.to_string_lossy().to_string();
        for (arguments, needle) in [
            (
                vec![
                    "schematic",
                    "export",
                    "--path",
                    &path,
                    "--output",
                    &output_text,
                    "--format",
                    "cdl",
                ],
                "icstudio: schematic export requires --name\n",
            ),
            (
                vec![
                    "schematic",
                    "export",
                    "--path",
                    &path,
                    "--name",
                    "top",
                    "--format",
                    "cdl",
                ],
                "icstudio: schematic export requires --output\n",
            ),
            (
                vec![
                    "schematic",
                    "export",
                    "--path",
                    &path,
                    "--name",
                    "top",
                    "--output",
                    &output_text,
                ],
                "icstudio: schematic export requires --format\n",
            ),
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{needle}");
            assert!(out.is_empty(), "{needle}");
            assert!(err.starts_with(needle), "{err}");
        }
        assert!(!output.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_export_cdl_reimports_into_a_fresh_project() {
        let root = schematic_export_project("schematicexportrt");
        let path = root.to_string_lossy().to_string();
        let output = root.join("top.cdl");
        let output_text = output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "schematic",
            "export",
            "--path",
            &path,
            "--name",
            "top",
            "--output",
            &output_text,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("devices")
                .and_then(|value| value.as_i64()),
            Some(3)
        );
        // The flattened reference the re-imported schematic must convert to.
        let top = icstudio_schematic::SchematicStore::open(&root, "top").unwrap();
        let library = icstudio_spice::schematic_library(&root).unwrap();
        let flattened = icstudio_schematic::netlist(&top, &library).unwrap();

        // Round-trip through both commands: import the exported CDL into a
        // fresh project root.
        let fresh = new_commands_project("schematicexportrtfresh");
        let fresh_path = fresh.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "schematic",
            "import",
            "--path",
            &fresh_path,
            "--input",
            &output_text,
            "--format",
            "cdl",
        ]);
        assert_eq!(status, 0, "{err}");
        let created = summary(&out);
        let entries = created
            .get("schematics")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].get("name").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            entries[0].get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            icstudio_schematic::SchematicStore::list(&fresh).unwrap(),
            ["top"]
        );

        // The conversion is the flattened circuit: the same ports and the
        // same primitive devices (name/kind/terminals/model), with no
        // subcircuit master for the child `stage`.
        let imported = icstudio_schematic::SchematicStore::open(&fresh, "top").unwrap();
        assert_eq!(imported.ports(), ["a", "y", "vdd", "vss"]);
        let primitive = |instance: &icstudio_schematic::Instance| match instance.master() {
            icstudio_schematic::Master::Primitive(kind) => *kind,
            icstudio_schematic::Master::Subcircuit(name) => {
                panic!("unexpected subcircuit master '{name}'")
            }
        };
        let imported_devices: Vec<(String, icstudio_netlist::DeviceKind, Vec<String>, String)> =
            imported
                .instances()
                .values()
                .map(|instance| {
                    (
                        instance.name().to_string(),
                        primitive(instance),
                        instance.terminals().to_vec(),
                        instance.model_or_value().to_string(),
                    )
                })
                .collect();
        let flattened_devices: Vec<(String, icstudio_netlist::DeviceKind, Vec<String>, String)> =
            flattened
                .circuits()
                .values()
                .flat_map(|circuit| circuit.instances().values())
                .map(|instance| {
                    (
                        instance.name.clone(),
                        instance.kind,
                        instance.terminals.clone(),
                        instance.model_or_value.clone(),
                    )
                })
                .collect();
        assert_eq!(imported_devices, flattened_devices);
        let _ = std::fs::remove_dir_all(fresh);
        let _ = std::fs::remove_dir_all(root);
    }

    fn sample_layout() -> icstudio_project::Layout {
        use icstudio_project::{Geometry, LayoutShape, Rect, Transform};

        let mut cells = std::collections::BTreeMap::new();
        cells.insert(
            "SUB".to_string(),
            icstudio_project::LayoutCell {
                name: "SUB".to_string(),
                shapes: Vec::new(),
                instances: Vec::new(),
            },
        );
        cells.insert(
            "TOP".to_string(),
            icstudio_project::LayoutCell {
                name: "TOP".to_string(),
                shapes: vec![LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 10).unwrap()),
                }],
                instances: vec![icstudio_project::Instance {
                    name: "U1".to_string(),
                    cell: "SUB".to_string(),
                    origin: (0, 0),
                    transform: Transform::R0,
                }],
            },
        );
        icstudio_project::Layout {
            name: "alpha".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn layout_list_show_and_unknown() {
        let root = new_commands_project("layoutdemo");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");

        let (status, out, err) = run_capture(&["layout", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let entries = listed
            .get("layouts")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].get("name").and_then(|value| value.as_str()),
            Some("alpha")
        );
        assert_eq!(
            entries[0].get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );

        let (status, out, err) =
            run_capture(&["layout", "show", "--path", &path, "--name", "alpha"]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        assert_eq!(
            shown.get("name").and_then(|value| value.as_str()),
            Some("alpha")
        );
        assert_eq!(
            shown.get("top").and_then(|value| value.as_str()),
            Some("TOP")
        );
        assert_eq!(
            shown.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        let cells = shown
            .get("cells")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(cells.len(), 2);
        let sub = cells
            .iter()
            .find(|cell| cell.get("name").and_then(|value| value.as_str()) == Some("SUB"))
            .expect("SUB cell");
        assert_eq!(sub.get("shapes").and_then(|value| value.as_i64()), Some(0));
        assert_eq!(
            sub.get("instances").and_then(|value| value.as_i64()),
            Some(0)
        );
        let top = cells
            .iter()
            .find(|cell| cell.get("name").and_then(|value| value.as_str()) == Some("TOP"))
            .expect("TOP cell");
        assert_eq!(top.get("shapes").and_then(|value| value.as_i64()), Some(1));
        assert_eq!(
            top.get("instances").and_then(|value| value.as_i64()),
            Some(1)
        );

        let (status, out, err) =
            run_capture(&["layout", "show", "--path", &path, "--name", "missing"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout 'missing'"), "{err}");
        assert!(err.contains("alpha"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_create_list_show_reopen_duplicate_and_errors() {
        let root = new_commands_project("layoutcreate");
        let path = root.to_string_lossy().to_string();

        // Missing --name is a usage error in the existing style.
        let (status, out, err) = run_capture(&["layout", "create", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: layout create requires --name\n"),
            "{err}"
        );
        assert!(
            err.contains("layout create --path PATH --name NAME"),
            "{err}"
        );

        // Unknown options are rejected like the sibling subcommands.
        let (status, out, err) = run_capture(&[
            "layout", "create", "--path", &path, "--name", "alpha", "--bogus", "x",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unexpected arguments: --bogus x"), "{err}");
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            Vec::<String>::new()
        );

        // An unknown layout subcommand still errors.
        let (status, out, err) = run_capture(&["layout", "frobnicate", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout command 'frobnicate'"), "{err}");

        // A non-positive database unit fails validation and stores nothing.
        let (status, out, err) = run_capture(&[
            "layout", "create", "--path", &path, "--name", "bad", "--dbu", "0",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("invalid layout 'bad'"), "{err}");
        assert!(err.contains("database unit"), "{err}");
        assert!(
            !icstudio_project::LayoutStore::list(&root)
                .unwrap()
                .contains(&"bad".to_string())
        );

        // Default create: top defaults to the layout name, dbu to 1e-9, and
        // the first save through the store is revision 1.
        let (status, created_out, err) =
            run_capture(&["layout", "create", "--path", &path, "--name", "created"]);
        assert_eq!(status, 0, "{err}");
        let created = summary(&created_out);
        assert_eq!(
            created.get("name").and_then(|value| value.as_str()),
            Some("created")
        );
        assert_eq!(
            created.get("top").and_then(|value| value.as_str()),
            Some("created")
        );
        assert_eq!(
            created.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        let cells = created
            .get("cells")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(cells.len(), 1);
        assert_eq!(
            cells[0].get("name").and_then(|value| value.as_str()),
            Some("created")
        );
        assert_eq!(
            cells[0].get("shapes").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            cells[0].get("instances").and_then(|value| value.as_i64()),
            Some(0)
        );

        // `layout list` shows the created layout at revision 1.
        let (status, out, err) = run_capture(&["layout", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let entries = listed
            .get("layouts")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].get("name").and_then(|value| value.as_str()),
            Some("created")
        );
        assert_eq!(
            entries[0].get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );

        // `layout show` output equals the `layout create` output exactly.
        let (status, shown_out, err) =
            run_capture(&["layout", "show", "--path", &path, "--name", "created"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(shown_out, created_out);

        // The store reopens an empty, valid layout at revision 1 with the
        // requested top and the default database unit (GDSII reals round
        // trip to well within 1e-12 relative).
        let (layout, revision) =
            icstudio_project::LayoutStore::open(&root, "created").expect("reopen layout");
        assert_eq!(revision, 1);
        assert_eq!(layout.name, "created");
        assert_eq!(layout.top, "created");
        assert!(
            (layout.dbu_in_meters - 1e-9).abs() <= 1e-9 * 1e-12,
            "default dbu {} should be 1e-9",
            layout.dbu_in_meters
        );
        assert_eq!(layout.cells.len(), 1);
        let cell = layout.cells.get("created").expect("top cell");
        assert!(cell.shapes.is_empty());
        assert!(cell.instances.is_empty());
        layout.validate().expect("created layout is valid");

        // A duplicate create fails named and leaves the stored layout,
        // its bytes, and its revision untouched (even with other options).
        let layout_file =
            icstudio_project::LayoutStore::path(&root, "created").expect("layout path");
        let before_bytes = std::fs::read(&layout_file).unwrap();
        let (status, out, err) = run_capture(&[
            "layout", "create", "--path", &path, "--name", "created", "--top", "OTHER", "--dbu",
            "1e-6",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("layout 'created' already exists"), "{err}");
        assert!(err.contains("created"), "{err}");
        assert_eq!(std::fs::read(&layout_file).unwrap(), before_bytes);
        let (stored, revision) =
            icstudio_project::LayoutStore::open(&root, "created").expect("reopen layout");
        assert_eq!(revision, 1);
        assert_eq!(stored, layout);

        // Custom --top and --dbu are honoured.
        let (status, out, err) = run_capture(&[
            "layout", "create", "--path", &path, "--name", "custom", "--top", "MYTOP", "--dbu",
            "1e-6",
        ]);
        assert_eq!(status, 0, "{err}");
        let created = summary(&out);
        assert_eq!(
            created.get("name").and_then(|value| value.as_str()),
            Some("custom")
        );
        assert_eq!(
            created.get("top").and_then(|value| value.as_str()),
            Some("MYTOP")
        );
        assert_eq!(
            created.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        let (layout, revision) =
            icstudio_project::LayoutStore::open(&root, "custom").expect("reopen layout");
        assert_eq!(revision, 1);
        assert_eq!(layout.top, "MYTOP");
        assert!(
            (layout.dbu_in_meters - 1e-6).abs() <= 1e-6 * 1e-12,
            "custom dbu {} should be 1e-6",
            layout.dbu_in_meters
        );
        assert_eq!(layout.cells.len(), 1);
        assert!(layout.cells.contains_key("MYTOP"));
        layout.validate().expect("created layout is valid");

        // List now shows both layouts, sorted by name.
        let (status, out, err) = run_capture(&["layout", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let entries = listed
            .get("layouts")
            .and_then(|value| value.as_array())
            .unwrap();
        let names: Vec<Option<&str>> = entries
            .iter()
            .map(|entry| entry.get("name").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(names, [Some("created"), Some("custom")]);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_export_import_oasis_and_gds_round_trip() {
        let root = new_commands_project("layoutio");
        let path = root.to_string_lossy().to_string();
        let shapes = vec![
            signoff_shape(1, 0, 0, 0, 10, 20),
            signoff_shape(2, 1, 20, 30, 35, 60),
        ];
        let layout = signoff_layout("alpha", 1e-9, shapes.clone());
        icstudio_project::LayoutStore::save(&root, &layout).expect("save layout");
        let (stored, stored_revision) =
            icstudio_project::LayoutStore::open(&root, "alpha").expect("reopen stored layout");
        assert_eq!(stored_revision, 1);
        assert_eq!(stored.top, "TOP");
        assert_eq!(stored.cells["TOP"].shapes, shapes);

        for (format, extension, imported_name) in [
            ("oasis", "oasis", "alpha-oasis"),
            ("gds", "gds", "alpha-gds"),
        ] {
            // Export the stored layout in this format.
            let output = root.join(format!("alpha.{extension}"));
            let output_text = output.to_string_lossy().to_string();
            let (status, out, err) = run_capture(&[
                "layout",
                "export",
                "--path",
                &path,
                "--name",
                "alpha",
                "--output",
                &output_text,
                "--format",
                format,
            ]);
            assert_eq!(status, 0, "{format}: {err}");
            assert!(err.is_empty(), "{format}");
            assert_eq!(out.lines().count(), 1, "{format}");
            let exported = summary(&out);
            assert_eq!(
                exported.get("name").and_then(|value| value.as_str()),
                Some("alpha")
            );
            assert_eq!(
                exported.get("format").and_then(|value| value.as_str()),
                Some(format)
            );
            assert_eq!(
                exported.get("output").and_then(|value| value.as_str()),
                Some(output_text.as_str())
            );
            assert_eq!(
                exported.get("top").and_then(|value| value.as_str()),
                Some("TOP")
            );
            assert_eq!(
                exported.get("revision").and_then(|value| value.as_i64()),
                Some(1)
            );
            let bytes = std::fs::read(&output).expect("read exported layout");
            assert_eq!(
                exported.get("bytes").and_then(|value| value.as_i64()),
                Some(bytes.len() as i64)
            );
            let cells = exported
                .get("cells")
                .and_then(|value| value.as_array())
                .unwrap();
            assert_eq!(cells.len(), 1);
            assert_eq!(
                cells[0].get("shapes").and_then(|value| value.as_i64()),
                Some(2)
            );

            // The bytes parse back with the matching reader and carry the
            // same top cell and shape geometry. (The GDS library name is
            // preserved; the OASIS reader names the layout after its top
            // cell, which the import rename below discards anyway.)
            let parsed = if format == "oasis" {
                icstudio_project::read_oasis(&bytes).expect("parse exported OASIS")
            } else {
                icstudio_project::read_gds(&bytes).expect("parse exported GDS")
            };
            assert_eq!(parsed.top, stored.top, "{format}");
            assert_eq!(parsed.cells.len(), stored.cells.len(), "{format}");
            assert_eq!(
                parsed.cells["TOP"].shapes, stored.cells["TOP"].shapes,
                "{format}"
            );
            assert_eq!(
                parsed
                    .cells
                    .values()
                    .map(|cell| cell.shapes.len())
                    .sum::<usize>(),
                2,
                "{format}"
            );
            assert_eq!(parsed.name, if format == "oasis" { "TOP" } else { "alpha" });

            // Import the same bytes under a new name: the destination name
            // wins, the top cell is unchanged, and the summary is exactly
            // the `layout show` shape at revision 1.
            let (status, import_out, err) = run_capture(&[
                "layout",
                "import",
                "--path",
                &path,
                "--name",
                imported_name,
                "--input",
                &output_text,
                "--format",
                format,
            ]);
            assert_eq!(status, 0, "{format}: {err}");
            let imported = summary(&import_out);
            assert_eq!(
                imported.get("name").and_then(|value| value.as_str()),
                Some(imported_name)
            );
            assert_eq!(
                imported.get("top").and_then(|value| value.as_str()),
                Some("TOP")
            );
            assert_eq!(
                imported.get("revision").and_then(|value| value.as_i64()),
                Some(1)
            );
            let cells = imported
                .get("cells")
                .and_then(|value| value.as_array())
                .unwrap();
            assert_eq!(cells.len(), 1);
            assert_eq!(
                cells[0].get("shapes").and_then(|value| value.as_i64()),
                Some(2)
            );

            let (status, show_out, err) =
                run_capture(&["layout", "show", "--path", &path, "--name", imported_name]);
            assert_eq!(status, 0, "{format}: {err}");
            assert_eq!(show_out, import_out, "{format}");

            // The reopened layout carries the same cells and geometry.
            let (reopened, revision) =
                icstudio_project::LayoutStore::open(&root, imported_name).expect("reopen import");
            assert_eq!(revision, 1);
            assert_eq!(reopened.name, imported_name);
            assert_eq!(reopened.top, stored.top);
            assert_eq!(reopened.cells, stored.cells, "{format}");
            assert!(
                (reopened.dbu_in_meters - stored.dbu_in_meters).abs()
                    <= stored.dbu_in_meters * 1e-9,
                "{format}: dbu {} vs {}",
                reopened.dbu_in_meters,
                stored.dbu_in_meters
            );
            reopened.validate().expect("imported layout is valid");

            // A duplicate import is refused by name and leaves the stored
            // layout byte-for-byte unchanged at revision 1.
            let stored_file =
                icstudio_project::LayoutStore::path(&root, imported_name).expect("layout path");
            let before = std::fs::read(&stored_file).expect("stored layout bytes");
            let (status, out, err) = run_capture(&[
                "layout",
                "import",
                "--path",
                &path,
                "--name",
                imported_name,
                "--input",
                &output_text,
                "--format",
                format,
            ]);
            assert_eq!(status, 1, "{format}");
            assert!(out.is_empty(), "{format}");
            assert!(
                err.contains(&format!("layout '{imported_name}' already exists")),
                "{format}: {err}"
            );
            assert_eq!(std::fs::read(&stored_file).unwrap(), before, "{format}");
            let (again, revision) =
                icstudio_project::LayoutStore::open(&root, imported_name).expect("reopen import");
            assert_eq!(revision, 1);
            assert_eq!(again, reopened, "{format}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_export_overwrites_existing_output_and_rejects_bad_invocations() {
        let root = new_commands_project("layoutexport");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");

        // Overwrite policy (mirroring `results export`): an existing
        // output file is replaced, not refused.
        let output = root.join("alpha.oasis");
        let output_text = output.to_string_lossy().to_string();
        std::fs::write(&output, b"sentinel-to-be-replaced").expect("write sentinel");
        let (status, out, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "alpha",
            "--output",
            &output_text,
            "--format",
            "oasis",
        ]);
        assert_eq!(status, 0, "{err}");
        let bytes = std::fs::read(&output).expect("read overwritten output");
        assert_ne!(bytes, b"sentinel-to-be-replaced");
        assert_eq!(
            summary(&out).get("bytes").and_then(|value| value.as_i64()),
            Some(bytes.len() as i64)
        );
        let parsed = icstudio_project::read_oasis(&bytes).expect("parse overwritten OASIS");
        assert_eq!(parsed.top, "TOP");
        assert_eq!(parsed.cells["TOP"].shapes.len(), 1);
        // Exporting again, in the other format over the same path, also
        // replaces the previous file.
        let (status, _, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "alpha",
            "--output",
            &output_text,
            "--format",
            "gds",
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = icstudio_project::read_gds(&std::fs::read(&output).unwrap())
            .expect("parse overwritten GDS");
        assert_eq!(parsed.top, "TOP");
        assert_eq!(parsed.name, "alpha");

        // An unknown layout names the missing layout, lists what exists,
        // and writes nothing.
        let missing_output = root.join("missing.oasis");
        let missing_text = missing_output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "missing",
            "--output",
            &missing_text,
            "--format",
            "oasis",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout 'missing'"), "{err}");
        assert!(err.contains("alpha"), "{err}");
        assert!(!missing_output.exists());

        // An unknown format is a usage error listing oasis|gds and writes
        // nothing.
        let bad_output = root.join("alpha.lef");
        let bad_text = bad_output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout", "export", "--path", &path, "--name", "alpha", "--output", &bad_text,
            "--format", "lef",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout format 'lef'"), "{err}");
        assert!(err.contains("oasis|gds"), "{err}");
        assert!(!bad_output.exists());

        // Missing --name/--output/--format are usage errors in sibling style.
        for (arguments, needle) in [
            (
                vec![
                    "layout", "export", "--path", &path, "--name", "alpha", "--format", "oasis",
                ],
                "icstudio: layout export requires --output\n",
            ),
            (
                vec![
                    "layout",
                    "export",
                    "--path",
                    &path,
                    "--name",
                    "alpha",
                    "--output",
                    &output_text,
                ],
                "icstudio: layout export requires --format\n",
            ),
            (
                vec![
                    "layout",
                    "export",
                    "--path",
                    &path,
                    "--output",
                    &output_text,
                    "--format",
                    "oasis",
                ],
                "icstudio: layout export requires --name\n",
            ),
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{needle}");
            assert!(out.is_empty(), "{needle}");
            assert!(err.starts_with(needle), "{err}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_import_rejects_malformed_missing_and_bad_invocations() {
        let root = new_commands_project("layoutimport");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");
        let only_alpha = vec!["alpha".to_string()];

        // A missing input names the path as given and stores nothing.
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported",
            "--input",
            "missing.oasis",
            "--format",
            "oasis",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read layout 'missing.oasis':"), "{err}");
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            only_alpha
        );

        // Malformed bytes for either format are a named invalid-layout
        // error and store nothing.
        for format in ["oasis", "gds"] {
            let bad = root.join(format!("bad.{format}"));
            std::fs::write(&bad, b"not a layout").expect("write malformed layout");
            let bad_text = bad.to_string_lossy().to_string();
            let target = format!("bad-{format}");
            let (status, out, err) = run_capture(&[
                "layout", "import", "--path", &path, "--name", &target, "--input", &bad_text,
                "--format", format,
            ]);
            assert_eq!(status, 1, "{format}");
            assert!(out.is_empty(), "{format}");
            assert!(
                err.contains(&format!("invalid {format} layout '{bad_text}':")),
                "{format}: {err}"
            );
            assert_eq!(
                icstudio_project::LayoutStore::list(&root).unwrap(),
                only_alpha
            );
        }

        // An unknown format is a usage error listing oasis|gds|def and
        // stores nothing (it is rejected before the input is read).
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported",
            "--input",
            "missing.oasis",
            "--format",
            "lef",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout format 'lef'"), "{err}");
        assert!(err.contains("expected 'oasis|gds|def'"), "{err}");
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            only_alpha
        );

        // Missing --name/--input/--format are usage errors in sibling style.
        for (arguments, needle) in [
            (
                vec![
                    "layout", "import", "--path", &path, "--name", "imported", "--format", "oasis",
                ],
                "icstudio: layout import requires --input\n",
            ),
            (
                vec![
                    "layout", "import", "--path", &path, "--input", "x.oasis", "--format", "oasis",
                ],
                "icstudio: layout import requires --name\n",
            ),
            (
                vec![
                    "layout", "import", "--path", &path, "--name", "imported", "--input", "x.oasis",
                ],
                "icstudio: layout import requires --format\n",
            ),
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{needle}");
            assert!(out.is_empty(), "{needle}");
            assert!(err.starts_with(needle), "{err}");
            assert_eq!(
                icstudio_project::LayoutStore::list(&root).unwrap(),
                only_alpha
            );
        }

        // Importing under an existing name (here the stored GDS stream of
        // `alpha` itself) is refused and leaves the stored layout
        // byte-for-byte unchanged.
        let alpha_file = icstudio_project::LayoutStore::path(&root, "alpha").expect("layout path");
        let alpha_text = alpha_file.to_string_lossy().to_string();
        let before = std::fs::read(&alpha_file).expect("stored layout bytes");
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "alpha",
            "--input",
            &alpha_text,
            "--format",
            "gds",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("layout 'alpha' already exists"), "{err}");
        assert_eq!(std::fs::read(&alpha_file).unwrap(), before);
        assert_eq!(
            icstudio_project::LayoutStore::revision(&root, "alpha").unwrap(),
            1
        );
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            only_alpha
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_export_def_and_import_def_requires_lef() {
        let root = new_commands_project("layoutdef");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");
        let (stored, stored_revision) =
            icstudio_project::LayoutStore::open(&root, "alpha").expect("reopen stored layout");
        assert_eq!(stored_revision, 1);
        let expected_def =
            icstudio_project::DefDesign::from_layout(&stored).expect("stored layout to DEF");
        assert_eq!(expected_def.design, "alpha");
        assert_eq!(expected_def.dbu_per_micron, 1000);
        assert_eq!(
            expected_def.die_area,
            icstudio_project::Rect {
                min_x: 0,
                min_y: 0,
                max_x: 10,
                max_y: 10,
            }
        );
        assert_eq!(
            expected_def.components,
            vec![icstudio_project::DefComponent {
                name: "U1".to_string(),
                macro_name: "SUB".to_string(),
                origin: (0, 0),
                orientation: icstudio_project::Transform::R0,
            }]
        );
        assert!(expected_def.nets.is_empty());

        // Export as DEF into a not-yet-existing parent directory: the
        // shared export path creates it and writes the DEF text.
        let output = root.join("nested").join("alpha.def");
        let output_text = output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "alpha",
            "--output",
            &output_text,
            "--format",
            "def",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.lines().count(), 1);
        let exported = summary(&out);
        assert_eq!(
            exported.get("name").and_then(|value| value.as_str()),
            Some("alpha")
        );
        assert_eq!(
            exported.get("format").and_then(|value| value.as_str()),
            Some("def")
        );
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some(output_text.as_str())
        );
        assert_eq!(
            exported.get("top").and_then(|value| value.as_str()),
            Some("TOP")
        );
        assert_eq!(
            exported.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        let bytes = std::fs::read(&output).expect("read exported DEF");
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(bytes.len() as i64)
        );
        let cells = exported
            .get("cells")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(cells.len(), 2);
        // The file parses back to exactly the `from_layout` model of the
        // stored layout.
        let parsed = icstudio_project::parse_def(&String::from_utf8(bytes.clone()).unwrap())
            .expect("parse exported DEF");
        assert_eq!(parsed, expected_def);

        // Re-exporting replaces an existing file, like oasis|gds.
        std::fs::write(&output, b"junk").expect("clobber DEF output");
        let (status, out, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "alpha",
            "--output",
            &output_text,
            "--format",
            "def",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(!out.is_empty());
        let reparsed = icstudio_project::parse_def(
            &std::fs::read_to_string(&output).expect("read re-exported DEF"),
        )
        .expect("parse re-exported DEF");
        assert_eq!(reparsed, expected_def);

        // DEF import requires `--lef`: even the file just exported is a
        // usage error without it, and nothing is stored.
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &output_text,
            "--format",
            "def",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: layout import --format def requires --lef\n"),
            "{err}"
        );
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            vec!["alpha".to_string()]
        );

        // Unknown formats are still usage errors in both directions,
        // listing each direction's formats, and write/store nothing.
        let bad_output = root.join("bad.def");
        let bad_text = bad_output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout", "export", "--path", &path, "--name", "alpha", "--output", &bad_text,
            "--format", "lef",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout format 'lef'"), "{err}");
        assert!(err.contains("expected 'oasis|gds|def'"), "{err}");
        assert!(!bad_output.exists());

        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported",
            "--input",
            &output_text,
            "--format",
            "lef",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout format 'lef'"), "{err}");
        assert!(err.contains("expected 'oasis|gds|def'"), "{err}");
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            vec!["alpha".to_string()]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// One-macro LEF fixture for DEF import: `metal1`/`metal2` routing,
    /// `via1` cut, `VIA12`, and macro `INVX1` with one OBS rectangle on
    /// `metal1`. Grammar shapes copied from the `icstudio-project`
    /// LEF/DEF tests.
    const DEF_IMPORT_LEF: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal2
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
END via1
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
  END
END INVX1
END LIBRARY
"#;

    /// Matching DEF fixture: design `top`, one `INVX1` component, and
    /// one routed net whose `metal1` run reaches `VIA12` at
    /// `(3000, 2000)` before continuing on `metal2`.
    const DEF_IMPORT_DEF: &str = r#"VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 10000 10000 ) ;
COMPONENTS 1 ;
  - U1 INVX1 + PLACED ( 1000 2000 ) N ;
END COMPONENTS
NETS 1 ;
  - n1 ( U1 A ) ( U1 Y ) + ROUTED metal1 ( 1000 2000 ) ( 3000 2000 ) VIA12 ( 3000 2000 ) metal2 ( 3000 2000 ) ( 3000 4000 ) ;
END NETS
END DESIGN
"#;

    #[test]
    fn layout_import_def_with_lef_stores_converted_layout() {
        let root = new_commands_project("layoutdefimport");
        let path = root.to_string_lossy().to_string();
        let lef_file = root.join("design.lef");
        let def_file = root.join("design.def");
        std::fs::write(&lef_file, DEF_IMPORT_LEF).expect("write LEF fixture");
        std::fs::write(&def_file, DEF_IMPORT_DEF).expect("write DEF fixture");
        let lef_text = lef_file.to_string_lossy().to_string();
        let def_text = def_file.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &def_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.lines().count(), 1);
        let imported = summary(&out);
        // `--name` wins for the layout name; `to_layout` named the top
        // cell (and `top`) after the DEF design `top`, unchanged.
        assert_eq!(
            imported.get("name").and_then(|value| value.as_str()),
            Some("imported-def")
        );
        assert_eq!(
            imported.get("top").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            imported.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        let cells = imported
            .get("cells")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(
            cells[0].get("name").and_then(|value| value.as_str()),
            Some("INVX1")
        );
        assert_eq!(
            cells[0].get("shapes").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            cells[0].get("instances").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            cells[1].get("name").and_then(|value| value.as_str()),
            Some("top")
        );
        assert_eq!(
            cells[1].get("shapes").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            cells[1].get("instances").and_then(|value| value.as_i64()),
            Some(1)
        );

        // The import summary is byte-identical to `layout show`.
        let (status, show_out, err) =
            run_capture(&["layout", "show", "--path", &path, "--name", "imported-def"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, out);

        // Reopened layout: macro cell OBS shapes, top instances, and
        // routed path shapes from `DefDesign::to_layout`.
        let (layout, revision) =
            icstudio_project::LayoutStore::open(&root, "imported-def").expect("reopen import");
        assert_eq!(revision, 1);
        assert_eq!(layout.name, "imported-def");
        assert_eq!(layout.top, "top");
        assert!((layout.dbu_in_meters - 1e-9).abs() < 1e-18);

        let macro_cell = &layout.cells["INVX1"];
        assert_eq!(macro_cell.instances.len(), 0);
        assert_eq!(macro_cell.shapes.len(), 1);
        assert_eq!(macro_cell.shapes[0].layer, 1);
        assert_eq!(macro_cell.shapes[0].datatype, 0);
        assert_eq!(
            macro_cell.shapes[0].geometry,
            icstudio_project::Geometry::Rectangle(
                icstudio_project::Rect::new(100, 100, 900, 300).unwrap()
            )
        );

        let top = &layout.cells["top"];
        assert_eq!(top.instances.len(), 1);
        assert_eq!(top.instances[0].name, "U1");
        assert_eq!(top.instances[0].cell, "INVX1");
        assert_eq!(top.instances[0].origin, (1000, 2000));
        assert_eq!(top.instances[0].transform, icstudio_project::Transform::R0);
        assert_eq!(top.shapes.len(), 2);
        assert_eq!(
            top.shapes[0].geometry,
            icstudio_project::Geometry::Path {
                points: vec![(1000, 2000), (3000, 2000)],
                width: 200,
            }
        );
        assert_eq!(top.shapes[0].layer, 1);
        assert_eq!(top.shapes[0].datatype, 0);
        assert_eq!(
            top.shapes[1].geometry,
            icstudio_project::Geometry::Path {
                points: vec![(3000, 2000), (3000, 4000)],
                width: 200,
            }
        );
        assert_eq!(top.shapes[1].layer, 2);
        assert_eq!(top.shapes[1].datatype, 1);

        // A duplicate destination name is refused and leaves the
        // stored layout byte-for-byte unchanged at revision 1.
        let stored_file =
            icstudio_project::LayoutStore::path(&root, "imported-def").expect("layout path");
        let before = std::fs::read(&stored_file).expect("stored layout bytes");
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &def_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("layout 'imported-def' already exists"),
            "{err}"
        );
        assert_eq!(std::fs::read(&stored_file).unwrap(), before);
        assert_eq!(
            icstudio_project::LayoutStore::revision(&root, "imported-def").unwrap(),
            1
        );
        assert_eq!(
            icstudio_project::LayoutStore::list(&root).unwrap(),
            vec!["imported-def".to_string()]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_import_def_round_trip_from_exported_def() {
        let root = new_commands_project("layoutdefexportseed");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");
        let exported = root.join("alpha.def");
        let exported_text = exported.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "export",
            "--path",
            &path,
            "--name",
            "alpha",
            "--output",
            &exported_text,
            "--format",
            "def",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(!out.is_empty());

        // Import the exported DEF back, under a new name in a fresh
        // project, with a LEF declaring the exported component's
        // macro `SUB`.
        let fresh = new_commands_project("layoutdefroundtrip");
        let fresh_path = fresh.to_string_lossy().to_string();
        let lef_file = fresh.join("sub.lef");
        std::fs::write(
            &lef_file,
            "VERSION 5.8 ;\n\
             UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\n\
             LAYER metal1\n  TYPE ROUTING ;\n  WIDTH 0.20 ;\nEND metal1\n\
             MACRO SUB\n  CLASS CORE ;\n  SIZE 1.0 BY 1.0 ;\n  ORIGIN 0 0 ;\n\
             OBS\n    LAYER metal1 ;\n    RECT 0.0 0.0 1.0 1.0 ;\n  END\n\
             END SUB\nEND LIBRARY\n",
        )
        .expect("write round-trip LEF");
        let lef_text = lef_file.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &fresh_path,
            "--name",
            "restored",
            "--input",
            &exported_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let restored_summary = summary(&out);
        assert_eq!(
            restored_summary
                .get("name")
                .and_then(|value| value.as_str()),
            Some("restored")
        );
        // The exported DEF design is the seeded layout name `alpha`,
        // which `to_layout` uses for `top`; `--name` renames only the
        // layout name.
        assert_eq!(
            restored_summary.get("top").and_then(|value| value.as_str()),
            Some("alpha")
        );
        assert_eq!(
            restored_summary
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(1)
        );

        let (status, show_out, err) = run_capture(&[
            "layout",
            "show",
            "--path",
            &fresh_path,
            "--name",
            "restored",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, out);

        let (layout, revision) =
            icstudio_project::LayoutStore::open(&fresh, "restored").expect("reopen restored");
        assert_eq!(revision, 1);
        assert_eq!(layout.name, "restored");
        assert_eq!(layout.top, "alpha");
        let top = &layout.cells["alpha"];
        assert_eq!(top.instances.len(), 1);
        assert_eq!(top.instances[0].name, "U1");
        assert_eq!(top.instances[0].cell, "SUB");
        assert_eq!(top.instances[0].origin, (0, 0));
        assert_eq!(top.instances[0].transform, icstudio_project::Transform::R0);
        let sub = &layout.cells["SUB"];
        assert_eq!(sub.shapes.len(), 1);
        assert_eq!(
            sub.shapes[0].geometry,
            icstudio_project::Geometry::Rectangle(
                icstudio_project::Rect::new(0, 0, 1000, 1000).unwrap()
            )
        );
        let _ = std::fs::remove_dir_all(fresh);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_import_def_discipline_and_named_failures_store_nothing() {
        let root = new_commands_project("layoutdeffailures");
        let path = root.to_string_lossy().to_string();
        let lef_file = root.join("design.lef");
        let def_file = root.join("design.def");
        std::fs::write(&lef_file, DEF_IMPORT_LEF).expect("write LEF fixture");
        std::fs::write(&def_file, DEF_IMPORT_DEF).expect("write DEF fixture");
        let lef_text = lef_file.to_string_lossy().to_string();
        let def_text = def_file.to_string_lossy().to_string();
        let nothing_stored = |err: &str| {
            assert!(
                icstudio_project::LayoutStore::list(&root)
                    .unwrap()
                    .is_empty(),
                "failure stored a layout: {err}"
            );
        };

        // Missing `--lef` for `--format def` is a usage error.
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &def_text,
            "--format",
            "def",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: layout import --format def requires --lef\n"),
            "{err}"
        );
        nothing_stored(&err);

        // `--lef` with a non-DEF format is a usage error, not ignored.
        for format in ["gds", "oasis"] {
            let (status, out, err) = run_capture(&[
                "layout", "import", "--path", &path, "--name", "imported", "--input", &def_text,
                "--format", format, "--lef", &lef_text,
            ]);
            assert_eq!(status, 1, "{format}");
            assert!(out.is_empty(), "{format}");
            assert!(
                err.starts_with("icstudio: layout import --lef requires --format def\n"),
                "{format}: {err}"
            );
            nothing_stored(&err);
        }

        // A missing DEF input names the input as given.
        let missing_def = root.join("missing.def");
        let missing_def_text = missing_def.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &missing_def_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("cannot read layout '{missing_def_text}':")),
            "{err}"
        );
        nothing_stored(&err);

        // A missing LEF names the LEF path as given.
        let missing_lef = root.join("missing.lef");
        let missing_lef_text = missing_lef.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &def_text,
            "--format",
            "def",
            "--lef",
            &missing_lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("cannot read lef library '{missing_lef_text}':")),
            "{err}"
        );
        nothing_stored(&err);

        // Malformed DEF is a named invalid-def error carrying the
        // parser's line-numbered message.
        let bad_def = root.join("bad.def");
        std::fs::write(
            &bad_def,
            "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( xx 10 ) ;\nEND DESIGN\n",
        )
        .expect("write malformed DEF");
        let bad_def_text = bad_def.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &bad_def_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid def layout '{bad_def_text}':")),
            "{err}"
        );
        assert!(err.contains("invalid integer 'xx'"), "{err}");
        nothing_stored(&err);

        // Malformed LEF is a named invalid-lef error carrying the
        // parser's line-numbered message.
        let bad_lef = root.join("bad.lef");
        std::fs::write(
            &bad_lef,
            "LAYER metal1\n TYPE ROUTING ;\n WIDTH abc ;\nEND metal1\n",
        )
        .expect("write malformed LEF");
        let bad_lef_text = bad_lef.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &def_text,
            "--format",
            "def",
            "--lef",
            &bad_lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid lef library '{bad_lef_text}':")),
            "{err}"
        );
        assert!(err.contains("invalid number 'abc'"), "{err}");
        nothing_stored(&err);

        // An unknown macro parses as DEF but fails `to_layout` naming
        // the macro and component, and stores nothing.
        let ghost_def = root.join("ghost.def");
        std::fs::write(
            &ghost_def,
            "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n\
             - U9 GHOST + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
        )
        .expect("write unknown-macro DEF");
        let ghost_def_text = ghost_def.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "import",
            "--path",
            &path,
            "--name",
            "imported-def",
            "--input",
            &ghost_def_text,
            "--format",
            "def",
            "--lef",
            &lef_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid def layout '{ghost_def_text}':")),
            "{err}"
        );
        assert!(err.contains("unknown macro 'GHOST'"), "{err}");
        assert!(err.contains("component 'U9'"), "{err}");
        nothing_stored(&err);
        let _ = std::fs::remove_dir_all(root);
    }

    fn sample_result_set(
        run_id: &str,
        signals: Vec<icstudio_results::Signal>,
    ) -> icstudio_results::ResultSet {
        icstudio_results::ResultSet::new(
            icstudio_results::RunManifest {
                run_id: run_id.to_string(),
                project_id: "0123456789abcdef0123456789abcdef".to_string(),
                project_revision: 1,
                analysis: "tran".to_string(),
                input_hash: "deadbeef".to_string(),
                solver: "test".to_string(),
                solver_version: "0.1.0".to_string(),
            },
            signals,
        )
        .expect("result set")
    }

    #[test]
    fn results_list_show_export_round_trip_and_unknown() {
        fn value_at(set: &icstudio_results::ResultSet, name: &str, time: f64) -> f64 {
            let signal = &set.signals()[name];
            let index = signal
                .axis
                .iter()
                .position(|candidate| *candidate == time)
                .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
            signal.values[index]
        }

        let root = new_commands_project("resultsdemo");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        let small = sample_result_set(
            "run-1",
            vec![
                icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0],
                    values: vec![-1.0, 0.25, 1.0, f64::NAN],
                },
                icstudio_results::Signal {
                    name: "clk".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0],
                    values: vec![0.0, 0.0, 1.0, 1.0],
                },
            ],
        );
        icstudio_results::ResultStore::save(&results_root.join("run-1"), &small)
            .expect("save small run");
        // A run exercising the show bounds: 20 signals, 300 samples each.
        let many_signals: Vec<icstudio_results::Signal> = (0..20)
            .map(|index| {
                let axis: Vec<f64> = (0..300).map(|sample| sample as f64).collect();
                let values: Vec<f64> = axis.iter().map(|sample| sample * 2.0).collect();
                icstudio_results::Signal {
                    name: format!("s{index:02}"),
                    unit: "V".to_string(),
                    axis,
                    values,
                }
            })
            .collect();
        icstudio_results::ResultStore::save(
            &results_root.join("run-many"),
            &sample_result_set("run-many", many_signals),
        )
        .expect("save many run");

        // List returns the sorted run ids.
        let (status, out, err) = run_capture(&["results", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let runs: Vec<Option<&str>> = listed
            .get("runIds")
            .and_then(|value| value.as_array())
            .unwrap()
            .iter()
            .map(|value| value.as_str())
            .collect();
        assert_eq!(runs, [Some("run-1"), Some("run-many")]);

        // Show is bounded: at most 16 signals, at most 256 preview points.
        let (status, out, err) =
            run_capture(&["results", "show", "--path", &path, "--run", "run-many"]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        assert_eq!(
            shown
                .get("manifest")
                .and_then(|manifest| manifest.get("runId"))
                .and_then(|value| value.as_str()),
            Some("run-many")
        );
        assert_eq!(
            shown.get("signalCount").and_then(|value| value.as_i64()),
            Some(20)
        );
        assert!(matches!(
            shown.get("truncated"),
            Some(icstudio_platform::json::JsonValue::Bool(true))
        ));
        let shown_signals = shown
            .get("signals")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(shown_signals.len(), 16);
        for signal in shown_signals {
            let preview = signal
                .get("preview")
                .and_then(|value| value.as_array())
                .unwrap();
            assert_eq!(preview.len(), 256);
            assert_eq!(preview[0].as_array().unwrap()[0].as_f64(), Some(0.0));
            assert_eq!(preview[255].as_array().unwrap()[0].as_f64(), Some(299.0));
            assert_eq!(preview[255].as_array().unwrap()[1].as_f64(), Some(598.0));
        }

        // Show of the small run carries per-signal statistics.
        let (status, out, err) =
            run_capture(&["results", "show", "--path", &path, "--run", "run-1"]);
        assert_eq!(status, 0, "{err}");
        let shown = summary(&out);
        let clk = shown
            .get("signals")
            .and_then(|value| value.as_array())
            .unwrap()
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("clk"))
            .expect("clk signal")
            .clone();
        assert_eq!(clk.get("samples").and_then(|value| value.as_i64()), Some(4));
        assert_eq!(clk.get("min").and_then(|value| value.as_f64()), Some(0.0));
        assert_eq!(clk.get("max").and_then(|value| value.as_f64()), Some(1.0));

        // Export writes VCD under --project-root and reports its size; reading
        // it back reproduces the digitized waveform at the original times.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "run-1",
            "--output",
            "waves/out.vcd",
        ]);
        assert_eq!(status, 0, "{err}");
        let exported = summary(&out);
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some("waves/out.vcd")
        );
        assert_eq!(
            exported.get("signals").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            exported.get("samples").and_then(|value| value.as_i64()),
            Some(8)
        );
        let destination = root.join("waves").join("out.vcd");
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(std::fs::metadata(&destination).unwrap().len() as i64)
        );
        let imported = icstudio_results::read_vcd(
            &std::fs::read_to_string(&destination).expect("read exported VCD"),
        )
        .expect("import exported VCD");
        assert_eq!(value_at(&imported, "top.clk", 0.0), 0.0);
        assert_eq!(value_at(&imported, "top.clk", 10.0), 0.0);
        assert_eq!(value_at(&imported, "top.clk", 20.0), 1.0);
        assert_eq!(value_at(&imported, "top.clk", 30.0), 1.0);
        assert_eq!(value_at(&imported, "top.v(out)", 0.0), 0.0);
        assert_eq!(value_at(&imported, "top.v(out)", 10.0), 1.0);
        assert_eq!(value_at(&imported, "top.v(out)", 20.0), 1.0);
        assert!(value_at(&imported, "top.v(out)", 30.0).is_nan());

        // An explicit threshold changes the digitization.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "run-1",
            "--output",
            "waves/threshold.vcd",
            "--threshold",
            "0.75",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("signals")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        let thresholded = icstudio_results::read_vcd(
            &std::fs::read_to_string(root.join("waves").join("threshold.vcd"))
                .expect("read threshold VCD"),
        )
        .expect("import threshold VCD");
        assert_eq!(value_at(&thresholded, "top.v(out)", 10.0), 0.0);
        assert_eq!(value_at(&thresholded, "top.v(out)", 20.0), 1.0);

        // Unknown runs name the missing id and list what exists, for both
        // show and export, and export writes nothing.
        let (status, out, err) =
            run_capture(&["results", "show", "--path", &path, "--run", "missing"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown result run 'missing'"), "{err}");
        assert!(err.contains("run-1"), "{err}");

        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "missing",
            "--output",
            "waves/nope.vcd",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown result run 'missing'"), "{err}");
        assert!(!root.join("waves").join("nope.vcd").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_stats_reports_exact_per_signal_summaries() {
        let root = new_commands_project("resultsstats");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        let ramp: Vec<f64> = (1..=100).map(|value| value as f64).collect();
        let constant = vec![2.5; 5];
        let single = vec![7.0];
        // Inserted out of order on purpose: the output follows the
        // `ResultSet` (`BTreeMap`) signal order, not insertion order.
        let set = sample_result_set(
            "stats-run",
            vec![
                icstudio_results::Signal {
                    name: "c-single".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0],
                    values: single.clone(),
                },
                icstudio_results::Signal {
                    name: "b-const".to_string(),
                    unit: "V".to_string(),
                    axis: (0..5).map(|sample| sample as f64).collect(),
                    values: constant.clone(),
                },
                icstudio_results::Signal {
                    name: "a-ramp".to_string(),
                    unit: "V".to_string(),
                    axis: (0..100).map(|sample| sample as f64).collect(),
                    values: ramp.clone(),
                },
            ],
        );
        icstudio_results::ResultStore::save(&results_root.join("stats-run"), &set)
            .expect("save stats run");

        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", "stats-run"]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        assert_eq!(out.lines().count(), 1, "one JSON line: {out}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("runId").and_then(|value| value.as_str()),
            Some("stats-run")
        );
        let signals = parsed
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("signals");
        let names: Vec<Option<&str>> = signals
            .iter()
            .map(|signal| signal.get("name").and_then(|value| value.as_str()))
            .collect();
        assert_eq!(names, [Some("a-ramp"), Some("b-const"), Some("c-single")]);

        // Every field equals an independently computed `Summary`.
        for (signal, values) in signals.iter().zip([&ramp, &constant, &single]) {
            let expected = icstudio_experiment::Summary::from_measurements(values).unwrap();
            assert_eq!(
                signal.get("count").and_then(|value| value.as_i64()),
                Some(expected.count as i64),
                "{signal:?}"
            );
            for (field, actual) in [
                ("mean", expected.mean),
                ("stddev", expected.stddev),
                ("min", expected.min),
                ("max", expected.max),
                ("p05", expected.p05),
                ("p50", expected.p50),
                ("p95", expected.p95),
            ] {
                assert_eq!(
                    signal.get(field).and_then(|value| value.as_f64()),
                    Some(actual),
                    "{field} in {signal:?}"
                );
            }
        }

        // The ramp's known values, independent of the shared `Summary`:
        // mean 50.5, sample stddev sqrt(100 * 101 / 12), and nearest-rank
        // percentiles of 1..=100 are the 5th, 50th and 95th smallest.
        let ramp_signal = &signals[0];
        assert_eq!(
            ramp_signal.get("mean").and_then(|value| value.as_f64()),
            Some(50.5)
        );
        let stddev = ramp_signal
            .get("stddev")
            .and_then(|value| value.as_f64())
            .unwrap();
        assert!(
            (stddev - (100.0 * 101.0 / 12.0f64).sqrt()).abs() <= 1e-12,
            "ramp stddev {stddev}"
        );
        assert_eq!(
            ramp_signal.get("min").and_then(|value| value.as_f64()),
            Some(1.0)
        );
        assert_eq!(
            ramp_signal.get("max").and_then(|value| value.as_f64()),
            Some(100.0)
        );
        assert_eq!(
            ramp_signal.get("p05").and_then(|value| value.as_f64()),
            Some(5.0)
        );
        assert_eq!(
            ramp_signal.get("p50").and_then(|value| value.as_f64()),
            Some(50.0)
        );
        assert_eq!(
            ramp_signal.get("p95").and_then(|value| value.as_f64()),
            Some(95.0)
        );
        // A constant signal has zero stddev; a single sample is its own
        // mean, extrema and percentiles.
        assert_eq!(
            signals[1].get("stddev").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        assert_eq!(
            signals[2].get("count").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            signals[2].get("stddev").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        assert_eq!(
            signals[2].get("p50").and_then(|value| value.as_f64()),
            Some(7.0)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_stats_fails_whole_command_on_a_non_finite_sample() {
        let root = new_commands_project("resultsstatsnonfinite");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        let nan_run = sample_result_set(
            "stats-nan",
            vec![
                icstudio_results::Signal {
                    name: "a-good".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0],
                    values: vec![1.0, 2.0, 3.0],
                },
                icstudio_results::Signal {
                    name: "b-bad".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0],
                    values: vec![1.0, f64::NAN, 3.0],
                },
            ],
        );
        icstudio_results::ResultStore::save(&results_root.join("stats-nan"), &nan_run)
            .expect("save NaN run");
        let inf_run = sample_result_set(
            "stats-inf",
            vec![icstudio_results::Signal {
                name: "v(inf)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0],
                values: vec![1.0, f64::INFINITY],
            }],
        );
        icstudio_results::ResultStore::save(&results_root.join("stats-inf"), &inf_run)
            .expect("save infinite run");

        // Nothing is printed: the failure is whole-command, naming the
        // signal and its first non-finite index.
        for (run, name, index) in [("stats-nan", "b-bad", 1), ("stats-inf", "v(inf)", 1)] {
            let (status, out, err) =
                run_capture(&["results", "stats", "--path", &path, "--run", run]);
            assert_eq!(status, 1, "{run}");
            assert!(out.is_empty(), "{run}: {out}");
            assert!(
                err.contains(&format!(
                    "cannot compute stats for run '{run}': signal '{name}' has a non-finite sample at index {index}"
                )),
                "{err}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_stats_unknown_run_is_the_named_error() {
        let root = new_commands_project("resultsstatsunknown");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        icstudio_results::ResultStore::save(
            &results_root.join("stats-run"),
            &sample_result_set(
                "stats-run",
                vec![icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0],
                    values: vec![1.0],
                }],
            ),
        )
        .expect("save stats run");

        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", "missing"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown result run 'missing'"), "{err}");
        assert!(err.contains("stats-run"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_stats_caps_display_validates_every_signal_and_guards_overflow() {
        let root = new_commands_project("resultsstatscap");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        let single_signal = |index: usize| icstudio_results::Signal {
            name: format!("s{index:02}"),
            unit: "V".to_string(),
            axis: vec![0.0],
            values: vec![index as f64],
        };

        // 20 signals: display is capped at MAX_RESULT_SIGNALS (16), in
        // order, with exact counts for the shown signals.
        let many: Vec<icstudio_results::Signal> = (0..20).map(single_signal).collect();
        icstudio_results::ResultStore::save(
            &results_root.join("stats-many"),
            &sample_result_set("stats-many", many),
        )
        .expect("save many-signal run");
        let (status, out, err) =
            run_capture(&["results", "stats", "--path", &path, "--run", "stats-many"]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        let signals = parsed
            .get("signals")
            .and_then(|value| value.as_array())
            .expect("signals");
        assert_eq!(signals.len(), MAX_RESULT_SIGNALS);
        for (index, signal) in signals.iter().enumerate() {
            assert_eq!(
                signal.get("name").and_then(|value| value.as_str()),
                Some(format!("s{index:02}").as_str()),
                "{signal:?}"
            );
            assert_eq!(
                signal.get("count").and_then(|value| value.as_i64()),
                Some(1),
                "{signal:?}"
            );
            assert_eq!(
                signal.get("mean").and_then(|value| value.as_f64()),
                Some(index as f64),
                "{signal:?}"
            );
        }

        // A non-finite sample beyond the display cap still fails the
        // whole command (every signal is summarised before truncation).
        let mut hidden_bad: Vec<icstudio_results::Signal> = (0..19).map(single_signal).collect();
        hidden_bad.push(icstudio_results::Signal {
            name: "s19".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0, 1.0],
            values: vec![1.0, f64::NAN],
        });
        icstudio_results::ResultStore::save(
            &results_root.join("stats-hidden-bad"),
            &sample_result_set("stats-hidden-bad", hidden_bad),
        )
        .expect("save hidden-bad run");
        let (status, out, err) = run_capture(&[
            "results",
            "stats",
            "--path",
            &path,
            "--run",
            "stats-hidden-bad",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("signal 's19' has a non-finite sample at index 1"),
            "{err}"
        );

        // Finite samples whose mean overflows to infinity are a named
        // failure naming the signal, never an invalid JSON number.
        icstudio_results::ResultStore::save(
            &results_root.join("stats-overflow"),
            &sample_result_set(
                "stats-overflow",
                vec![icstudio_results::Signal {
                    name: "v(big)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0],
                    values: vec![f64::MAX, f64::MAX],
                }],
            ),
        )
        .expect("save overflow run");
        let (status, out, err) = run_capture(&[
            "results",
            "stats",
            "--path",
            &path,
            "--run",
            "stats-overflow",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("signal 'v(big)' produces a non-finite mean"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_export_fst_matches_thresholded_vcd_and_rejects_bad_invocations() {
        fn value_at(set: &icstudio_results::ResultSet, name: &str, time: f64) -> f64 {
            let signal = &set.signals()[name];
            let index = signal
                .axis
                .iter()
                .position(|candidate| *candidate == time)
                .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
            signal.values[index]
        }

        /// NaN-aware signal comparison (manifests differ by construction:
        /// `vcd-import` versus `fst-import`, so only signals are compared).
        fn assert_signals_equal(
            expected: &icstudio_results::ResultSet,
            actual: &icstudio_results::ResultSet,
        ) {
            assert_eq!(actual.signals().len(), expected.signals().len());
            for (name, expected_signal) in expected.signals() {
                let actual_signal = &actual.signals()[name];
                assert_eq!(actual_signal.unit, expected_signal.unit, "{name}");
                assert_eq!(actual_signal.axis, expected_signal.axis, "{name}");
                assert_eq!(
                    actual_signal.values.len(),
                    expected_signal.values.len(),
                    "{name}"
                );
                for (expected_value, actual_value) in
                    expected_signal.values.iter().zip(&actual_signal.values)
                {
                    assert!(
                        (expected_value.is_nan() && actual_value.is_nan())
                            || expected_value == actual_value,
                        "{name}: expected {expected_value}, got {actual_value}"
                    );
                }
            }
        }

        let root = new_commands_project("resultsexportfst");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        // A sine-ish analog run with known threshold crossings, plus a
        // clock carrying a NaN (unknown) sample.
        let sine = sample_result_set(
            "sine-run",
            vec![
                icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0],
                    values: vec![-1.0, -0.5, 0.25, 1.0, 0.5, -0.25],
                },
                icstudio_results::Signal {
                    name: "clk".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0],
                    values: vec![0.0, 0.0, 1.0, 1.0, 0.0, f64::NAN],
                },
            ],
        );
        icstudio_results::ResultStore::save(&results_root.join("sine-run"), &sine)
            .expect("save sine run");
        // A run whose fractional axis is outside the FST subset.
        let fractional = sample_result_set(
            "frac-run",
            vec![icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 0.5, 1.5],
                values: vec![-1.0, 0.5, 1.0],
            }],
        );
        icstudio_results::ResultStore::save(&results_root.join("frac-run"), &fractional)
            .expect("save fractional run");

        // The default export (no --format) is byte-identical to the
        // legacy VCD behaviour, summary line included.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/default.vcd",
        ]);
        assert_eq!(status, 0, "{err}");
        let default_destination = root.join("waves").join("default.vcd");
        let default_bytes = std::fs::read(&default_destination).expect("read default VCD export");
        assert!(
            summary(&out).get("format").is_none(),
            "default summary gains no format member: {out}"
        );
        assert_eq!(
            out.trim(),
            format!(
                "{{\"output\":\"waves/default.vcd\",\"signals\":2,\"samples\":12,\"bytes\":{}}}",
                default_bytes.len()
            )
        );

        // An explicit `--format vcd` writes the identical file bytes and
        // keeps the legacy summary shape (no format member).
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/explicit.vcd",
            "--format",
            "vcd",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(summary(&out).get("format").is_none(), "{out}");
        assert_eq!(
            std::fs::read(root.join("waves").join("explicit.vcd")).expect("read explicit VCD"),
            default_bytes
        );

        // FST at the per-signal midpoint threshold (no --threshold):
        // reading it back gives exactly the signals the VCD export of
        // the same run imports as.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/default.fst",
            "--format",
            "fst",
        ]);
        assert_eq!(status, 0, "{err}");
        let fst_destination = root.join("waves").join("default.fst");
        let fst_bytes = std::fs::read(&fst_destination).expect("read FST export");
        let exported = summary(&out);
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some("waves/default.fst")
        );
        assert_eq!(
            exported.get("format").and_then(|value| value.as_str()),
            Some("fst")
        );
        assert_eq!(
            exported.get("signals").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            exported.get("samples").and_then(|value| value.as_i64()),
            Some(12)
        );
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(fst_bytes.len() as i64)
        );
        let fst_set = icstudio_results::read_fst(&fst_bytes).expect("import FST export");
        let vcd_set = icstudio_results::read_vcd(
            std::str::from_utf8(&default_bytes).expect("default export is text"),
        )
        .expect("import VCD export");
        assert_signals_equal(&vcd_set, &fst_set);
        // Midpoint of v(out) is 0.0, so it digitizes high from t=20 on
        // until it falls at t=50; clk's NaN sample stays unknown.
        assert_eq!(value_at(&fst_set, "top.v(out)", 0.0), 0.0);
        assert_eq!(value_at(&fst_set, "top.v(out)", 10.0), 0.0);
        assert_eq!(value_at(&fst_set, "top.v(out)", 20.0), 1.0);
        assert_eq!(value_at(&fst_set, "top.v(out)", 30.0), 1.0);
        assert_eq!(value_at(&fst_set, "top.v(out)", 40.0), 1.0);
        assert_eq!(value_at(&fst_set, "top.v(out)", 50.0), 0.0);
        assert_eq!(value_at(&fst_set, "top.clk", 20.0), 1.0);
        assert!(value_at(&fst_set, "top.clk", 50.0).is_nan());

        // The same pairing at an explicit threshold digitizes both
        // formats identically (v(out) only crosses 0.75 at t=30).
        let (status, _, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/threshold.vcd",
            "--threshold",
            "0.75",
        ]);
        assert_eq!(status, 0, "{err}");
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/threshold.fst",
            "--threshold",
            "0.75",
            "--format",
            "fst",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out).get("format").and_then(|value| value.as_str()),
            Some("fst")
        );
        let thresholded_fst = icstudio_results::read_fst(
            &std::fs::read(root.join("waves").join("threshold.fst")).expect("read threshold FST"),
        )
        .expect("import threshold FST");
        let thresholded_vcd = icstudio_results::read_vcd(
            &std::fs::read_to_string(root.join("waves").join("threshold.vcd"))
                .expect("read threshold VCD"),
        )
        .expect("import threshold VCD");
        assert_signals_equal(&thresholded_vcd, &thresholded_fst);
        assert_eq!(value_at(&thresholded_fst, "top.v(out)", 20.0), 0.0);
        assert_eq!(value_at(&thresholded_fst, "top.v(out)", 30.0), 1.0);
        assert_eq!(value_at(&thresholded_fst, "top.v(out)", 40.0), 0.0);

        // An unknown format is a usage error listing `vcd|fst`, and
        // writes nothing.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "sine-run",
            "--output",
            "waves/bad.fst",
            "--format",
            "elf",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with(
                "icstudio: unknown results export format 'elf'; expected 'vcd|fst'\n\n"
            ),
            "{err}"
        );
        assert!(!root.join("waves").join("bad.fst").exists());

        // A missing --output is a usage error, also with --format fst.
        let (status, out, err) = run_capture(&[
            "results", "export", "--path", &path, "--run", "sine-run", "--format", "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: results export requires --output\n\n"),
            "{err}"
        );

        // A fractional axis is outside the FST subset: the writer's
        // error is named by run, and nothing is written (a pre-existing
        // destination is left untouched, proving serialization happens
        // before the output is opened).
        let frac_destination = root.join("waves").join("frac.fst");
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "frac-run",
            "--output",
            "waves/frac.fst",
            "--format",
            "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot export run 'frac-run' as fst:"),
            "{err}"
        );
        assert!(err.contains("fractional"), "{err}");
        assert!(!frac_destination.exists());
        std::fs::write(&frac_destination, b"sentinel").expect("write sentinel");
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "frac-run",
            "--output",
            "waves/frac.fst",
            "--format",
            "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot export run 'frac-run' as fst:"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(&frac_destination).expect("read sentinel back"),
            b"sentinel"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_export_fst_analog_writes_stored_values_directly_and_rejects_bad_invocations() {
        let root = new_commands_project("resultsexportfstanalog");
        let path = root.to_string_lossy().to_string();
        let results_root = root.join(".icstudio").join("results");
        // A stored analog run on an integer axis: a real-classified
        // signal with fractional/negative values, a scalar signal
        // carrying a NaN (unknown) sample, and a vector-classified
        // integer signal.
        let analog = sample_result_set(
            "analog-run",
            vec![
                icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0],
                    values: vec![-1.0, -0.5, 0.25, 1.0, 0.5, -0.25],
                },
                icstudio_results::Signal {
                    name: "clk".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0],
                    values: vec![0.0, 0.0, 1.0, 1.0, 0.0, f64::NAN],
                },
                icstudio_results::Signal {
                    name: "bus".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0, 50.0],
                    values: vec![0.0, 2.0, 15.0, 3.0, 0.0, 7.0],
                },
            ],
        );
        icstudio_results::ResultStore::save(&results_root.join("analog-run"), &analog)
            .expect("save analog run");
        // A run whose fractional axis is outside the FST subset, exactly
        // as in the threshold-digital FST test.
        let fractional = sample_result_set(
            "frac-run",
            vec![icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 0.5, 1.5],
                values: vec![-1.0, 0.5, 1.0],
            }],
        );
        icstudio_results::ResultStore::save(&results_root.join("frac-run"), &fractional)
            .expect("save fractional run");

        // `--format fst --analog` writes the stored values directly: the
        // summary reports `fst-analog` and reading the file back is
        // bit-equal to the stored signals (stored names, axis, and
        // values; NaN compared by kind, as the reader produces its
        // canonical NaN for the scalar `x` code).
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "analog-run",
            "--output",
            "waves/analog.fst",
            "--format",
            "fst",
            "--analog",
        ]);
        assert_eq!(status, 0, "{err}");
        let analog_destination = root.join("waves").join("analog.fst");
        let analog_bytes = std::fs::read(&analog_destination).expect("read analog FST export");
        let exported = summary(&out);
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some("waves/analog.fst")
        );
        assert_eq!(
            exported.get("format").and_then(|value| value.as_str()),
            Some("fst-analog")
        );
        assert_eq!(
            exported.get("signals").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            exported.get("samples").and_then(|value| value.as_i64()),
            Some(18)
        );
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(analog_bytes.len() as i64)
        );
        let decoded = icstudio_results::read_fst(&analog_bytes).expect("import analog FST export");
        assert_eq!(
            decoded.signals().keys().collect::<Vec<_>>(),
            analog.signals().keys().collect::<Vec<_>>(),
            "stored signal names survive verbatim (no VCD `top.` prefix)"
        );
        for (name, expected) in analog.signals() {
            let actual = &decoded.signals()[name];
            assert_eq!(actual.axis, expected.axis, "axis of {name}");
            assert_eq!(actual.values.len(), expected.values.len(), "{name}");
            for (index, (actual_value, expected_value)) in
                actual.values.iter().zip(&expected.values).enumerate()
            {
                if expected_value.is_nan() {
                    assert!(
                        actual_value.is_nan(),
                        "{name} at index {index}: expected NaN, got {actual_value}"
                    );
                } else {
                    assert_eq!(
                        actual_value.to_bits(),
                        expected_value.to_bits(),
                        "{name} at index {index}: expected {expected_value}, got {actual_value}"
                    );
                }
            }
        }
        // Spot-check that nothing was digitized: the fractional/negative
        // samples and the vector value survive exactly.
        assert_eq!(
            decoded.signals()["v(out)"].values[1].to_bits(),
            (-0.5f64).to_bits()
        );
        assert_eq!(
            decoded.signals()["v(out)"].values[5].to_bits(),
            (-0.25f64).to_bits()
        );
        assert_eq!(
            decoded.signals()["bus"].values[2].to_bits(),
            15.0f64.to_bits()
        );

        // A fractional axis is outside the FST subset on the analog route
        // too: the writer's error is named by run (the same `as fst`
        // prefix as the digital route), and nothing is written (a
        // pre-existing destination is left untouched, proving
        // serialization happens before the output is opened).
        let frac_destination = root.join("waves").join("frac-analog.fst");
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "frac-run",
            "--output",
            "waves/frac-analog.fst",
            "--format",
            "fst",
            "--analog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot export run 'frac-run' as fst:"),
            "{err}"
        );
        assert!(err.contains("fractional"), "{err}");
        assert!(!frac_destination.exists());
        std::fs::write(&frac_destination, b"sentinel").expect("write sentinel");
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "frac-run",
            "--output",
            "waves/frac-analog.fst",
            "--format",
            "fst",
            "--analog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot export run 'frac-run' as fst:"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(&frac_destination).expect("read sentinel back"),
            b"sentinel"
        );

        // `--analog` without `--format fst` — the default (`vcd`) and an
        // explicit `--format vcd` alike — is a usage error requiring
        // `--format fst`, and writes nothing.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "analog-run",
            "--output",
            "waves/analog-default.fst",
            "--analog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: results export --analog requires --format fst\n\n"),
            "{err}"
        );
        assert!(!root.join("waves").join("analog-default.fst").exists());

        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "analog-run",
            "--output",
            "waves/analog-vcd.vcd",
            "--format",
            "vcd",
            "--analog",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: results export --analog requires --format fst\n\n"),
            "{err}"
        );
        assert!(!root.join("waves").join("analog-vcd.vcd").exists());

        // `--analog` combined with `--threshold` is a usage error naming
        // the combination, and writes nothing.
        let (status, out, err) = run_capture(&[
            "--project-root",
            &path,
            "results",
            "export",
            "--path",
            &path,
            "--run",
            "analog-run",
            "--output",
            "waves/analog-threshold.fst",
            "--format",
            "fst",
            "--analog",
            "--threshold",
            "0.5",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with(
                "icstudio: results export --threshold cannot be combined with --analog; \
                 analog export writes stored values directly with no threshold digitization\n\n"
            ),
            "{err}"
        );
        assert!(err.contains("--threshold"), "{err}");
        assert!(err.contains("--analog"), "{err}");
        assert!(!root.join("waves").join("analog-threshold.fst").exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn results_import_stores_vcd_refuses_clobber_and_rejects_bad_inputs() {
        fn value_at(set: &icstudio_results::ResultSet, name: &str, time: f64) -> f64 {
            let signal = &set.signals()[name];
            let index = signal
                .axis
                .iter()
                .position(|candidate| *candidate == time)
                .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
            signal.values[index]
        }

        let root = new_commands_project("resultsimport");
        let path = root.to_string_lossy().to_string();
        let destination = icstudio_spice::results_root(&root).join("vcd-import");

        // A missing input names the path as given and stores nothing.
        let (status, out, err) = run_capture(&[
            "results",
            "import",
            "--path",
            &path,
            "--input",
            "missing.vcd",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read VCD 'missing.vcd':"), "{err}");
        assert!(!destination.exists());

        // A malformed VCD is named as invalid and stores nothing.
        let malformed = write_text_file(&root, "bad.vcd", "$var wire 1 ! clk $end\n#0\n1!\n");
        let (status, out, err) =
            run_capture(&["results", "import", "--path", &path, "--input", &malformed]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid VCD '{malformed}':")),
            "{err}"
        );
        assert!(!destination.exists());

        // Missing --input is a usage error in the usual style.
        let (status, out, err) = run_capture(&["results", "import", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: results import requires --input\n\n"),
            "{err}"
        );
        assert!(!destination.exists());

        // An unknown results subcommand still errors.
        let (status, out, err) = run_capture(&["results", "frobnicate", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("unknown results command 'frobnicate'"),
            "{err}"
        );
        assert!(!destination.exists());

        // A small VCD imports successfully and prints the same bounded
        // summary shape as `results show`.
        let text = "\
$timescale 1ns $end
$scope module top $end
$var wire 1 ! clk $end
$var wire 1 \" data $end
$upscope $end
$enddefinitions $end
#0
0!
0\"
#10
1!
1\"
#20
0!
";
        let input = write_text_file(&root, "wave.vcd", text);
        let (status, out, err) =
            run_capture(&["results", "import", "--path", &path, "--input", &input]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let shown = summary(&out);
        assert_eq!(
            shown
                .get("manifest")
                .and_then(|manifest| manifest.get("runId"))
                .and_then(|value| value.as_str()),
            Some("vcd-import")
        );
        assert_eq!(
            shown.get("signalCount").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert!(matches!(
            shown.get("truncated"),
            Some(icstudio_platform::json::JsonValue::Bool(false))
        ));
        let signals = shown
            .get("signals")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(signals.len(), 2);
        let clk = signals
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("top.clk"))
            .expect("clk signal");
        assert_eq!(clk.get("samples").and_then(|value| value.as_i64()), Some(3));
        assert_eq!(clk.get("min").and_then(|value| value.as_f64()), Some(0.0));
        assert_eq!(clk.get("max").and_then(|value| value.as_f64()), Some(1.0));

        // The stored run reopens with identical signals and values,
        // including at the known #10 transition.
        let expected = icstudio_results::read_vcd(text).expect("parse fixture VCD");
        let stored =
            icstudio_results::ResultStore::open(&destination).expect("reopen imported run");
        assert_eq!(stored, expected);
        assert_eq!(stored.manifest().run_id, "vcd-import");
        assert_eq!(stored.signals().len(), 2);
        assert_eq!(value_at(&stored, "top.clk", 0.0), 0.0);
        assert_eq!(value_at(&stored, "top.clk", 10.0), 1.0);
        assert_eq!(value_at(&stored, "top.clk", 20.0), 0.0);
        assert_eq!(value_at(&stored, "top.data", 10.0), 1.0);
        assert_eq!(value_at(&stored, "top.data", 20.0), 1.0);
        assert_eq!(stored.signals()["top.clk"].unit, "logic");

        // `results show` agrees with the import summary for the stored run.
        let (status, show_out, err) =
            run_capture(&["results", "show", "--path", &path, "--run", "vcd-import"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, out);

        // A second import of the same file fails by name and leaves the
        // stored run byte-for-byte unchanged.
        let manifest_before =
            std::fs::read_to_string(destination.join(icstudio_results::ResultStore::MANIFEST))
                .expect("read stored manifest");
        let (status, out, err) =
            run_capture(&["results", "import", "--path", &path, "--input", &input]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("result run 'vcd-import' already exists"),
            "{err}"
        );
        let manifest_after =
            std::fs::read_to_string(destination.join(icstudio_results::ResultStore::MANIFEST))
                .expect("read stored manifest after refused import");
        assert_eq!(manifest_after, manifest_before);
        let reopened =
            icstudio_results::ResultStore::open(&destination).expect("reopen after refusal");
        assert_eq!(reopened, expected);
        assert_eq!(value_at(&reopened, "top.clk", 10.0), 1.0);
        let _ = std::fs::remove_dir_all(root);
    }

    // Minimal valid FST stream (497 bytes) produced by the test-builder
    // logic in `icstudio-results` (`vcd.rs` test helpers: big-endian block
    // framing, a 321-byte header with timescale -9, a raw geometry block
    // `[1]`, a zlib hierarchy block for scope `top` / wire var `clk`
    // (length 1), and one `FST_BL_VCDATA_DYN_ALIAS2` block whose bits
    // array is `0` at time 0 and whose single scalar wave changes `clk`
    // to `1` at time 5). `icstudio-cli` has no FST writer and does not
    // depend on `flate2`, so the builder's output bytes are embedded
    // here as an escaped byte-string literal instead of being rebuilt
    // in-test. Decoding it with `icstudio_results::read_fst` yields one
    // signal, `top.clk`, on axis `[0, 5]` with values `[0, 1]`.
    const FST_FIXTURE: &[u8] = b"\
        \x00\x00\x00\x00\x00\x00\x00\x01\x49\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x05\x40\x05\xbf\x0a\x8b\x14\x57\
        \x69\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x00\x00\x00\x00\x01\xf7\x74\x65\x73\x74\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x00\x00\x00\x00\x00\
        \x00\x00\x63\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x00\x00\x05\x00\x00\x00\x00\x00\x00\x00\x02\x01\x09\x01\x78\x9c\
        \x33\x00\x00\x00\x31\x00\x31\x01\x5a\x01\x78\x9c\x63\x03\x00\x00\
        \x07\x00\x07\x03\x00\x00\x00\x00\x00\x00\x00\x01\x78\x9c\x63\x60\
        \x05\x00\x00\x07\x00\x06\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\
        \x00\x00\x00\x00\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x02\x03\x00\
        \x00\x00\x00\x00\x00\x00\x19\x00\x00\x00\x00\x00\x00\x00\x01\x00\
        \x00\x00\x00\x00\x00\x00\x01\x01\x04\x00\x00\x00\x00\x00\x00\x00\
        \x28\x00\x00\x00\x00\x00\x00\x00\x10\x78\x9c\xfb\xc7\x50\x92\x5f\
        \xc0\xc0\x20\xc0\x90\x9c\x93\xcd\xc0\xc8\xf0\x1f\x00\x2a\x11\x04\
        \x9c";

    #[test]
    fn results_import_fst_stores_refuses_clobber_and_rejects_bad_inputs() {
        fn value_at(set: &icstudio_results::ResultSet, name: &str, time: f64) -> f64 {
            let signal = &set.signals()[name];
            let index = signal
                .axis
                .iter()
                .position(|candidate| *candidate == time)
                .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
            signal.values[index]
        }

        let root = new_commands_project("resultsfstimport");
        let path = root.to_string_lossy().to_string();
        let destination = icstudio_spice::results_root(&root).join("fst-import");

        // A missing input names the path as given and stores nothing.
        let (status, out, err) = run_capture(&[
            "results",
            "import",
            "--path",
            &path,
            "--input",
            "missing.fst",
            "--format",
            "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read FST 'missing.fst':"), "{err}");
        assert!(!destination.exists());

        // Malformed FST bytes are named as invalid and store nothing.
        let malformed_file = root.join("bad.fst");
        std::fs::write(&malformed_file, b"not an fst file").expect("write malformed fixture");
        let malformed = malformed_file.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "results", "import", "--path", &path, "--input", &malformed, "--format", "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid FST '{malformed}':")),
            "{err}"
        );
        assert!(!destination.exists());

        // An unknown format is a usage error listing `vcd|fst`, and
        // stores nothing (it is rejected before the input is read).
        let (status, out, err) = run_capture(&[
            "results",
            "import",
            "--path",
            &path,
            "--input",
            "missing.fst",
            "--format",
            "elf",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with(
                "icstudio: unknown results import format 'elf'; expected 'vcd|fst'\n\n"
            ),
            "{err}"
        );
        assert!(!destination.exists());

        // The embedded fixture imports successfully, prints the same
        // bounded summary shape as `results show`, and stores at the
        // FST manifest run id.
        let input_file = root.join("wave.fst");
        std::fs::write(&input_file, FST_FIXTURE).expect("write FST fixture");
        let input = input_file.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "results", "import", "--path", &path, "--input", &input, "--format", "fst",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty());
        let shown = summary(&out);
        assert_eq!(
            shown
                .get("manifest")
                .and_then(|manifest| manifest.get("runId"))
                .and_then(|value| value.as_str()),
            Some("fst-import")
        );
        assert_eq!(
            shown
                .get("manifest")
                .and_then(|manifest| manifest.get("solver"))
                .and_then(|value| value.as_str()),
            Some("fst")
        );
        assert_eq!(
            shown.get("signalCount").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert!(matches!(
            shown.get("truncated"),
            Some(icstudio_platform::json::JsonValue::Bool(false))
        ));
        let signals = shown
            .get("signals")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(signals.len(), 1);
        let clk = signals
            .iter()
            .find(|signal| signal.get("name").and_then(|value| value.as_str()) == Some("top.clk"))
            .expect("clk signal");
        assert_eq!(clk.get("samples").and_then(|value| value.as_i64()), Some(2));
        assert_eq!(clk.get("min").and_then(|value| value.as_f64()), Some(0.0));
        assert_eq!(clk.get("max").and_then(|value| value.as_f64()), Some(1.0));
        assert_eq!(clk.get("first").and_then(|value| value.as_f64()), Some(0.0));
        assert_eq!(clk.get("last").and_then(|value| value.as_f64()), Some(1.0));
        let preview = clk
            .get("preview")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(preview.len(), 2);
        assert_eq!(preview[0].as_array().unwrap()[0].as_f64(), Some(0.0));
        assert_eq!(preview[0].as_array().unwrap()[1].as_f64(), Some(0.0));
        assert_eq!(preview[1].as_array().unwrap()[0].as_f64(), Some(5.0));
        assert_eq!(preview[1].as_array().unwrap()[1].as_f64(), Some(1.0));

        // The stored run reopens with identical signals and values.
        let expected = icstudio_results::read_fst(FST_FIXTURE).expect("parse fixture FST");
        let stored =
            icstudio_results::ResultStore::open(&destination).expect("reopen imported run");
        assert_eq!(stored, expected);
        assert_eq!(stored.manifest().run_id, "fst-import");
        assert_eq!(stored.signals().len(), 1);
        assert_eq!(stored.signals()["top.clk"].axis, vec![0.0, 5.0]);
        assert_eq!(value_at(&stored, "top.clk", 0.0), 0.0);
        assert_eq!(value_at(&stored, "top.clk", 5.0), 1.0);
        assert_eq!(stored.signals()["top.clk"].unit, "logic");

        // `results show` agrees with the import summary for the stored run.
        let (status, show_out, err) =
            run_capture(&["results", "show", "--path", &path, "--run", "fst-import"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, out);

        // A second import of the same file fails by name and leaves the
        // stored run byte-for-byte unchanged.
        let manifest_before =
            std::fs::read_to_string(destination.join(icstudio_results::ResultStore::MANIFEST))
                .expect("read stored manifest");
        let (status, out, err) = run_capture(&[
            "results", "import", "--path", &path, "--input", &input, "--format", "fst",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("result run 'fst-import' already exists"),
            "{err}"
        );
        let manifest_after =
            std::fs::read_to_string(destination.join(icstudio_results::ResultStore::MANIFEST))
                .expect("read stored manifest after refused import");
        assert_eq!(manifest_after, manifest_before);
        let reopened =
            icstudio_results::ResultStore::open(&destination).expect("reopen after refusal");
        assert_eq!(reopened, expected);
        assert_eq!(value_at(&reopened, "top.clk", 5.0), 1.0);
        let _ = std::fs::remove_dir_all(root);
    }

    /// One rectangle shape for the signoff fixtures.
    fn signoff_shape(
        layer: u16,
        datatype: u16,
        min_x: i64,
        min_y: i64,
        max_x: i64,
        max_y: i64,
    ) -> icstudio_project::LayoutShape {
        use icstudio_project::{Geometry, LayoutShape, Rect};

        LayoutShape {
            layer,
            datatype,
            geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
        }
    }

    fn signoff_layout(
        name: &str,
        dbu_in_meters: f64,
        shapes: Vec<icstudio_project::LayoutShape>,
    ) -> icstudio_project::Layout {
        use icstudio_project::LayoutCell;

        let mut cells = std::collections::BTreeMap::new();
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                name: "TOP".to_string(),
                shapes,
                instances: Vec::new(),
            },
        );
        icstudio_project::Layout {
            name: name.to_string(),
            dbu_in_meters,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn write_text_file(root: &Path, name: &str, text: &str) -> String {
        let file = root.join(name);
        std::fs::write(&file, text).expect("write fixture file");
        file.to_string_lossy().to_string()
    }

    #[test]
    fn drc_run_summarizes_violations_and_persists_the_full_report() {
        let root = new_commands_project("drcdemo");
        let path = root.to_string_lossy().to_string();
        let layout = signoff_layout(
            "drc_demo",
            1e-9,
            vec![
                signoff_shape(1, 0, 0, 0, 5, 100),
                signoff_shape(1, 0, 100, 0, 110, 100),
                signoff_shape(1, 0, 115, 0, 125, 100),
                signoff_shape(2, 0, 0, 200, 100, 300),
                signoff_shape(3, 0, 5, 210, 90, 290),
            ],
        );
        icstudio_project::LayoutStore::save(&root, &layout).expect("save layout");
        let deck = write_text_file(
            &root,
            "drc.deck",
            "ICSTUDIO_DRC\t1\n\
             layer\tM1\t1\t0\nlayer\tM2\t2\t0\nlayer\tM3\t3\t0\n\
             rule\tM1.WIDTH\tmin_width\tM1\t10\n\
             rule\tM1.SPACE\tmin_spacing\tM1\tM1\t20\n\
             rule\tM2.ENCLOSE\tenclosure\tM2\tM3\t10\n",
        );

        let (status, out, err) = run_capture(&[
            "drc", "run", "--path", &path, "--layout", "drc_demo", "--rules", &deck,
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("layout").and_then(|value| value.as_str()),
            Some("drc_demo")
        );
        assert_eq!(
            parsed.get("checkedRules").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            parsed.get("checkedShapes").and_then(|value| value.as_i64()),
            Some(5)
        );
        assert_eq!(
            parsed
                .get("violationCount")
                .and_then(|value| value.as_i64()),
            Some(3)
        );
        let by_rule = parsed.get("byRule").expect("byRule");
        assert_eq!(
            by_rule.get("M1.WIDTH").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            by_rule.get("M1.SPACE").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            by_rule.get("M2.ENCLOSE").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            parsed
                .get("violations")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            3
        );
        assert!(parsed.get("persistedRun").is_none());
        assert!(!root.join(".icstudio/drc").exists());

        let arguments = [
            "drc",
            "run",
            "--path",
            &path,
            "--layout",
            "drc_demo",
            "--rules",
            &deck,
            "--persist",
        ];
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        let persisted = summary(&out);
        let run = persisted
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run")
            .to_string();
        assert!(run.starts_with("drc_demo-drc-"), "{run}");
        assert_eq!(run.len(), "drc_demo-drc-".len() + 8, "{run}");
        let report_path = root.join(".icstudio/drc").join(&run).join("report.json");
        let full = summary(&std::fs::read_to_string(&report_path).expect("persisted report"));
        assert_eq!(
            full.get("violations")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            full.get("checkedRules").and_then(|value| value.as_i64()),
            Some(3)
        );
        // The run id is deterministic.
        let (status, again, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&again)
                .get("persistedRun")
                .and_then(|value| value.as_str()),
            Some(run.as_str())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn drc_run_rejects_missing_and_malformed_inputs() {
        let root = new_commands_project("drcerr");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");
        let deck = write_text_file(
            &root,
            "ok.deck",
            "ICSTUDIO_DRC\t1\nlayer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n",
        );

        // Missing --layout is a usage error naming the option.
        let (status, out, err) = run_capture(&["drc", "run", "--path", &path, "--rules", &deck]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--layout"), "{err}");

        // A missing rules file names the file as given.
        let (status, out, err) = run_capture(&[
            "drc",
            "run",
            "--path",
            &path,
            "--layout",
            "alpha",
            "--rules",
            "missing.deck",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read rules 'missing.deck'"), "{err}");

        // A malformed deck names the file and the deck line.
        let bad = write_text_file(
            &root,
            "bad.deck",
            "ICSTUDIO_DRC\t1\nrule\tR\tmin_width\tM9\t10\n",
        );
        let (status, out, err) = run_capture(&[
            "drc", "run", "--path", &path, "--layout", "alpha", "--rules", &bad,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains(&format!("invalid rules '{bad}'")), "{err}");
        assert!(err.contains("line 2"), "{err}");
        assert!(err.contains("M9"), "{err}");

        // An unknown layout lists what exists.
        let (status, out, err) = run_capture(&[
            "drc", "run", "--path", &path, "--layout", "missing", "--rules", &deck,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout 'missing'"), "{err}");
        assert!(err.contains("alpha"), "{err}");
        assert!(!root.join(".icstudio/drc").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Inverter layout/schematic fixture mirroring the MCP LVS tests.
    fn lvs_inverter_project(label: &str) -> PathBuf {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        const METAL: u16 = 10;
        const VIA: u16 = 11;
        const POLY: u16 = 12;
        const DIFF: u16 = 13;
        const LABEL_IN: u16 = 14;
        const LABEL_OUT: u16 = 15;
        const LABEL_VDD: u16 = 16;
        const LABEL_VSS: u16 = 17;

        let root = new_commands_project(label);
        let shapes = vec![
            signoff_shape(POLY, 0, 50, -20, 60, 330),
            signoff_shape(DIFF, 0, 0, 0, 120, 100),
            signoff_shape(DIFF, 0, 0, 200, 120, 300),
            signoff_shape(VIA, 0, 10, 10, 20, 20),
            signoff_shape(VIA, 0, 100, 10, 110, 20),
            signoff_shape(VIA, 0, 10, 210, 20, 220),
            signoff_shape(VIA, 0, 100, 210, 110, 220),
            signoff_shape(VIA, 0, 50, 310, 60, 320),
            signoff_shape(METAL, 0, 0, 0, 20, 220),
            signoff_shape(METAL, 0, 95, 0, 115, 30),
            signoff_shape(METAL, 0, 95, 200, 115, 230),
            signoff_shape(METAL, 0, 45, 305, 65, 330),
            signoff_shape(LABEL_OUT, 0, 5, 150, 15, 160),
            signoff_shape(LABEL_VSS, 0, 100, 5, 110, 15),
            signoff_shape(LABEL_VDD, 0, 100, 205, 110, 215),
            signoff_shape(LABEL_IN, 0, 50, 310, 60, 320),
        ];
        icstudio_project::LayoutStore::save(&root, &signoff_layout("inv_layout", 1e-9, shapes))
            .expect("save layout");
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let inverter = Schematic::new("inv")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_port("vss")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MP",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "MN",
                    DeviceKind::Mosfet,
                    nets(&["out", "in", "vss", "vss"]),
                    "nmos",
                )
                .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &inverter).expect("save schematic");
        root
    }

    const LVS_DECK: &str = "ICSTUDIO_LVS\t1\n\
        conductor\tMETAL\t10\t0\ncontact\tVIA\t11\t0\n\
        gate\tPOLY\t12\t0\ndiff\tDIFF\t13\t0\n\
        label\tin\t14\t0\nlabel\tout\t15\t0\n\
        label\tvdd\t16\t0\nlabel\tvss\t17\t0\n";

    #[test]
    fn lvs_run_matches_the_inverter_and_persists_the_full_report() {
        let root = lvs_inverter_project("lvsdemo");
        let path = root.to_string_lossy().to_string();
        let deck = write_text_file(&root, "lvs.deck", LVS_DECK);
        let arguments = [
            "lvs",
            "run",
            "--path",
            &path,
            "--layout",
            "inv_layout",
            "--schematic",
            "inv",
            "--rules",
            &deck,
        ];
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("layout").and_then(|value| value.as_str()),
            Some("inv_layout")
        );
        assert_eq!(
            parsed.get("schematic").and_then(|value| value.as_str()),
            Some("inv")
        );
        assert_eq!(
            parsed.get("matched"),
            Some(&icstudio_platform::json::JsonValue::Bool(true))
        );
        assert_eq!(
            parsed
                .get("extractedDevices")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            parsed
                .get("matchedDevices")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            parsed.get("mismatchCount").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert!(parsed.get("persistedRun").is_none());
        assert!(!root.join(".icstudio/lvs").exists());

        let mut persist_args: Vec<&str> = arguments.to_vec();
        persist_args.push("--persist");
        let (status, out, err) = run_capture(&persist_args);
        assert_eq!(status, 0, "{err}");
        let persisted = summary(&out);
        let run = persisted
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run")
            .to_string();
        assert!(run.starts_with("inv_layout-inv-lvs-"), "{run}");
        let report_path = root.join(".icstudio/lvs").join(&run).join("report.json");
        let full = summary(&std::fs::read_to_string(&report_path).expect("persisted report"));
        assert_eq!(
            full.get("matched"),
            Some(&icstudio_platform::json::JsonValue::Bool(true))
        );
        assert_eq!(
            full.get("expectedDevices").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert!(full.get("netCorrespondence").is_some());
        let (status, again, err) = run_capture(&persist_args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&again)
                .get("persistedRun")
                .and_then(|value| value.as_str()),
            Some(run.as_str())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lvs_run_rejects_missing_and_malformed_inputs() {
        let root = lvs_inverter_project("lvserr");
        let path = root.to_string_lossy().to_string();
        let deck = write_text_file(&root, "lvs.deck", LVS_DECK);

        // Missing --schematic is a usage error naming the option.
        let (status, out, err) = run_capture(&[
            "lvs",
            "run",
            "--path",
            &path,
            "--layout",
            "inv_layout",
            "--rules",
            &deck,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--schematic"), "{err}");

        // A missing rules file names the file as given.
        let (status, out, err) = run_capture(&[
            "lvs",
            "run",
            "--path",
            &path,
            "--layout",
            "inv_layout",
            "--schematic",
            "inv",
            "--rules",
            "missing.deck",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read rules 'missing.deck'"), "{err}");

        // A malformed deck names the file and the deck line.
        let bad = write_text_file(&root, "bad.deck", "ICSTUDIO_LVS\t1\nbogus\tM1\t1\t0\n");
        let (status, out, err) = run_capture(&[
            "lvs",
            "run",
            "--path",
            &path,
            "--layout",
            "inv_layout",
            "--schematic",
            "inv",
            "--rules",
            &bad,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains(&format!("invalid rules '{bad}'")), "{err}");
        assert!(err.contains("line 2"), "{err}");
        assert!(err.contains("bogus"), "{err}");

        // Unknown layout and schematic list what exists.
        for (layout, schematic, missing, known) in [
            ("missing", "inv", "unknown layout 'missing'", "inv_layout"),
            (
                "inv_layout",
                "missing",
                "unknown schematic 'missing'",
                "inv",
            ),
        ] {
            let (status, out, err) = run_capture(&[
                "lvs",
                "run",
                "--path",
                &path,
                "--layout",
                layout,
                "--schematic",
                schematic,
                "--rules",
                &deck,
            ]);
            assert_eq!(status, 1);
            assert!(out.is_empty());
            assert!(err.contains(missing), "{err}");
            assert!(err.contains(known), "{err}");
        }
        assert!(!root.join(".icstudio/lvs").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pex_run_extracts_persists_and_back_annotates() {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        let root = new_commands_project("pexdemo");
        let path = root.to_string_lossy().to_string();
        let wire = signoff_layout(
            "wire_demo",
            1e-6,
            vec![
                signoff_shape(1, 0, 0, 0, 10, 1),
                signoff_shape(5, 0, 0, 0, 1, 1),
            ],
        );
        icstudio_project::LayoutStore::save(&root, &wire).expect("save layout");
        let schematic = Schematic::new("wire")
            .unwrap()
            .with_port("A")
            .unwrap()
            .with_port("B")
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "R1",
                    DeviceKind::Resistor,
                    vec!["A".to_string(), "B".to_string()],
                    "1k",
                )
                .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &schematic).expect("save schematic");
        let deck = write_text_file(
            &root,
            "pex.deck",
            "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t0.1\t1\nlabel\tA\t5\t0\n",
        );

        // Without persist: the bounded MCP summary only, nothing on disk.
        let (status, out, err) = run_capture(&[
            "pex",
            "run",
            "--path",
            &path,
            "--layout",
            "wire_demo",
            "--rules",
            &deck,
        ]);
        assert_eq!(status, 0, "{err}");
        let parsed = summary(&out);
        assert_eq!(
            parsed.get("layout").and_then(|value| value.as_str()),
            Some("wire_demo")
        );
        assert_eq!(parsed.get("nets").and_then(|value| value.as_i64()), Some(1));
        assert_eq!(
            parsed
                .get("totalResistance")
                .and_then(|value| value.as_f64()),
            Some(1.0)
        );
        assert_eq!(
            parsed
                .get("totalGroundCapacitance")
                .and_then(|value| value.as_f64()),
            Some(10.0)
        );
        assert_eq!(
            parsed.get("totalCoupling").and_then(|value| value.as_f64()),
            Some(0.0)
        );
        assert!(parsed.get("persistedRun").is_none());
        assert!(!root.join(".icstudio/pex").exists());

        // With a schematic and persist: full report plus back-annotated SPICE.
        let arguments = [
            "pex",
            "run",
            "--path",
            &path,
            "--layout",
            "wire_demo",
            "--rules",
            &deck,
            "--schematic",
            "wire",
            "--persist",
        ];
        let (status, out, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        let persisted = summary(&out);
        let run = persisted
            .get("persistedRun")
            .and_then(|value| value.as_str())
            .expect("persisted run")
            .to_string();
        assert_eq!(run.len(), 16, "{run}");
        assert!(run.bytes().all(|byte| byte.is_ascii_hexdigit()), "{run}");
        let directory = root.join(".icstudio/pex").join(&run);
        let full =
            summary(&std::fs::read_to_string(directory.join("report.json")).expect("report"));
        assert_eq!(full.get("nets").and_then(|value| value.as_i64()), Some(1));
        let full_net = &full.get("perNet").unwrap().as_array().unwrap()[0];
        assert!(full_net.get("coupling").is_some());
        assert_eq!(
            full_net.get("shapes").and_then(|value| value.as_i64()),
            Some(1)
        );
        let annotated_path = persisted
            .get("backannotatedNetlist")
            .and_then(|value| value.as_str())
            .expect("backtannotated netlist path")
            .to_string();
        assert_eq!(
            annotated_path,
            format!(".icstudio/pex/{run}/backannotated.spice")
        );
        let text = std::fs::read_to_string(directory.join("backannotated.spice"))
            .expect("back-annotated netlist");
        assert!(text.contains(".subckt wire A B"), "{text}");
        assert!(text.contains("R1 A#par B 1k"), "{text}");
        assert!(text.contains("Rpar_A A A#par 1"), "{text}");
        assert!(text.contains("Cgnd_A A#par 0 10"), "{text}");

        // The run id is deterministic for the same inputs.
        let (status, again, err) = run_capture(&arguments);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&again)
                .get("persistedRun")
                .and_then(|value| value.as_str()),
            Some(run.as_str())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn pex_run_rejects_missing_and_malformed_inputs() {
        let root = new_commands_project("pexerr");
        let path = root.to_string_lossy().to_string();
        let wire = signoff_layout(
            "wire_demo",
            1e-6,
            vec![
                signoff_shape(1, 0, 0, 0, 10, 1),
                signoff_shape(5, 0, 0, 0, 1, 1),
            ],
        );
        icstudio_project::LayoutStore::save(&root, &wire).expect("save layout");
        let deck = write_text_file(
            &root,
            "pex.deck",
            "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t0.1\t1\nlabel\tA\t5\t0\n",
        );

        // Missing --rules is a usage error naming the option.
        let (status, out, err) =
            run_capture(&["pex", "run", "--path", &path, "--layout", "wire_demo"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--rules"), "{err}");

        // A missing rules file names the file as given.
        let (status, out, err) = run_capture(&[
            "pex",
            "run",
            "--path",
            &path,
            "--layout",
            "wire_demo",
            "--rules",
            "missing.deck",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("cannot read rules 'missing.deck'"), "{err}");

        // A malformed deck names the file and the deck line.
        let bad = write_text_file(&root, "bad.deck", "ICSTUDIO_PEX\t1\nbogus\tM1\t1\t0\n");
        let (status, out, err) = run_capture(&[
            "pex",
            "run",
            "--path",
            &path,
            "--layout",
            "wire_demo",
            "--rules",
            &bad,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains(&format!("invalid rules '{bad}'")), "{err}");
        assert!(err.contains("line 2"), "{err}");
        assert!(err.contains("bogus"), "{err}");

        // Unknown layout and schematic list what exists.
        let (status, out, err) = run_capture(&[
            "pex", "run", "--path", &path, "--layout", "missing", "--rules", &deck,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout 'missing'"), "{err}");
        assert!(err.contains("wire_demo"), "{err}");

        let (status, out, err) = run_capture(&[
            "pex",
            "run",
            "--path",
            &path,
            "--layout",
            "wire_demo",
            "--rules",
            &deck,
            "--schematic",
            "missing",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown schematic 'missing'"), "{err}");
        assert!(!root.join(".icstudio/pex").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_patch_commit_dry_run_stale_and_bad_ops() {
        use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

        let root = new_commands_project("schempatch");
        let path = root.to_string_lossy().to_string();
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let amp = Schematic::new("amp")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &amp).expect("save schematic");
        let schematic_file = root.join(".icstudio/schematics/amp.icsch");

        let ops = write_text_file(
            &root,
            "ops.json",
            "[{\"op\":\"add_port\",\"name\":\"extra\"},\
             {\"op\":\"set_instance_parameter\",\"instance\":\"R1\",\"name\":\"w\",\"value\":\"2u\"}]",
        );

        // Dry run: describes the patch and the next revision, writes nothing.
        let before = std::fs::read(&schematic_file).expect("schematic bytes");
        let (status, out, err) = run_capture(&[
            "schematic",
            "patch",
            "--path",
            &path,
            "--name",
            "amp",
            "--expected-revision",
            "1",
            "--ops",
            &ops,
            "--dry-run",
        ]);
        assert_eq!(status, 0, "{err}");
        let dry = summary(&out);
        assert_eq!(
            dry.get("dryRun"),
            Some(&icstudio_platform::json::JsonValue::Bool(true))
        );
        assert_eq!(
            dry.get("describe").and_then(|value| value.as_str()),
            Some("2 operations: add_port x1, set_instance_parameter x1")
        );
        assert_eq!(
            dry.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            dry.get("nextRevision").and_then(|value| value.as_i64()),
            Some(2)
        );
        let netlist = dry.get("netlist").expect("dry-run netlist summary");
        assert_eq!(
            netlist.get("top").and_then(|value| value.as_str()),
            Some("amp")
        );
        assert_eq!(
            netlist.get("truncated"),
            Some(&icstudio_platform::json::JsonValue::Bool(false))
        );
        assert_eq!(std::fs::read(&schematic_file).unwrap(), before);
        let stored = SchematicStore::open(&root, "amp").unwrap();
        assert_eq!(stored.revision(), 1);
        assert_eq!(stored.ports(), ["in", "out"]);

        // Commit advances the revision and stores every operation.
        let commit = [
            "schematic",
            "patch",
            "--path",
            &path,
            "--name",
            "amp",
            "--expected-revision",
            "1",
            "--ops",
            &ops,
        ];
        let (status, out, err) = run_capture(&commit);
        assert_eq!(status, 0, "{err}");
        let committed = summary(&out);
        assert_eq!(
            committed.get("dryRun"),
            Some(&icstudio_platform::json::JsonValue::Bool(false))
        );
        assert_eq!(
            committed.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );
        let stored = SchematicStore::open(&root, "amp").unwrap();
        assert_eq!(stored.revision(), 2);
        assert!(stored.ports().contains(&"extra".to_string()));
        assert_eq!(
            stored.instances()["R1"]
                .parameters()
                .get("w")
                .map(String::as_str),
            Some("2u")
        );

        // A stale commit keeps the revision-conflict message and writes nothing.
        let before = std::fs::read(&schematic_file).expect("schematic bytes");
        let (status, out, err) = run_capture(&commit);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert_eq!(err, "icstudio: revision conflict: expected 1, current 2\n");
        assert_eq!(std::fs::read(&schematic_file).unwrap(), before);

        // Malformed operations name the file and the offending field/operation.
        for (label, text, needle) in [
            ("notjson.json", "not json", "invalid operations"),
            (
                "unknownop.json",
                "[{\"op\":\"rename_cell\"}]",
                "unknown operation 'rename_cell'",
            ),
            (
                "missingfield.json",
                "[{\"op\":\"add_port\"}]",
                "missing JSON string field 'name'",
            ),
            (
                "partial.json",
                "[{\"op\":\"add_port\",\"name\":\"later\"},\
                 {\"op\":\"remove_instance\",\"name\":\"GHOST\"}]",
                "GHOST",
            ),
        ] {
            let bad_ops = write_text_file(&root, label, text);
            let (status, out, err) = run_capture(&[
                "schematic",
                "patch",
                "--path",
                &path,
                "--name",
                "amp",
                "--expected-revision",
                "2",
                "--ops",
                &bad_ops,
            ]);
            assert_eq!(status, 1, "{label}");
            assert!(out.is_empty(), "{label}");
            assert!(
                err.contains(&format!("invalid operations '{bad_ops}'")),
                "{label}: {err}"
            );
            assert!(err.contains(needle), "{label}: {err}");
            assert_eq!(std::fs::read(&schematic_file).unwrap(), before, "{label}");
            assert_eq!(SchematicStore::open(&root, "amp").unwrap().revision(), 2);
        }

        // A missing operations file names the path as given.
        let (status, out, err) = run_capture(&[
            "schematic",
            "patch",
            "--path",
            &path,
            "--name",
            "amp",
            "--expected-revision",
            "2",
            "--ops",
            "missing.json",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot read operations 'missing.json'"),
            "{err}"
        );

        // An unknown schematic lists what exists.
        let (status, out, err) = run_capture(&[
            "schematic",
            "patch",
            "--path",
            &path,
            "--name",
            "missing",
            "--expected-revision",
            "0",
            "--ops",
            &ops,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown schematic 'missing'"), "{err}");
        assert!(err.contains("amp"), "{err}");

        // A missing expected revision is a usage error naming the option.
        let (status, out, err) = run_capture(&[
            "schematic",
            "patch",
            "--path",
            &path,
            "--name",
            "amp",
            "--ops",
            &ops,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--expected-revision"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_patch_commit_dry_run_stale_and_bad_ops() {
        let root = new_commands_project("layoutpatch");
        let path = root.to_string_lossy().to_string();
        icstudio_project::LayoutStore::save(&root, &sample_layout()).expect("save layout");
        let layout_file = icstudio_project::LayoutStore::path(&root, "alpha").expect("layout path");

        let ops = write_text_file(
            &root,
            "ops.json",
            "[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":4,\"datatype\":1,\
             \"x\":10,\"y\":20,\"w\":30,\"h\":40},\
             {\"op\":\"move_shape\",\"cell\":\"TOP\",\"index\":0,\"dx\":5,\"dy\":6}]",
        );

        // Dry run previews the patched layout and writes nothing.
        let before = std::fs::read(&layout_file).expect("layout bytes");
        let (status, out, err) = run_capture(&[
            "layout",
            "patch",
            "--path",
            &path,
            "--name",
            "alpha",
            "--expected-revision",
            "1",
            "--ops",
            &ops,
            "--dry-run",
        ]);
        assert_eq!(status, 0, "{err}");
        let dry = summary(&out);
        assert_eq!(
            dry.get("dryRun"),
            Some(&icstudio_platform::json::JsonValue::Bool(true))
        );
        assert_eq!(
            dry.get("describe").and_then(|value| value.as_str()),
            Some("2 operations: add_rectangle x1, move_shape x1")
        );
        assert_eq!(
            dry.get("revision").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            dry.get("nextRevision").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(dry.get("top").and_then(|value| value.as_str()), Some("TOP"));
        let top = dry
            .get("cells")
            .and_then(|value| value.as_array())
            .unwrap()
            .iter()
            .find(|cell| cell.get("name").and_then(|value| value.as_str()) == Some("TOP"))
            .expect("TOP cell")
            .clone();
        assert_eq!(top.get("shapes").and_then(|value| value.as_i64()), Some(2));
        assert_eq!(std::fs::read(&layout_file).unwrap(), before);
        let (stored, revision) =
            icstudio_project::LayoutStore::open(&root, "alpha").expect("reopen layout");
        assert_eq!(revision, 1);
        assert_eq!(stored.cells["TOP"].shapes.len(), 1);

        // Commit advances the revision and stores every operation.
        let commit = [
            "layout",
            "patch",
            "--path",
            &path,
            "--name",
            "alpha",
            "--expected-revision",
            "1",
            "--ops",
            &ops,
        ];
        let (status, out, err) = run_capture(&commit);
        assert_eq!(status, 0, "{err}");
        let committed = summary(&out);
        assert_eq!(
            committed.get("dryRun"),
            Some(&icstudio_platform::json::JsonValue::Bool(false))
        );
        assert_eq!(
            committed.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );
        let (stored, revision) =
            icstudio_project::LayoutStore::open(&root, "alpha").expect("reopen layout");
        assert_eq!(revision, 2);
        assert_eq!(stored.cells["TOP"].shapes.len(), 2);
        assert_eq!(
            stored.cells["TOP"].shapes[0].geometry,
            icstudio_project::Geometry::Rectangle(
                icstudio_project::Rect::new(5, 6, 15, 16).unwrap()
            )
        );
        assert_eq!(
            stored.cells["TOP"].shapes[1].geometry,
            icstudio_project::Geometry::Rectangle(
                icstudio_project::Rect::new(10, 20, 40, 60).unwrap()
            )
        );

        // A stale commit keeps the revision-conflict message and writes nothing.
        let before = std::fs::read(&layout_file).expect("layout bytes");
        let (status, out, err) = run_capture(&commit);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert_eq!(err, "icstudio: revision conflict: expected 1, current 2\n");
        assert_eq!(std::fs::read(&layout_file).unwrap(), before);

        // Malformed operations name the file and the offending field/operation,
        // and a later failing operation discards the earlier ones.
        for (label, text, needle) in [
            ("notjson.json", "not json", "invalid operations"),
            (
                "unknownop.json",
                "[{\"op\":\"rename_cell\"}]",
                "unknown operation 'rename_cell'",
            ),
            (
                "badindex.json",
                "[{\"op\":\"remove_shape\",\"cell\":\"TOP\",\"index\":99}]",
                "shape index 99 does not exist",
            ),
            (
                "badcell.json",
                "[{\"op\":\"move_shape\",\"cell\":\"GHOST\",\"index\":0,\"dx\":1,\"dy\":1}]",
                "cell 'GHOST' does not exist",
            ),
            (
                "partial.json",
                "[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":1,\"datatype\":0,\
                 \"x\":0,\"y\":0,\"w\":1,\"h\":1},\
                 {\"op\":\"remove_shape\",\"cell\":\"TOP\",\"index\":99}]",
                "operation 1",
            ),
        ] {
            let bad_ops = write_text_file(&root, label, text);
            let (status, out, err) = run_capture(&[
                "layout",
                "patch",
                "--path",
                &path,
                "--name",
                "alpha",
                "--expected-revision",
                "2",
                "--ops",
                &bad_ops,
            ]);
            assert_eq!(status, 1, "{label}");
            assert!(out.is_empty(), "{label}");
            assert!(
                err.contains(&format!("invalid operations '{bad_ops}'")),
                "{label}: {err}"
            );
            assert!(err.contains(needle), "{label}: {err}");
            assert_eq!(std::fs::read(&layout_file).unwrap(), before, "{label}");
            assert_eq!(
                icstudio_project::LayoutStore::revision(&root, "alpha").unwrap(),
                2,
                "{label}"
            );
        }

        // A missing operations file names the path as given.
        let (status, out, err) = run_capture(&[
            "layout",
            "patch",
            "--path",
            &path,
            "--name",
            "alpha",
            "--expected-revision",
            "2",
            "--ops",
            "missing.json",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("cannot read operations 'missing.json'"),
            "{err}"
        );

        // An unknown layout lists what exists.
        let (status, out, err) = run_capture(&[
            "layout",
            "patch",
            "--path",
            &path,
            "--name",
            "missing",
            "--expected-revision",
            "0",
            "--ops",
            &ops,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown layout 'missing'"), "{err}");
        assert!(err.contains("alpha"), "{err}");

        // A missing expected revision is a usage error naming the option.
        let (status, out, err) = run_capture(&[
            "layout", "patch", "--path", &path, "--name", "alpha", "--ops", &ops,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("--expected-revision"), "{err}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// A fresh temporary directory for the standalone `lef` tests. Unlike
    /// `new_commands_project` this is not a project: `lef inspect|emit|technology`
    /// take no `--path` and store nothing.
    fn lef_temp_dir(label: &str) -> PathBuf {
        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "icstudio-cli-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create lef temp dir");
        directory
    }

    /// LEF fixture for `lef inspect|emit|technology`, adapted from the
    /// `icstudio-project` LEF/DEF test sample: routing/cut/masterslice
    /// layers, one via, a fully described macro, and a bare macro with no
    /// class/size/site/OBS. DBU is 2000 (not the 1000 default) so the
    /// inspect summary proves it was read from the file.
    const LEF_CLI_FIXTURE: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
END via1
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  SITE core ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
    LAYER via1 ;
    RECT 0.10 1.10 0.90 1.30 ;
  END
END INVX1
MACRO BUFX2
END BUFX2
END LIBRARY
"#;

    #[test]
    fn lef_inspect_reports_the_library_summary() {
        let root = lef_temp_dir("lefinspect");
        let input = write_text_file(&root, "design.lef", LEF_CLI_FIXTURE);

        let (status, out, err) = run_capture(&["lef", "inspect", "--input", &input]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let inspected = summary(&out);
        assert_eq!(
            inspected.get("version").and_then(|value| value.as_str()),
            Some("5.8")
        );
        assert_eq!(
            inspected
                .get("busbitchars")
                .and_then(|value| value.as_str()),
            Some("[]")
        );
        assert_eq!(
            inspected
                .get("dividerchar")
                .and_then(|value| value.as_str()),
            Some("/")
        );
        assert_eq!(
            inspected
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(2000)
        );
        assert_eq!(
            inspected.get("layerCount").and_then(|value| value.as_i64()),
            Some(3)
        );
        let layers = inspected
            .get("layers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(layers.len(), 3);
        for (index, (name, kind)) in [
            ("metal1", "ROUTING"),
            ("via1", "CUT"),
            ("OVERLAP", "MASTERSLICE"),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                layers[index].get("name").and_then(|value| value.as_str()),
                Some(name),
                "layer {index}"
            );
            assert_eq!(
                layers[index].get("type").and_then(|value| value.as_str()),
                Some(kind),
                "layer {index}"
            );
        }
        assert_eq!(
            inspected.get("viaCount").and_then(|value| value.as_i64()),
            Some(1)
        );
        let vias = inspected
            .get("vias")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(vias.len(), 1);
        assert_eq!(vias[0].as_str(), Some("VIA12"));
        assert_eq!(
            inspected.get("macroCount").and_then(|value| value.as_i64()),
            Some(2)
        );
        let macros = inspected
            .get("macros")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(macros.len(), 2);
        let invx1 = &macros[0];
        assert_eq!(
            invx1.get("name").and_then(|value| value.as_str()),
            Some("INVX1")
        );
        assert_eq!(
            invx1.get("class").and_then(|value| value.as_str()),
            Some("CORE")
        );
        let size = invx1
            .get("size")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(size.len(), 2);
        assert_eq!(size[0].as_f64(), Some(1.0));
        assert_eq!(size[1].as_f64(), Some(2.0));
        assert_eq!(
            invx1.get("site").and_then(|value| value.as_str()),
            Some("core")
        );
        assert_eq!(
            invx1.get("obsCount").and_then(|value| value.as_i64()),
            Some(2)
        );
        // The bare macro carries JSON nulls, not omitted keys.
        let bufx2 = &macros[1];
        assert_eq!(
            bufx2.get("name").and_then(|value| value.as_str()),
            Some("BUFX2")
        );
        assert_eq!(bufx2.get("class"), Some(&JsonValue::Null));
        assert_eq!(bufx2.get("size"), Some(&JsonValue::Null));
        assert_eq!(bufx2.get("site"), Some(&JsonValue::Null));
        assert_eq!(
            bufx2.get("obsCount").and_then(|value| value.as_i64()),
            Some(0)
        );

        // A headerless LEF reports a null version and the parser defaults.
        let minimal = write_text_file(
            &root,
            "minimal.lef",
            "LAYER m1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\nEND m1\n",
        );
        let (status, out, err) = run_capture(&["lef", "inspect", "--input", &minimal]);
        assert_eq!(status, 0, "{err}");
        let inspected = summary(&out);
        assert_eq!(inspected.get("version"), Some(&JsonValue::Null));
        assert_eq!(
            inspected
                .get("busbitchars")
                .and_then(|value| value.as_str()),
            Some("[]")
        );
        assert_eq!(
            inspected
                .get("dividerchar")
                .and_then(|value| value.as_str()),
            Some("/")
        );
        assert_eq!(
            inspected
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(1000)
        );
        assert_eq!(
            inspected.get("layerCount").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            inspected.get("viaCount").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            inspected.get("macroCount").and_then(|value| value.as_i64()),
            Some(0)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_inspect_bounds_lists_but_keeps_exact_counts() {
        let root = lef_temp_dir("lefbounded");
        let mut text = String::from("VERSION 5.8 ;\n");
        for index in 0..70 {
            text.push_str(&format!("LAYER L{index}\n  TYPE ROUTING ;\nEND L{index}\n"));
        }
        for index in 0..65 {
            text.push_str(&format!("VIA V{index}\nEND V{index}\n"));
        }
        for index in 0..65 {
            text.push_str(&format!("MACRO M{index}\nEND M{index}\n"));
        }
        text.push_str("END LIBRARY\n");
        let input = write_text_file(&root, "many.lef", &text);

        let (status, out, err) = run_capture(&["lef", "inspect", "--input", &input]);
        assert_eq!(status, 0, "{err}");
        let inspected = summary(&out);
        assert_eq!(
            inspected.get("layerCount").and_then(|value| value.as_i64()),
            Some(70)
        );
        assert_eq!(
            inspected
                .get("layers")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            MAX_SUMMARY_ENTRIES
        );
        assert_eq!(
            inspected.get("viaCount").and_then(|value| value.as_i64()),
            Some(65)
        );
        assert_eq!(
            inspected
                .get("vias")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            MAX_SUMMARY_ENTRIES
        );
        assert_eq!(
            inspected.get("macroCount").and_then(|value| value.as_i64()),
            Some(65)
        );
        assert_eq!(
            inspected
                .get("macros")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            MAX_SUMMARY_ENTRIES
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_technology_reports_the_converted_layers() {
        let root = lef_temp_dir("leftechnology");
        let input = write_text_file(&root, "design.lef", LEF_CLI_FIXTURE);

        // Direct conversion is the oracle: the CLI output must equal it
        // field by field. Routing gets purpose "drawing", cut gets "cut",
        // and the MASTERSLICE layer (OVERLAP) is excluded.
        let library = icstudio_project::parse_lef(LEF_CLI_FIXTURE).expect("parse fixture LEF");
        let expected_default = library.to_technology("lef");
        assert_eq!(expected_default.dbu_per_micron, 2000);
        assert_eq!(expected_default.layers.len(), 2);
        assert!(expected_default.layer("OVERLAP").is_none());

        // Without --name the technology name defaults to "lef".
        let (status, out, err) = run_capture(&["lef", "technology", "--input", &input]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        assert!(!out.contains("OVERLAP"), "{out}");
        let converted = summary(&out);
        assert_eq!(
            converted.get("name").and_then(|value| value.as_str()),
            Some("lef")
        );
        assert_eq!(
            converted.get("name").and_then(|value| value.as_str()),
            Some(expected_default.name.as_str())
        );
        assert_eq!(
            converted
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(expected_default.dbu_per_micron)
        );
        assert_eq!(
            converted.get("layerCount").and_then(|value| value.as_i64()),
            Some(expected_default.layers.len() as i64)
        );
        let layers = converted
            .get("layers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(layers.len(), expected_default.layers.len());
        for (index, expected) in expected_default.layers.iter().enumerate() {
            let layer = &layers[index];
            assert_eq!(
                layer.get("name").and_then(|value| value.as_str()),
                Some(expected.name.as_str()),
                "layer {index}"
            );
            assert_eq!(
                layer.get("purpose").and_then(|value| value.as_str()),
                Some(expected.purpose.as_str()),
                "layer {index}"
            );
            assert_eq!(
                layer.get("gdsLayer").and_then(|value| value.as_i64()),
                Some(i64::from(expected.gds_layer)),
                "layer {index}"
            );
            assert_eq!(
                layer.get("gdsDatatype").and_then(|value| value.as_i64()),
                Some(i64::from(expected.gds_datatype)),
                "layer {index}"
            );
            assert_eq!(
                layer.get("type").and_then(|value| value.as_str()),
                Some(expected.layer_type.as_str()),
                "layer {index}"
            );
        }
        // The fixture's included layers, spelled out: metal1 is routing
        // (gds 1/0, "drawing") and via1 is cut (gds 2/1, "cut").
        assert_eq!(
            layers[0].get("name").and_then(|value| value.as_str()),
            Some("metal1")
        );
        assert_eq!(
            layers[0].get("purpose").and_then(|value| value.as_str()),
            Some("drawing")
        );
        assert_eq!(
            layers[0].get("gdsLayer").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            layers[0]
                .get("gdsDatatype")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            layers[0].get("type").and_then(|value| value.as_str()),
            Some("ROUTING")
        );
        assert_eq!(
            layers[1].get("name").and_then(|value| value.as_str()),
            Some("via1")
        );
        assert_eq!(
            layers[1].get("purpose").and_then(|value| value.as_str()),
            Some("cut")
        );
        assert_eq!(
            layers[1].get("gdsLayer").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            layers[1]
                .get("gdsDatatype")
                .and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            layers[1].get("type").and_then(|value| value.as_str()),
            Some("CUT")
        );

        // --name is honoured; everything else still equals the direct
        // conversion under that name.
        let expected_named = library.to_technology("demo-tech");
        let (status, out, err) = run_capture(&[
            "lef",
            "technology",
            "--input",
            &input,
            "--name",
            "demo-tech",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let converted = summary(&out);
        assert_eq!(
            converted.get("name").and_then(|value| value.as_str()),
            Some("demo-tech")
        );
        assert_eq!(
            converted.get("name").and_then(|value| value.as_str()),
            Some(expected_named.name.as_str())
        );
        assert_eq!(
            converted
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(expected_named.dbu_per_micron)
        );
        assert_eq!(
            converted.get("layerCount").and_then(|value| value.as_i64()),
            Some(expected_named.layers.len() as i64)
        );
        let layers = converted
            .get("layers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(layers.len(), expected_named.layers.len());
        for (index, expected) in expected_named.layers.iter().enumerate() {
            let layer = &layers[index];
            assert_eq!(
                layer.get("name").and_then(|value| value.as_str()),
                Some(expected.name.as_str()),
                "layer {index}"
            );
            assert_eq!(
                layer.get("purpose").and_then(|value| value.as_str()),
                Some(expected.purpose.as_str()),
                "layer {index}"
            );
            assert_eq!(
                layer.get("gdsLayer").and_then(|value| value.as_i64()),
                Some(i64::from(expected.gds_layer)),
                "layer {index}"
            );
            assert_eq!(
                layer.get("gdsDatatype").and_then(|value| value.as_i64()),
                Some(i64::from(expected.gds_datatype)),
                "layer {index}"
            );
            assert_eq!(
                layer.get("type").and_then(|value| value.as_str()),
                Some(expected.layer_type.as_str()),
                "layer {index}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_technology_bounds_lists_but_keeps_exact_counts() {
        let root = lef_temp_dir("leftechnologybounded");
        let mut text = String::from("VERSION 5.8 ;\n");
        for index in 0..70 {
            text.push_str(&format!("LAYER L{index}\n  TYPE ROUTING ;\nEND L{index}\n"));
        }
        text.push_str("END LIBRARY\n");
        let input = write_text_file(&root, "many.lef", &text);

        let (status, out, err) = run_capture(&["lef", "technology", "--input", &input]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let converted = summary(&out);
        assert_eq!(
            converted.get("name").and_then(|value| value.as_str()),
            Some("lef")
        );
        assert_eq!(
            converted.get("layerCount").and_then(|value| value.as_i64()),
            Some(70)
        );
        let layers = converted
            .get("layers")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(layers.len(), MAX_SUMMARY_ENTRIES);
        assert_eq!(
            layers[0].get("name").and_then(|value| value.as_str()),
            Some("L0")
        );
        assert_eq!(
            layers[0].get("gdsLayer").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            layers[0]
                .get("gdsDatatype")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        let last = layers.last().unwrap();
        assert_eq!(
            last.get("name").and_then(|value| value.as_str()),
            Some("L63")
        );
        assert_eq!(
            last.get("gdsLayer").and_then(|value| value.as_i64()),
            Some(64)
        );
        assert_eq!(
            last.get("gdsDatatype").and_then(|value| value.as_i64()),
            Some(63)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_emit_round_trips_and_overwrites_the_output() {
        let root = lef_temp_dir("lefemit");
        let input = write_text_file(&root, "design.lef", LEF_CLI_FIXTURE);
        // A nested output exercises parent-directory creation, and the
        // pre-existing sentinel exercises the truncate/replace policy
        // (mirroring `layout export`/`results export`).
        let output = root.join("nested").join("emitted.lef");
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(&output, "sentinel-to-be-replaced").unwrap();
        let output_text = output.to_string_lossy().to_string();

        let (status, out, err) =
            run_capture(&["lef", "emit", "--input", &input, "--output", &output_text]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let emitted = summary(&out);
        assert_eq!(
            emitted.get("output").and_then(|value| value.as_str()),
            Some(output_text.as_str())
        );
        assert_eq!(
            emitted.get("layers").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            emitted.get("vias").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            emitted.get("macros").and_then(|value| value.as_i64()),
            Some(2)
        );
        let text = std::fs::read_to_string(&output).expect("read emitted LEF");
        assert_ne!(text, "sentinel-to-be-replaced");
        assert_eq!(
            emitted.get("bytes").and_then(|value| value.as_i64()),
            Some(text.len() as i64)
        );
        // The emitted file parses back to exactly the parsed input model.
        let original = icstudio_project::parse_lef(LEF_CLI_FIXTURE).expect("parse fixture LEF");
        let reparsed = icstudio_project::parse_lef(&text).expect("parse emitted LEF");
        assert_eq!(reparsed, original);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_inspect_emit_and_technology_name_missing_and_malformed_inputs() {
        let root = lef_temp_dir("leferrors");
        let output = root.join("emitted.lef");
        let output_text = output.to_string_lossy().to_string();

        // A missing input is named with the path as given, in each
        // subcommand, and emit writes nothing.
        let missing = root.join("absent.lef");
        let missing_text = missing.to_string_lossy().to_string();
        for arguments in [
            vec!["lef", "inspect", "--input", &missing_text],
            vec![
                "lef",
                "emit",
                "--input",
                &missing_text,
                "--output",
                &output_text,
            ],
            vec!["lef", "technology", "--input", &missing_text],
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1);
            assert!(out.is_empty());
            assert!(
                err.contains(&format!("cannot read lef library '{missing_text}'")),
                "{err}"
            );
            assert!(!output.exists());
        }

        // Malformed LEF (unterminated LAYER) is named in each subcommand,
        // and emit writes nothing.
        let malformed = write_text_file(&root, "malformed.lef", "LAYER metal1\n  TYPE ROUTING ;\n");
        for arguments in [
            vec!["lef", "inspect", "--input", &malformed],
            vec![
                "lef",
                "emit",
                "--input",
                &malformed,
                "--output",
                &output_text,
            ],
            vec!["lef", "technology", "--input", &malformed],
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1);
            assert!(out.is_empty());
            assert!(
                err.contains(&format!("invalid lef library '{malformed}'")),
                "{err}"
            );
            assert!(!output.exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn lef_usage_errors_name_the_missing_option_or_subcommand() {
        for (arguments, needle) in [
            (vec!["lef"], "lef requires a subcommand"),
            (vec!["lef", "inspect"], "lef inspect requires --input"),
            (vec!["lef", "emit"], "lef emit requires --input"),
            (vec!["lef", "technology"], "lef technology requires --input"),
            (
                vec!["lef", "technology", "--name", "demo"],
                "lef technology requires --input",
            ),
            (
                vec!["lef", "technology", "--input", "design.lef", "--name", ""],
                "lef technology --name requires a non-empty value",
            ),
            (
                vec!["lef", "technology", "--input", "design.lef", "--bogus", "x"],
                "unexpected arguments: --bogus x",
            ),
            (
                vec!["lef", "technology", "--input", "design.lef", "extra"],
                "unexpected arguments: extra",
            ),
            (
                vec!["lef", "emit", "--input", "design.lef"],
                "lef emit requires --output",
            ),
            (
                vec!["lef", "emit", "--output", "emitted.lef"],
                "lef emit requires --input",
            ),
            (
                vec!["lef", "frobnicate"],
                "unknown lef command 'frobnicate'",
            ),
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{needle}");
            assert!(out.is_empty(), "{needle}");
            assert!(
                err.starts_with(&format!("icstudio: {needle}\n")),
                "{needle}: {err}"
            );
        }
        // Usage errors print the usage text, which documents each command.
        let (status, _, err) = run_capture(&["lef", "frobnicate"]);
        assert_eq!(status, 1);
        assert!(err.contains("lef inspect --input FILE"), "{err}");
        assert!(err.contains("lef emit --input FILE --output FILE"), "{err}");
        assert!(
            err.contains("lef technology --input FILE [--name NAME]"),
            "{err}"
        );
    }

    #[test]
    fn technology_import_list_show_and_export_round_trip() {
        let project = new_commands_project("technologydemo");
        let path = project.to_string_lossy().to_string();
        let input = write_text_file(&project, "design.lef", LEF_CLI_FIXTURE);

        // An empty project lists no technologies.
        let (status, out, err) = run_capture(&["technology", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("technologies")
                .and_then(|value| value.as_array())
                .unwrap()
                .len(),
            0
        );

        // Import out of sorted order: `zeta` first, then `alpha`.
        for name in ["zeta", "alpha"] {
            let (status, out, err) = run_capture(&[
                "technology",
                "import",
                "--path",
                &path,
                "--name",
                name,
                "--input",
                &input,
            ]);
            assert_eq!(status, 0, "{err}");
            assert!(err.is_empty(), "{err}");
            assert_eq!(out.lines().count(), 1, "{out}");
            let imported = summary(&out);
            assert_eq!(
                imported.get("name").and_then(|value| value.as_str()),
                Some(name)
            );
            assert_eq!(
                imported.get("layers").and_then(|value| value.as_i64()),
                Some(3)
            );
            assert_eq!(
                imported.get("vias").and_then(|value| value.as_i64()),
                Some(1)
            );
            assert_eq!(
                imported.get("macros").and_then(|value| value.as_i64()),
                Some(2)
            );
            assert_eq!(
                imported
                    .get("dbuPerMicron")
                    .and_then(|value| value.as_i64()),
                Some(2000)
            );
        }

        let (status, out, err) = run_capture(&["technology", "list", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        let listed = summary(&out);
        let technologies = listed
            .get("technologies")
            .and_then(|value| value.as_array())
            .unwrap();
        assert_eq!(technologies.len(), 2);
        assert_eq!(
            technologies[0].get("name").and_then(|value| value.as_str()),
            Some("alpha")
        );
        assert_eq!(
            technologies[1].get("name").and_then(|value| value.as_str()),
            Some("zeta")
        );

        // `technology show` is exactly the `lef inspect` summary shape.
        let (status, inspect_out, err) = run_capture(&["lef", "inspect", "--input", &input]);
        assert_eq!(status, 0, "{err}");
        let (status, show_out, err) =
            run_capture(&["technology", "show", "--path", &path, "--name", "zeta"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, inspect_out);
        assert_eq!(
            summary(&show_out)
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(2000)
        );

        // Export truncates/replaces the destination (sentinel first),
        // creates parent directories, and writes the canonical bytes.
        let output = project.join("nested").join("exported.lef");
        std::fs::create_dir_all(output.parent().unwrap()).unwrap();
        std::fs::write(&output, "sentinel-to-be-replaced").unwrap();
        let output_text = output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "technology",
            "export",
            "--path",
            &path,
            "--name",
            "zeta",
            "--output",
            &output_text,
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let exported = summary(&out);
        assert_eq!(
            exported.get("name").and_then(|value| value.as_str()),
            Some("zeta")
        );
        assert_eq!(
            exported.get("output").and_then(|value| value.as_str()),
            Some(output_text.as_str())
        );
        assert_eq!(
            exported.get("layers").and_then(|value| value.as_i64()),
            Some(3)
        );
        assert_eq!(
            exported.get("vias").and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            exported.get("macros").and_then(|value| value.as_i64()),
            Some(2)
        );
        let text = std::fs::read_to_string(&output).expect("read exported LEF");
        assert_ne!(text, "sentinel-to-be-replaced");
        assert_eq!(
            exported.get("bytes").and_then(|value| value.as_i64()),
            Some(text.len() as i64)
        );
        let original = icstudio_project::parse_lef(LEF_CLI_FIXTURE).expect("parse fixture LEF");
        assert_eq!(text, icstudio_project::write_lef(&original).unwrap());
        assert_eq!(
            icstudio_project::parse_lef(&text).expect("parse exported LEF"),
            original
        );
        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn technology_import_refuses_clobber_and_errors_store_nothing() {
        let project = new_commands_project("technologyerr");
        let path = project.to_string_lossy().to_string();
        let input = write_text_file(&project, "design.lef", LEF_CLI_FIXTURE);

        let (status, _, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &input,
        ]);
        assert_eq!(status, 0, "{err}");
        let stored_path = icstudio_project::TechnologyStore::path(&project, "tech1").unwrap();
        let before = std::fs::read(&stored_path).unwrap();

        // A duplicate import is refused and leaves the stored file unchanged.
        let other = write_text_file(
            &project,
            "other.lef",
            "LAYER m1\n  TYPE ROUTING ;\nEND m1\n",
        );
        let (status, out, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &other,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("technology 'tech1' already exists"), "{err}");
        assert_eq!(std::fs::read(&stored_path).unwrap(), before);

        // A malformed input is named and stores nothing.
        let malformed = write_text_file(
            &project,
            "malformed.lef",
            "LAYER metal1\n  TYPE ROUTING ;\n",
        );
        let (status, out, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "broken",
            "--input",
            &malformed,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid lef library '{malformed}'")),
            "{err}"
        );
        assert!(
            !icstudio_project::TechnologyStore::path(&project, "broken")
                .unwrap()
                .exists()
        );

        // A missing input is named and stores nothing.
        let missing = project.join("absent.lef");
        let missing_text = missing.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "absent",
            "--input",
            &missing_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("cannot read lef library '{missing_text}'")),
            "{err}"
        );
        assert!(
            !icstudio_project::TechnologyStore::path(&project, "absent")
                .unwrap()
                .exists()
        );

        // An invalid name is named and stores nothing.
        let (status, out, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "a/b",
            "--input",
            &input,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("technology name 'a/b'"), "{err}");
        assert_eq!(
            icstudio_project::TechnologyStore::list(&project).unwrap(),
            ["tech1"]
        );

        // Unknown names are named errors for show and export, and export
        // writes nothing.
        let (status, out, err) =
            run_capture(&["technology", "show", "--path", &path, "--name", "missing"]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown technology 'missing'"), "{err}");

        let output = project.join("exported.lef");
        let output_text = output.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "technology",
            "export",
            "--path",
            &path,
            "--name",
            "missing",
            "--output",
            &output_text,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown technology 'missing'"), "{err}");
        assert!(!output.exists());
        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn technology_usage_errors_name_the_missing_option_or_subcommand() {
        let path = "/tmp/icstudio-cli-technology-usage";
        for (arguments, needle) in [
            (vec!["technology"], "technology requires a subcommand"),
            (vec!["technology", "list"], "technology requires --path"),
            (
                vec![
                    "technology",
                    "import",
                    "--name",
                    "tech1",
                    "--input",
                    "design.lef",
                ],
                "technology requires --path",
            ),
            (
                vec!["technology", "import", "--path", path],
                "technology import requires --name",
            ),
            (
                vec!["technology", "import", "--path", path, "--name", "tech1"],
                "technology import requires --input",
            ),
            (
                vec!["technology", "show", "--path", path],
                "technology show requires --name",
            ),
            (
                vec!["technology", "export", "--path", path],
                "technology export requires --name",
            ),
            (
                vec!["technology", "export", "--path", path, "--name", "tech1"],
                "technology export requires --output",
            ),
            (
                vec!["technology", "update", "--path", path],
                "technology update requires --name",
            ),
            (
                vec!["technology", "update", "--path", path, "--name", "tech1"],
                "technology update requires --input",
            ),
            (
                vec![
                    "technology",
                    "update",
                    "--path",
                    path,
                    "--name",
                    "tech1",
                    "--input",
                    "design.lef",
                ],
                "technology update requires --expected-revision",
            ),
            (
                vec![
                    "technology",
                    "update",
                    "--path",
                    path,
                    "--name",
                    "tech1",
                    "--input",
                    "design.lef",
                    "--expected-revision",
                    "soon",
                ],
                "--expected-revision requires a non-negative integer, found 'soon'",
            ),
            (
                vec![
                    "technology",
                    "import",
                    "--path",
                    path,
                    "--name",
                    "tech1",
                    "--input",
                    "design.lef",
                    "--bogus",
                    "x",
                ],
                "unexpected arguments: --bogus x",
            ),
            (
                vec!["technology", "attached", "--path", path, "--bogus", "x"],
                "unexpected arguments: --bogus x",
            ),
            (
                vec!["technology", "attached", "--path", path, "extra"],
                "unexpected arguments: extra",
            ),
            (vec!["technology", "attached"], "technology requires --path"),
            (
                vec!["technology", "frobnicate", "--path", path],
                "unknown technology command 'frobnicate'",
            ),
        ] {
            let (status, out, err) = run_capture(&arguments);
            assert_eq!(status, 1, "{needle}");
            assert!(out.is_empty(), "{needle}");
            assert!(
                err.starts_with(&format!("icstudio: {needle}\n")),
                "{needle}: {err}"
            );
        }
        // Usage errors print the usage text, which documents each command.
        let (status, _, err) = run_capture(&["technology", "frobnicate", "--path", path]);
        assert_eq!(status, 1);
        assert!(
            err.contains("technology import --path PATH --name NAME --input FILE"),
            "{err}"
        );
        assert!(err.contains("technology list --path PATH"), "{err}");
        assert!(
            err.contains("technology show --path PATH --name NAME"),
            "{err}"
        );
        assert!(
            err.contains("technology export --path PATH --name NAME --output FILE"),
            "{err}"
        );
        assert!(
            err.contains(
                "technology update --path PATH --name NAME --input FILE --expected-revision N"
            ),
            "{err}"
        );
        assert!(err.contains("technology attached --path PATH"), "{err}");
    }

    #[test]
    fn technology_attached_reads_the_workspace_session_record() {
        let project = new_commands_project("technologyattached");
        let path = project.to_string_lossy().to_string();
        // The exact location the GUI workbench resolves under a project.
        let workspace_path = project.join(".icstudio").join("workspace.json");
        std::fs::create_dir_all(workspace_path.parent().unwrap()).unwrap();
        let write_workspace = |text: &str| std::fs::write(&workspace_path, text).unwrap();

        // A missing workspace file is a successful null (mirroring MCP:
        // no file means no session ever attached anything).
        let _ = std::fs::remove_file(&workspace_path);
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.trim(), "{\"attached\":null,\"exists\":false}");
        assert_eq!(summary(&out).get("attached"), Some(&JsonValue::Null));

        // Absent, null, and blank strings all load as nothing attached.
        // `{}` also pins the documented deviation: no schemaVersion or
        // dock-layout validation, only the one key is extracted.
        for text in [
            "{}",
            r#"{"attachedTechnology":null}"#,
            r#"{"attachedTechnology":""}"#,
            r#"{"attachedTechnology":"  "}"#,
        ] {
            write_workspace(text);
            let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
            assert_eq!(status, 0, "{err}");
            assert_eq!(out.trim(), "{\"attached\":null,\"exists\":false}", "{text}");
        }

        // A recorded name with nothing stored under it reports the name
        // verbatim with `exists:false` (still a success).
        write_workspace(r#"{"attachedTechnology":"tech1"}"#);
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim(), "{\"attached\":\"tech1\",\"exists\":false}");
        assert_eq!(summary(&out).get("exists"), Some(&JsonValue::Bool(false)));

        // Once the technology is stored, the same record reports
        // `exists:true`, and the read leaves the workspace file untouched.
        let input = write_text_file(&project, "design.lef", LEF_CLI_FIXTURE);
        let (status, _, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &input,
        ]);
        assert_eq!(status, 0, "{err}");
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(out.trim(), "{\"attached\":\"tech1\",\"exists\":true}");
        assert_eq!(
            std::fs::read_to_string(&workspace_path).unwrap(),
            r#"{"attachedTechnology":"tech1"}"#
        );

        // A non-string attachedTechnology is the named GUI/MCP error.
        write_workspace(r#"{"attachedTechnology":7}"#);
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("attachedTechnology is not a string"), "{err}");
        assert!(err.contains(&workspace_path.display().to_string()), "{err}");

        // Malformed JSON is the named invalid-workspace error.
        write_workspace("{ broken");
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("invalid workspace JSON:"), "{err}");
        assert!(err.contains(&workspace_path.display().to_string()), "{err}");

        // Valid JSON that is not an object is named the same way.
        write_workspace("[]");
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("workspace is not an object"), "{err}");

        // A store-listing failure (the technology directory replaced by
        // a regular file) is the store's named error, not a success.
        write_workspace(r#"{"attachedTechnology":"tech1"}"#);
        let technology_root = project.join(".icstudio").join("technology");
        std::fs::remove_dir_all(&technology_root).unwrap();
        std::fs::write(&technology_root, "not a directory").unwrap();
        let (status, out, err) = run_capture(&["technology", "attached", "--path", &path]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("technology file error"), "{err}");

        let _ = std::fs::remove_dir_all(project);
    }

    #[test]
    fn technology_update_is_revision_checked() {
        let project = new_commands_project("technologyupdate");
        let path = project.to_string_lossy().to_string();
        let input = write_text_file(&project, "design.lef", LEF_CLI_FIXTURE);

        let (status, _, err) = run_capture(&[
            "technology",
            "import",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &input,
        ]);
        assert_eq!(status, 0, "{err}");
        // `import` creates the technology at revision 1 (with its sidecar).
        assert_eq!(
            icstudio_project::TechnologyStore::revision(&project, "tech1").unwrap(),
            1
        );

        let updated_text = "\
VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal2
END LIBRARY
";
        let updated = write_text_file(&project, "updated.lef", updated_text);

        let (status, out, err) = run_capture(&[
            "technology",
            "update",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &updated,
            "--expected-revision",
            "1",
        ]);
        assert_eq!(status, 0, "{err}");
        assert!(err.is_empty(), "{err}");
        assert_eq!(out.lines().count(), 1, "{out}");
        let updated_summary = summary(&out);
        assert_eq!(
            updated_summary.get("name").and_then(|value| value.as_str()),
            Some("tech1")
        );
        assert_eq!(
            updated_summary
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            updated_summary
                .get("layers")
                .and_then(|value| value.as_i64()),
            Some(1)
        );
        assert_eq!(
            updated_summary.get("vias").and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            updated_summary
                .get("macros")
                .and_then(|value| value.as_i64()),
            Some(0)
        );
        assert_eq!(
            updated_summary
                .get("dbuPerMicron")
                .and_then(|value| value.as_i64()),
            Some(1000)
        );
        assert_eq!(
            icstudio_project::TechnologyStore::revision(&project, "tech1").unwrap(),
            2
        );

        // `technology show` now equals `lef inspect` of the new library.
        let (status, inspect_out, err) = run_capture(&["lef", "inspect", "--input", &updated]);
        assert_eq!(status, 0, "{err}");
        let (status, show_out, err) =
            run_capture(&["technology", "show", "--path", &path, "--name", "tech1"]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(show_out, inspect_out);

        let stored_before =
            std::fs::read(icstudio_project::TechnologyStore::path(&project, "tech1").unwrap())
                .unwrap();

        // A stale expectation conflicts and leaves the stored file unchanged.
        let (status, out, err) = run_capture(&[
            "technology",
            "update",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &updated,
            "--expected-revision",
            "1",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains("revision conflict: expected 1, current 2"),
            "{err}"
        );
        assert_eq!(
            std::fs::read(icstudio_project::TechnologyStore::path(&project, "tech1").unwrap())
                .unwrap(),
            stored_before
        );

        // A missing `--expected-revision` is a usage error (with usage text).
        let (status, out, err) = run_capture(&[
            "technology",
            "update",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &updated,
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.starts_with("icstudio: technology update requires --expected-revision\n"),
            "{err}"
        );
        assert!(
            err.contains(
                "technology update --path PATH --name NAME --input FILE --expected-revision N"
            ),
            "{err}"
        );
        assert_eq!(
            std::fs::read(icstudio_project::TechnologyStore::path(&project, "tech1").unwrap())
                .unwrap(),
            stored_before
        );

        // An unknown technology is the store's named error.
        let (status, out, err) = run_capture(&[
            "technology",
            "update",
            "--path",
            &path,
            "--name",
            "missing",
            "--input",
            &updated,
            "--expected-revision",
            "1",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(err.contains("unknown technology 'missing'"), "{err}");

        // A malformed input is parsed before any store access and stores
        // nothing: the stored technology is unchanged at revision 2.
        let malformed = write_text_file(
            &project,
            "malformed.lef",
            "LAYER metal1\n  TYPE ROUTING ;\n",
        );
        let (status, out, err) = run_capture(&[
            "technology",
            "update",
            "--path",
            &path,
            "--name",
            "tech1",
            "--input",
            &malformed,
            "--expected-revision",
            "2",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty());
        assert!(
            err.contains(&format!("invalid lef library '{malformed}'")),
            "{err}"
        );
        assert_eq!(
            std::fs::read(icstudio_project::TechnologyStore::path(&project, "tech1").unwrap())
                .unwrap(),
            stored_before
        );
        assert_eq!(
            icstudio_project::TechnologyStore::revision(&project, "tech1").unwrap(),
            2
        );
        let _ = std::fs::remove_dir_all(project);
    }

    // --- `layout route` -------------------------------------------------
    //
    // Fixtures adapt the GUI workbench route fixtures (same names and
    // geometry): `route_single_*` is GUI `route_layout(false)` with
    // the pads on layer 1 instead of layer 10, so the CLI's
    // terminal-shape-derived stack is the single layer the GUI tests
    // pick in the LSW (with pads on layer 10 the CLI stack would be
    // 10-first and route straight across on the pads' layer, a
    // documented CLI/GUI divergence that `--layer` can now close by
    // selecting the LSW layer explicitly); `route_all_*` is GUI
    // `route_all_layout` / `route_all_schematic` verbatim (all layer
    // 1, so the same single-layer stack and identical routes).
    // `route_layer_layout` is GUI `route_layout(false)` verbatim
    // (pads on layer 10/0, obstacle on layer 1/0) for the `--layer`
    // tests: the default CLI stack is 10-first and routes straight,
    // while selecting layer 1 puts the obstacle on `stack[0]`.

    fn route_rectangle(
        layer: u16,
        datatype: u16,
        min_x: i64,
        min_y: i64,
        max_x: i64,
        max_y: i64,
    ) -> icstudio_project::LayoutShape {
        icstudio_project::LayoutShape {
            layer,
            datatype,
            geometry: icstudio_project::Geometry::Rectangle(
                icstudio_project::Rect::new(min_x, min_y, max_x, max_y).unwrap(),
            ),
        }
    }

    fn route_single_layout() -> icstudio_project::Layout {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        // Two pad shapes under the instance named after the net `out`
        // (centres (50, 50) and (450, 50) in TOP coordinates), with a
        // layer-1 obstacle between them in TOP.
        let leaf = icstudio_project::LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![
                route_rectangle(1, 0, 0, 0, 100, 100),
                route_rectangle(1, 0, 400, 0, 500, 100),
            ],
            instances: Vec::new(),
        };
        let top = icstudio_project::LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![route_rectangle(1, 0, 200, -100, 300, 200)],
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        icstudio_project::Layout {
            name: "route".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    /// `route_single_layout` geometry with the pads buried `leaf_depth`
    /// instance levels below TOP (identity chain; the first instance is
    /// named `out` so the pads keep net `out` as a hierarchy label).
    fn route_deep_layout(leaf_depth: usize) -> icstudio_project::Layout {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        let mut cells = std::collections::BTreeMap::new();
        cells.insert(
            "LEAF".to_string(),
            icstudio_project::LayoutCell {
                name: "LEAF".to_string(),
                shapes: vec![
                    route_rectangle(1, 0, 0, 0, 100, 100),
                    route_rectangle(1, 0, 400, 0, 500, 100),
                ],
                instances: Vec::new(),
            },
        );
        for depth in (1..leaf_depth).rev() {
            let next = if depth + 1 == leaf_depth {
                "LEAF".to_string()
            } else {
                format!("C{}", depth + 1)
            };
            cells.insert(
                format!("C{depth}"),
                icstudio_project::LayoutCell {
                    name: format!("C{depth}"),
                    shapes: Vec::new(),
                    instances: vec![LayoutInstance {
                        name: format!("n{depth}"),
                        cell: next,
                        origin: (0, 0),
                        transform: Transform::R0,
                    }],
                },
            );
        }
        let first = if leaf_depth == 1 {
            "LEAF".to_string()
        } else {
            "C1".to_string()
        };
        cells.insert(
            "TOP".to_string(),
            icstudio_project::LayoutCell {
                name: "TOP".to_string(),
                shapes: vec![route_rectangle(1, 0, 200, -100, 300, 200)],
                instances: vec![LayoutInstance {
                    name: "out".to_string(),
                    cell: first,
                    origin: (0, 0),
                    transform: Transform::R0,
                }],
            },
        );
        icstudio_project::Layout {
            name: "route".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn route_single_schematic() -> icstudio_schematic::Schematic {
        use icstudio_schematic::{DeviceKind, Instance, Schematic};
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "20k",
        )
        .expect("R2");
        Schematic::new("probe")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
    }

    /// GUI `route_layout(false)` verbatim: two pads on layer 10/0
    /// under the instance named `out` (centres (50, 50) and
    /// (450, 50)), with a layer-1/0 obstacle between them in TOP.
    /// The default CLI stack is therefore 10-first (the first
    /// terminal shape's layer) and routes straight across on layer
    /// 10, where the obstacle does not block; selecting layer 1
    /// puts the obstacle on `stack[0]`, so the route must detour
    /// around it on layer 1 or via-hop (either way it carries
    /// layer-1 routed shapes and both terminals).
    fn route_layer_layout() -> icstudio_project::Layout {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        let leaf = icstudio_project::LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![
                route_rectangle(10, 0, 0, 0, 100, 100),
                route_rectangle(10, 0, 400, 0, 500, 100),
            ],
            instances: Vec::new(),
        };
        let top = icstudio_project::LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![route_rectangle(1, 0, 200, -100, 300, 200)],
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        icstudio_project::Layout {
            name: "route".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn route_all_layout() -> icstudio_project::Layout {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        // GUI `route_all_layout`: crossing nets `aaa` (horizontal)
        // and `bbb` (vertical) walled in by TOP rectangles, plus the
        // single-pad `solo` leaf. Pad centres are exact multiples of
        // the 50-DBU routing grid.
        let leaf_a = icstudio_project::LayoutCell {
            name: "LEAF_A".to_string(),
            shapes: vec![
                route_rectangle(1, 0, -250, -50, -150, 50),
                route_rectangle(1, 0, 650, -50, 750, 50),
            ],
            instances: Vec::new(),
        };
        let leaf_b = icstudio_project::LayoutCell {
            name: "LEAF_B".to_string(),
            shapes: vec![
                route_rectangle(1, 0, 200, -450, 300, -350),
                route_rectangle(1, 0, 200, 350, 300, 450),
            ],
            instances: Vec::new(),
        };
        let leaf_solo = icstudio_project::LayoutCell {
            name: "LEAF_SOLO".to_string(),
            shapes: vec![route_rectangle(1, 0, 950, -450, 1050, -350)],
            instances: Vec::new(),
        };
        let top = icstudio_project::LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![
                route_rectangle(1, 0, -300, -550, -250, 550),
                route_rectangle(1, 0, 750, -550, 800, 550),
                route_rectangle(1, 0, -300, -550, 800, -500),
                route_rectangle(1, 0, -300, 500, 800, 550),
            ],
            instances: vec![
                LayoutInstance {
                    name: "aaa".to_string(),
                    cell: "LEAF_A".to_string(),
                    origin: (0, 0),
                    transform: Transform::R0,
                },
                LayoutInstance {
                    name: "bbb".to_string(),
                    cell: "LEAF_B".to_string(),
                    origin: (0, 0),
                    transform: Transform::R0,
                },
                LayoutInstance {
                    name: "solo".to_string(),
                    cell: "LEAF_SOLO".to_string(),
                    origin: (0, 0),
                    transform: Transform::R0,
                },
            ],
        };
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("LEAF_A".to_string(), leaf_a);
        cells.insert("LEAF_B".to_string(), leaf_b);
        cells.insert("LEAF_SOLO".to_string(), leaf_solo);
        cells.insert("TOP".to_string(), top);
        icstudio_project::Layout {
            name: "routeall".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn route_all_schematic() -> icstudio_schematic::Schematic {
        use icstudio_schematic::{DeviceKind, Instance, Schematic};
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["aaa".into(), "bbb".into()],
            "10k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["bbb".into(), "aaa".into()],
            "20k",
        )
        .expect("R2");
        let r3 = Instance::primitive(
            "R3",
            DeviceKind::Resistor,
            vec!["solo".into(), "aaa".into()],
            "30k",
        )
        .expect("R3");
        Schematic::new("routeall")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
            .with_instance(r3)
            .expect("add R3")
    }

    /// Seeds a fresh project holding `layout` (revision 1) and
    /// `schematic` (revision 1), returning its root.
    fn layout_route_project(
        label: &str,
        layout: &icstudio_project::Layout,
        schematic: &icstudio_schematic::Schematic,
    ) -> PathBuf {
        let root = new_commands_project(label);
        icstudio_project::LayoutStore::save(&root, layout).expect("save layout");
        icstudio_schematic::SchematicStore::save(&root, 0, schematic).expect("save schematic");
        root
    }

    fn layout_route_string_array(value: &icstudio_platform::json::JsonValue) -> Vec<String> {
        value
            .as_array()
            .expect("JSON array")
            .iter()
            .map(|entry| entry.as_str().expect("JSON string").to_string())
            .collect()
    }

    /// Routed path segments (`(points, width)`) of a TOP cell's
    /// shapes from index `from`, panicking on any non-path shape.
    fn layout_route_path_segments(
        shapes: &[icstudio_project::LayoutShape],
    ) -> Vec<(Vec<(i64, i64)>, i64)> {
        shapes
            .iter()
            .map(|shape| match &shape.geometry {
                icstudio_project::Geometry::Path { points, width } => (points.clone(), *width),
                other => panic!("route segment is not a path: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn layout_route_builder_emits_consecutive_vias() {
        use icstudio_project::{PreferredDirection, RoutingLayer, ViaSpec};
        fn layer(layer: u16, preferred_direction: PreferredDirection) -> RoutingLayer {
            RoutingLayer {
                layer,
                datatype: 0,
                preferred_direction,
            }
        }
        let options = LayoutRouteOptions {
            width: 40,
            clearance: 30,
            grid: 25,
            via_cost: 7,
            ripup_iterations: 3,
        };

        // One layer: legacy options (empty layers/vias, zero via cost).
        let single = vec![layer(1, PreferredDirection::Horizontal)];
        let built = layout_route_router_options((1, 0), &single, &options);
        assert!(built.layers.is_empty(), "legacy single-layer stack");
        assert_eq!(built.vias, Vec::<ViaSpec>::new());
        assert_eq!(built.via_cost, 0, "typed via cost ignored on one layer");
        assert_eq!((built.layer, built.datatype), (1, 0));

        // Two layers: exactly one via, unchanged from the historical
        // single-pair builder.
        let two = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
        ];
        let built = layout_route_router_options((10, 0), &two, &options);
        assert_eq!(built.layers, two);
        assert_eq!(
            built.vias,
            vec![ViaSpec {
                from_layer: 10,
                to_layer: 11,
                size: 40,
                spacing: 30,
            }]
        );
        assert_eq!(built.via_cost, 7);

        // Three layers: two specs in stack order.
        let three = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
            layer(12, PreferredDirection::Horizontal),
        ];
        let built = layout_route_router_options((10, 0), &three, &options);
        assert_eq!(built.layers, three);
        assert_eq!(
            built.vias,
            vec![
                ViaSpec {
                    from_layer: 10,
                    to_layer: 11,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 11,
                    to_layer: 12,
                    size: 40,
                    spacing: 30,
                },
            ]
        );
        assert_eq!(built.via_cost, 7);

        // Four layers: three specs in stack order.
        let four = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
            layer(12, PreferredDirection::Horizontal),
            layer(13, PreferredDirection::Vertical),
        ];
        let built = layout_route_router_options((10, 0), &four, &options);
        assert_eq!(built.layers, four);
        assert_eq!(
            built.vias,
            vec![
                ViaSpec {
                    from_layer: 10,
                    to_layer: 11,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 11,
                    to_layer: 12,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 12,
                    to_layer: 13,
                    size: 40,
                    spacing: 30,
                },
            ]
        );
        assert_eq!(built.via_cost, 7);
        assert_eq!(
            (built.width, built.clearance, built.grid),
            (40, 30, 25),
            "typed values carried through"
        );
        assert_eq!(built.max_ripup_iterations, 3);
    }

    #[test]
    fn layout_route_layer_value_grammar() {
        // Bare layer number and explicit pair, including the `u16`
        // bounds of the model ranges.
        assert_eq!(
            parse_layout_route_layer("1"),
            Ok(LayoutRouteLayerSelection::Layer(1))
        );
        assert_eq!(
            parse_layout_route_layer("0"),
            Ok(LayoutRouteLayerSelection::Layer(0))
        );
        assert_eq!(
            parse_layout_route_layer("1/0"),
            Ok(LayoutRouteLayerSelection::Pair(1, 0))
        );
        assert_eq!(
            parse_layout_route_layer("10/20"),
            Ok(LayoutRouteLayerSelection::Pair(10, 20))
        );
        assert_eq!(
            parse_layout_route_layer("65535/65535"),
            Ok(LayoutRouteLayerSelection::Pair(65535, 65535))
        );
        assert_eq!(
            parse_layout_route_layer("01"),
            Ok(LayoutRouteLayerSelection::Layer(1))
        );
        // Everything else is malformed: empty or non-digit
        // components, extra separators, negatives, and numbers
        // outside the `u16` layer/datatype range.
        for text in [
            "",
            "abc",
            "1/",
            "/1",
            "/",
            "1/2/3",
            "-1",
            "1/-1",
            "1.5",
            "1/a",
            "a/1",
            "65536",
            "1/65536",
            "999999999999999999999",
        ] {
            assert_eq!(
                parse_layout_route_layer(text),
                Err(()),
                "value '{text}' must be malformed"
            );
        }
    }

    #[test]
    fn layout_route_stack_selected_layer_resolution_and_absent_errors() {
        use icstudio_project::PreferredDirection;
        fn stack_pairs(stack: &[icstudio_project::RoutingLayer]) -> Vec<(u16, u16)> {
            stack
                .iter()
                .map(|entry| (entry.layer, entry.datatype))
                .collect()
        }
        fn stack_layout(shapes: Vec<icstudio_project::LayoutShape>) -> icstudio_project::Layout {
            let mut cells = std::collections::BTreeMap::new();
            cells.insert(
                "TOP".to_string(),
                icstudio_project::LayoutCell {
                    name: "TOP".to_string(),
                    shapes,
                    instances: Vec::new(),
                },
            );
            icstudio_project::Layout {
                name: "stack".to_string(),
                dbu_in_meters: 1e-9,
                top: "TOP".to_string(),
                cells,
            }
        }
        // GUI `routing_stack` fixture: layer 68 carries datatypes 0
        // and 20; the stack is capped at four including the first
        // pair, so 72/0 falls off an unselected-first stack.
        let layout = stack_layout(vec![
            route_rectangle(68, 0, 0, 0, 10, 10),
            route_rectangle(68, 20, 20, 0, 30, 10),
            route_rectangle(69, 20, 40, 0, 50, 10),
            route_rectangle(70, 20, 60, 0, 70, 10),
            route_rectangle(71, 20, 80, 0, 90, 10),
            route_rectangle(72, 0, 100, 0, 110, 10),
        ]);

        // Explicit pair first: its datatype wins on layer 68 (the
        // 68/0 entry is deduplicated away), remainder sorted and
        // capped at four.
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Pair(68, 20)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(68, 20), (69, 20), (70, 20), (71, 20)]
        );
        assert_eq!(
            stack
                .iter()
                .map(|entry| entry.preferred_direction)
                .collect::<Vec<_>>(),
            vec![
                PreferredDirection::Horizontal,
                PreferredDirection::Vertical,
                PreferredDirection::Horizontal,
                PreferredDirection::Vertical,
            ]
        );

        // Bare layer number first: resolved to the smallest
        // datatype present for that layer.
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(69)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(69, 20), (68, 0), (70, 20), (71, 20)]
        );
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(68)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(stack_pairs(&stack)[0], (68, 0));

        // No selection: the fallback (first terminal shape) pair is
        // first, byte-identical to the historical derivation.
        let stack = layout_route_stack(&layout, None, (70, 20)).expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(70, 20), (68, 0), (69, 20), (71, 20)]
        );

        // Absent selections are the named GUI-shaped errors: a bare
        // layer number with no present pair, an explicit pair with
        // no present occurrence (even though its layer number is
        // present with other datatypes), and an empty layout.
        let error = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(99)),
            (70, 20),
        )
        .unwrap_err();
        assert!(
            error.contains("layout route: layer 99 is absent from layout 'stack'"),
            "{error}"
        );
        assert!(
            error.contains("no routing stack including it can be built"),
            "{error}"
        );
        assert!(error.contains("present: 68/0, 68/20, 69/20"), "{error}");
        let error = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Pair(68, 7)),
            (70, 20),
        )
        .unwrap_err();
        assert!(
            error.contains("layout route: layer 68/7 is absent from layout 'stack'"),
            "{error}"
        );
        let empty = stack_layout(Vec::new());
        let error = layout_route_stack(&empty, Some(LayoutRouteLayerSelection::Layer(1)), (70, 20))
            .unwrap_err();
        assert!(
            error.contains("layout route: layer 1 is absent from layout 'stack'"),
            "{error}"
        );
        assert!(error.contains("no shapes"), "{error}");
    }

    #[test]
    fn layout_route_layer_selects_stack_zero_from_disk() {
        // Each case runs in its own fresh project over the same
        // `route_layer_layout` fixture (pads on 10/0, obstacle on
        // 1/0): default routes straight on layer 10; selecting
        // layer 1 (bare or explicit) puts the obstacle on
        // `stack[0]`, so the committed route carries layer-1 shapes
        // and both terminals instead.
        let cases: Vec<(&str, Vec<&str>, bool)> = vec![
            ("cliroutelayerdefault", vec![], false),
            ("cliroutelayerbare", vec!["--layer", "1"], true),
            ("cliroutelayerpair", vec!["--layer", "1/0"], true),
        ];
        for (label, extra, selected) in &cases {
            let root =
                layout_route_project(label, &route_layer_layout(), &route_single_schematic());
            let path = root.to_string_lossy().to_string();
            let mut argv: Vec<&str> = vec![
                "layout",
                "route",
                "--path",
                &path,
                "--name",
                "route",
                "--schematic",
                "probe",
                "--net",
                "out",
            ];
            argv.extend(extra.iter().copied());
            let (status, out, err) = run_capture(&argv);
            assert_eq!(status, 0, "{argv:?}: {err}");
            let reported = summary(&out);
            assert_eq!(
                layout_route_string_array(reported.get("routed").expect("routed")),
                ["out"],
                "{argv:?}: {out}"
            );
            assert_eq!(
                reported.get("revision").and_then(|value| value.as_i64()),
                Some(2),
                "{argv:?}: {out}"
            );

            // Verified from disk: exactly one new revision.
            let (on_disk, revision) =
                icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
            assert_eq!(revision, 2, "{argv:?}: routing commits one revision");
            let top = &on_disk.cells["TOP"];
            assert_eq!(
                top.shapes[0].geometry,
                route_rectangle(1, 0, 200, -100, 300, 200).geometry,
                "{argv:?}: the obstacle shape is unchanged"
            );
            let routed = &top.shapes[1..];
            assert_eq!(
                reported.get("shapesAdded").and_then(|value| value.as_i64()),
                Some(routed.len() as i64),
                "{argv:?}: shapesAdded counts the committed shapes: {out}"
            );
            if *selected {
                // The obstacle sits on `stack[0]`: the route cannot
                // be the default single straight run on layer 10.
                assert!(
                    routed
                        .iter()
                        .any(|shape| (shape.layer, shape.datatype) == (1, 0)),
                    "{argv:?}: selected layer 1 shapes committed: {routed:?}"
                );
                let mut points: Vec<(i64, i64)> = Vec::new();
                for shape in routed {
                    assert_eq!(shape.datatype, 0, "{argv:?}: {shape:?}");
                    match &shape.geometry {
                        icstudio_project::Geometry::Path { points: pts, width } => {
                            assert_eq!(*width, 20, "{argv:?}: default width");
                            points.extend(pts.iter().copied());
                        }
                        icstudio_project::Geometry::Rectangle(_) => {}
                        other => panic!("{argv:?}: unexpected routed geometry: {other:?}"),
                    }
                }
                assert!(
                    points.contains(&(50, 50)) && points.contains(&(450, 50)),
                    "{argv:?}: both terminals routed: {points:?} in {routed:?}"
                );
            } else {
                // Default derivation: the first terminal shape is
                // on layer 10, the obstacle on layer 1 does not
                // block layer 10, and the route is the single
                // straight run across.
                for shape in routed {
                    assert_eq!(
                        (shape.layer, shape.datatype),
                        (10, 0),
                        "{argv:?}: on the first terminal shape's layer: {shape:?}"
                    );
                }
                let segments = layout_route_path_segments(routed);
                assert_eq!(
                    segments,
                    vec![(vec![(50, 50), (450, 50)], 20)],
                    "{argv:?}: straight across on layer 10"
                );
            }
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn layout_route_absent_selected_layer_errors_without_a_revision() {
        let root = layout_route_project(
            "cliroutelayerabsent",
            &route_layer_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();
        // (selected value, expected substring naming it)
        for (value, expected) in [
            ("99", "layout route: layer 99 is absent from layout 'route'"),
            (
                "99/0",
                "layout route: layer 99/0 is absent from layout 'route'",
            ),
            // Layer 1 is present (with datatype 0) but the exact
            // pair 1/99 is not: the GUI exact-pair check.
            (
                "1/99",
                "layout route: layer 1/99 is absent from layout 'route'",
            ),
        ] {
            let (status, out, err) = run_capture(&[
                "layout",
                "route",
                "--path",
                &path,
                "--name",
                "route",
                "--schematic",
                "probe",
                "--net",
                "out",
                "--layer",
                value,
            ]);
            assert_eq!(status, 1, "--layer {value}: {out}");
            assert!(out.is_empty(), "--layer {value}: {out}");
            assert!(err.contains(expected), "--layer {value}: {err}");
            assert!(
                err.contains("no routing stack including it can be built"),
                "--layer {value}: {err}"
            );
            assert!(
                err.contains("present: 1/0, 10/0"),
                "--layer {value}: present pairs named: {err}"
            );
        }
        // Nothing was routed or written by any absent selection.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 1, "no revision change on absent selections");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_malformed_layer_values_are_usage_errors_without_a_revision() {
        let root = layout_route_project(
            "cliroutelayerbad",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();
        for value in [
            "", "abc", "1/", "/1", "1/2/3", "-1", "1/-1", "1.5", "1/a", "65536", "1/65536",
        ] {
            let (status, out, err) = run_capture(&[
                "layout",
                "route",
                "--path",
                &path,
                "--name",
                "route",
                "--schematic",
                "probe",
                "--net",
                "out",
                "--layer",
                value,
            ]);
            assert_eq!(status, 1, "--layer '{value}' unexpectedly succeeded: {out}");
            assert!(out.is_empty(), "--layer '{value}': {out}");
            assert!(
                err.starts_with("icstudio: --layer requires LAYER[/DATATYPE]"),
                "--layer '{value}': {err}"
            );
            assert!(
                err.contains(&format!("found '{value}'")),
                "--layer '{value}' not echoed: {err}"
            );
            assert!(
                err.contains("layout route --path PATH"),
                "--layer '{value}': usage text missing: {err}"
            );
        }
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(
            revision, 1,
            "no revision change on malformed --layer values"
        );
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_net_commits_one_revision_with_default_width() {
        let root = layout_route_project(
            "cliroute",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();

        // No numeric options: the GUI defaults apply (width 20).
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        let reported = summary(&out);
        assert_eq!(
            reported.get("layout").and_then(|value| value.as_str()),
            Some("route")
        );
        assert_eq!(
            reported.get("schematic").and_then(|value| value.as_str()),
            Some("probe")
        );
        assert_eq!(
            reported.get("mode").and_then(|value| value.as_str()),
            Some("net")
        );
        assert_eq!(
            reported.get("net").and_then(|value| value.as_str()),
            Some("out")
        );
        assert_eq!(
            layout_route_string_array(reported.get("routed").expect("routed")),
            ["out"]
        );
        assert_eq!(
            layout_route_string_array(reported.get("skipped").expect("skipped")),
            Vec::<String>::new()
        );
        assert_eq!(
            reported
                .get("failed")
                .and_then(|value| value.as_array())
                .map(|entries| entries.len()),
            Some(0)
        );
        assert_eq!(
            reported.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );
        assert_eq!(
            reported.get("shapesAdded").and_then(|value| value.as_i64()),
            Some(3)
        );

        // Verified from disk: exactly one new revision, carrying the
        // three-run detour on layer 1 at the default width 20.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 2, "routing commits exactly one revision");
        let top = &on_disk.cells["TOP"];
        assert_eq!(top.shapes.len(), 4, "obstacle plus three route runs");
        assert_eq!(
            top.shapes[0].geometry,
            route_rectangle(1, 0, 200, -100, 300, 200).geometry
        );
        for shape in &top.shapes[1..] {
            assert_eq!(
                (shape.layer, shape.datatype),
                (1, 0),
                "on the terminal layer"
            );
        }
        let segments = layout_route_path_segments(&top.shapes[1..]);
        let mut points: Vec<(i64, i64)> = Vec::new();
        let mut total_length: i64 = 0;
        for (segment, width) in &segments {
            assert_eq!(*width, 20, "the default width with no options typed");
            assert_eq!(segment.len(), 2, "one straight run per segment");
            points.extend(segment.iter().copied());
            for pair in segment.windows(2) {
                total_length += (pair[0].0 - pair[1].0).abs() + (pair[0].1 - pair[1].1).abs();
                // No segment comes within the router margin of the
                // obstacle (200,-100)-(300,200) expanded by clearance
                // 20 plus half the width 10.
                let (min_x, max_x) = (pair[0].0.min(pair[1].0), pair[0].0.max(pair[1].0));
                let (min_y, max_y) = (pair[0].1.min(pair[1].1), pair[0].1.max(pair[1].1));
                assert!(
                    max_x < 170 || min_x > 330 || max_y < -130 || min_y > 230,
                    "segment {pair:?} violates obstacle clearance"
                );
            }
        }
        assert_eq!(total_length, 800, "400 across plus a 200 detour each way");
        assert!(
            points.contains(&(50, 50)),
            "first snapped terminal: {points:?}"
        );
        assert!(
            points.contains(&(450, 50)),
            "second snapped terminal: {points:?}"
        );
        assert!(
            points.iter().any(|point| point.1 >= 250 || point.1 <= -150),
            "route detours north or south of the obstacle: {points:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_flatten_depth_twelve_shape_and_sixteen_cap() {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        assert_eq!(ROUTE_FLATTEN_MAX_DEPTH, 16);
        // Chain C0 (top) -> ... -> C19, one shape per cell: flattening
        // stops descending at depth 16 (silent truncation, as at the old
        // bound of 8), so shapes at depths 17..=19 never appear, while
        // the depth-12 shape (past the old bound) does.
        let mut cells = std::collections::BTreeMap::new();
        for depth in 0..=19 {
            let instances = if depth < 19 {
                vec![LayoutInstance {
                    name: "next".to_string(),
                    cell: format!("C{}", depth + 1),
                    origin: (0, 0),
                    transform: Transform::R0,
                }]
            } else {
                Vec::new()
            };
            cells.insert(
                format!("C{depth}"),
                icstudio_project::LayoutCell {
                    name: format!("C{depth}"),
                    shapes: vec![route_rectangle(1, 0, 0, 0, 10, 10)],
                    instances,
                },
            );
        }
        let layout = icstudio_project::Layout {
            name: "deep".to_string(),
            dbu_in_meters: 1e-9,
            top: "C0".to_string(),
            cells,
        };
        let flat = flatten_route_shapes(&layout);
        assert_eq!(flat.len(), 17, "depths 0..=16 only");
        assert!(
            flat.iter().any(|shape| shape.instance_path.len() == 12),
            "depth-12 shape (past the old bound of 8) is flattened"
        );
        assert_eq!(
            flat.last()
                .expect("deepest flattened shape")
                .instance_path
                .len(),
            16
        );
        assert!(flat.iter().all(|shape| shape.instance_path.len() <= 16));
    }

    #[test]
    fn layout_route_flatten_shape_cap_emits_exact_prefix_and_stops() {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        assert_eq!(ROUTE_FLATTEN_MAX_SHAPES, 1_000_000);
        fn instance(name: &str, cell: &str) -> LayoutInstance {
            LayoutInstance {
                name: name.to_string(),
                cell: cell.to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }
        }
        fn leaf(name: &str, xs: [i64; 2]) -> icstudio_project::LayoutCell {
            icstudio_project::LayoutCell {
                name: name.to_string(),
                shapes: xs
                    .iter()
                    .map(|&x| route_rectangle(1, 0, x, 0, x + 10, 10))
                    .collect(),
                instances: Vec::new(),
            }
        }
        fn flattened_keys(flat: &[FlatRouteShape]) -> Vec<(Vec<String>, usize, (i64, i64))> {
            flat.iter()
                .map(|shape| (shape.instance_path.clone(), shape.shape_index, shape.center))
                .collect()
        }
        // Deterministic visit order: TOP shapes first, then instance
        // `a`'s leaf shapes, then instance `b`'s leaf shapes.
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("LEAF_A".to_string(), leaf("LEAF_A", [200, 300]));
        cells.insert("LEAF_B".to_string(), leaf("LEAF_B", [400, 500]));
        cells.insert(
            "TOP".to_string(),
            icstudio_project::LayoutCell {
                name: "TOP".to_string(),
                shapes: vec![
                    route_rectangle(1, 0, 0, 0, 10, 10),
                    route_rectangle(1, 0, 100, 0, 110, 10),
                ],
                instances: vec![instance("a", "LEAF_A"), instance("b", "LEAF_B")],
            },
        );
        let layout = icstudio_project::Layout {
            name: "capped".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        let all: Vec<(Vec<String>, usize, (i64, i64))> = vec![
            (Vec::new(), 0, (5, 5)),
            (Vec::new(), 1, (105, 5)),
            (vec!["a".to_string()], 0, (205, 5)),
            (vec!["a".to_string()], 1, (305, 5)),
            (vec!["b".to_string()], 0, (405, 5)),
            (vec!["b".to_string()], 1, (505, 5)),
        ];
        assert_eq!(
            flattened_keys(&flatten_route_shapes(&layout)),
            all,
            "uncapped (default-cap) walk emits every shape in visit order"
        );
        assert_eq!(
            flattened_keys(&flatten_route_shapes_with_cap(&layout, 100)),
            all,
            "a cap above the shape count emits every shape"
        );
        for cap in [1_usize, 3, 4, 5] {
            assert_eq!(
                flattened_keys(&flatten_route_shapes_with_cap(&layout, cap)),
                all[..cap],
                "cap {cap} emits exactly the first {cap} shapes in visit order and stops"
            );
        }
        assert!(
            flatten_route_shapes_with_cap(&layout, 0).is_empty(),
            "cap 0 emits nothing"
        );
    }

    #[test]
    fn layout_route_flatten_visit_cap_bounds_shapeless_branching() {
        use icstudio_project::{Instance as LayoutInstance, Transform};
        fn instance(name: &str, cell: &str) -> LayoutInstance {
            LayoutInstance {
                name: name.to_string(),
                cell: cell.to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }
        }
        fn cell(name: &str, instances: Vec<LayoutInstance>) -> icstudio_project::LayoutCell {
            icstudio_project::LayoutCell {
                name: name.to_string(),
                shapes: Vec::new(),
                instances,
            }
        }
        // Branching shape-less subtree ahead of the shaped leaf:
        // visiting TOP, BRANCH, then EMPTY via `l` and EMPTY via
        // `r` (depth 2) is four visits, all shape-less, after
        // which TOP's second instance `s` would be the fifth
        // visit. The shape budget is untouched by this subtree
        // (zero shapes considered), so only the visit budget can
        // stop the walk before `s`.
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("EMPTY".to_string(), cell("EMPTY", Vec::new()));
        cells.insert(
            "BRANCH".to_string(),
            cell(
                "BRANCH",
                vec![instance("l", "EMPTY"), instance("r", "EMPTY")],
            ),
        );
        cells.insert(
            "SHAPE_LEAF".to_string(),
            icstudio_project::LayoutCell {
                name: "SHAPE_LEAF".to_string(),
                shapes: vec![route_rectangle(1, 0, 0, 0, 10, 10)],
                instances: Vec::new(),
            },
        );
        cells.insert(
            "TOP".to_string(),
            cell(
                "TOP",
                vec![instance("b", "BRANCH"), instance("s", "SHAPE_LEAF")],
            ),
        );
        let layout = icstudio_project::Layout {
            name: "visit-capped".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        // Cap 4 exhausts the visit budget on the shape-less
        // branching subtree: the walk terminates without
        // descending to `s`, so the shaped leaf's shape never
        // appears even though no shape was ever considered.
        assert!(
            flatten_route_shapes_with_cap(&layout, 4).is_empty(),
            "visit cap 4 is exhausted by TOP/BRANCH/EMPTY/EMPTY before the shaped leaf"
        );
        // Cap 5 allows the fifth visit: the entry check passes
        // (4 visits and 0 shapes against a cap of 5), the leaf is
        // visited, and its shape is emitted subject to the shape
        // budget. This control proves the fixture would otherwise
        // descend past the shape-less subtree to the shape.
        let flat = flatten_route_shapes_with_cap(&layout, 5);
        assert_eq!(flat.len(), 1, "cap 5 reaches the shaped leaf");
        assert_eq!(flat[0].instance_path, vec!["s".to_string()]);
        assert_eq!(flat[0].defining_cell, "SHAPE_LEAF");
        assert_eq!(flat[0].center, (5, 5));
    }

    #[test]
    fn layout_route_net_buried_at_depth_twelve_routes() {
        let root = layout_route_project(
            "cliroutedeep12",
            &route_deep_layout(12),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        let reported = summary(&out);
        assert_eq!(
            layout_route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "net whose pads sit at depth 12 routes"
        );
        assert_eq!(
            layout_route_string_array(reported.get("skipped").expect("skipped")),
            Vec::<String>::new()
        );
        assert_eq!(
            reported.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );
        // Same geometry as `route_single_layout`, so the same detour.
        assert_eq!(
            reported.get("shapesAdded").and_then(|value| value.as_i64()),
            Some(3)
        );
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 2, "routing commits exactly one revision");
        let top = &on_disk.cells["TOP"];
        assert_eq!(top.shapes.len(), 4, "obstacle plus three route runs");
        let segments = layout_route_path_segments(&top.shapes[1..]);
        let points: Vec<(i64, i64)> = segments
            .iter()
            .flat_map(|(points, _)| points.iter().copied())
            .collect();
        assert!(points.contains(&(50, 50)), "first terminal: {points:?}");
        assert!(points.contains(&(450, 50)), "second terminal: {points:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_all_ripup_routes_both_nets_in_one_revision() {
        let root = layout_route_project("clirouteall", &route_all_layout(), &route_all_schematic());
        let path = root.to_string_lossy().to_string();

        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "routeall",
            "--schematic",
            "routeall",
            "--all",
            "--ripup",
            "3",
        ]);
        assert_eq!(status, 0, "{err}");
        let reported = summary(&out);
        assert_eq!(
            reported.get("layout").and_then(|value| value.as_str()),
            Some("routeall")
        );
        assert_eq!(
            reported.get("mode").and_then(|value| value.as_str()),
            Some("all")
        );
        assert!(
            reported.get("net").is_none(),
            "the net member is single-mode only: {out}"
        );
        assert_eq!(
            layout_route_string_array(reported.get("routed").expect("routed")),
            ["aaa", "bbb"]
        );
        assert_eq!(
            layout_route_string_array(reported.get("skipped").expect("skipped")),
            ["solo"]
        );
        assert_eq!(
            reported
                .get("failed")
                .and_then(|value| value.as_array())
                .map(|entries| entries.len()),
            Some(0)
        );
        assert_eq!(
            reported.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );

        // Verified from disk: one revision, both nets' shapes.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "routeall").expect("reopen");
        assert_eq!(revision, 2, "routing commits exactly one revision");
        let routed = &on_disk.cells["TOP"].shapes[4..];
        assert!(!routed.is_empty(), "route shapes were committed");
        assert_eq!(
            reported.get("shapesAdded").and_then(|value| value.as_i64()),
            Some(routed.len() as i64)
        );
        let mut segments: Vec<Vec<(i64, i64)>> = Vec::new();
        let mut endpoints: std::collections::BTreeSet<(i64, i64)> =
            std::collections::BTreeSet::new();
        for shape in routed {
            assert_eq!((shape.layer, shape.datatype), (1, 0));
            let (points, width) = layout_route_path_segments(std::slice::from_ref(shape))
                .into_iter()
                .next()
                .expect("one segment");
            assert_eq!(width, 20, "the default width");
            assert_eq!(points.len(), 2, "one straight run per segment");
            endpoints.extend(points.iter().copied());
            segments.push(points);
        }
        // `bbb` routed straight -- only possible after rip-up
        // removed the straight `aaa` wire that blocked it.
        assert!(
            segments.iter().any(|points| {
                (points[0] == (250, -400) && points[1] == (250, 400))
                    || (points[0] == (250, 400) && points[1] == (250, -400))
            }),
            "bbb straight vertical run: {segments:?}"
        );
        // `aaa` detoured around `bbb`: both terminals present, a
        // detour lane point at |y| = 450, and no horizontal run
        // crosses bbb's line at y = 0.
        for terminal in [(-200, 0), (700, 0), (250, -400), (250, 400)] {
            assert!(
                endpoints.contains(&terminal),
                "terminal {terminal:?}: {endpoints:?}"
            );
        }
        assert!(
            endpoints.iter().any(|point| point.1.abs() == 450),
            "aaa detour lane: {endpoints:?}"
        );
        for points in &segments {
            let crosses = points[0].1 == 0
                && points[1].1 == 0
                && points[0].0.min(points[1].0) < 250
                && points[0].0.max(points[1].0) > 250;
            assert!(!crosses, "aaa must not cross bbb at y=0: {points:?}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_all_partial_failure_commits_successes_and_reports_failed() {
        let root = layout_route_project(
            "cliroutepartial",
            &route_all_layout(),
            &route_all_schematic(),
        );
        let path = root.to_string_lossy().to_string();

        // Rip-up defaults to 0: `aaa` succeeds, `bbb` fails; the one
        // success still commits exactly one revision and the failure
        // is reported in the JSON (partial success, like the GUI).
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "routeall",
            "--schematic",
            "routeall",
            "--all",
        ]);
        assert_eq!(status, 0, "{err}");
        let reported = summary(&out);
        assert_eq!(
            layout_route_string_array(reported.get("routed").expect("routed")),
            ["aaa"]
        );
        assert_eq!(
            layout_route_string_array(reported.get("skipped").expect("skipped")),
            ["solo"]
        );
        let failed = reported
            .get("failed")
            .and_then(|value| value.as_array())
            .expect("failed array");
        assert_eq!(failed.len(), 1, "{out}");
        assert_eq!(
            failed[0].get("net").and_then(|value| value.as_str()),
            Some("bbb")
        );
        let error = failed[0]
            .get("error")
            .and_then(|value| value.as_str())
            .expect("failed error");
        assert!(
            error.contains("no route between terminal"),
            "bbb failure reason: {error}"
        );
        assert_eq!(
            reported.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );

        // Verified from disk: exactly one revision carrying only
        // `aaa`'s straight run.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "routeall").expect("reopen");
        assert_eq!(revision, 2, "partial success commits exactly one revision");
        let routed = &on_disk.cells["TOP"].shapes[4..];
        assert_eq!(routed.len(), 1, "only the aaa straight run: {routed:?}");
        let segments = layout_route_path_segments(routed);
        assert_eq!(segments[0].1, 20);
        let endpoints: std::collections::BTreeSet<(i64, i64)> =
            segments[0].0.iter().copied().collect();
        assert_eq!(
            endpoints,
            [(-200, 0), (700, 0)]
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_unknown_net_and_artifacts_error_without_a_revision() {
        let root = layout_route_project(
            "clirouteunknown",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();

        // Unknown net: no associated shapes, so zero distinct
        // terminals; the error names the net and the count.
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "missingnet",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("layout route: net 'missingnet'"),
            "net not named: {err}"
        );
        assert!(err.contains("found 0"), "terminal count not named: {err}");

        // Unknown layout and schematic keep the existing named errors.
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "missinglayout",
            "--schematic",
            "probe",
            "--net",
            "out",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown layout 'missinglayout'"), "{err}");
        assert!(
            err.contains("available: route"),
            "available layouts named: {err}"
        );

        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "missing",
            "--net",
            "out",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown schematic 'missing'"), "{err}");
        assert!(
            err.contains("available: probe"),
            "available schematics named: {err}"
        );

        // Nothing was committed by any of the failures.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 1, "no revision change on named errors");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
        let _ = std::fs::remove_dir_all(root);

        // A net with exactly one associated shape centre is the
        // found-1 form of the same named error, in single mode.
        let root =
            layout_route_project("cliroutesolo", &route_all_layout(), &route_all_schematic());
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "routeall",
            "--schematic",
            "routeall",
            "--net",
            "solo",
        ]);
        assert_eq!(status, 1);
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("layout route: net 'solo'"), "{err}");
        assert!(err.contains("found 1"), "{err}");
        let (_, revision) = icstudio_project::LayoutStore::open(&root, "routeall").expect("reopen");
        assert_eq!(revision, 1, "no revision change on a single-terminal net");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_invalid_options_are_usage_errors_without_a_revision() {
        let root = layout_route_project(
            "clirouteinvalid",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();
        let base: [&str; 8] = [
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
        ];
        // (extra arguments, expected substring of the usage error)
        let cases: Vec<(Vec<&str>, &str)> = vec![
            (vec![], "layout route requires --net NAME or --all"),
            (vec!["--net", "out", "--all"], "not both"),
            (
                vec!["--net", "out", "--width", "0"],
                "--width must be positive",
            ),
            (
                vec!["--net", "out", "--width", "-1"],
                "--width must be positive",
            ),
            (
                vec!["--net", "out", "--width", "abc"],
                "--width requires a positive integer",
            ),
            (
                vec!["--net", "out", "--clearance", "0"],
                "--clearance must be positive",
            ),
            (
                vec!["--net", "out", "--clearance", "x"],
                "--clearance requires a positive integer",
            ),
            (
                vec!["--net", "out", "--grid", "0"],
                "--grid must be positive",
            ),
            (
                vec!["--net", "out", "--grid", "-2"],
                "--grid must be positive",
            ),
            (
                vec!["--net", "out", "--grid", "1.5"],
                "--grid requires a positive integer",
            ),
            (
                vec!["--net", "out", "--via-cost", "-1"],
                "--via-cost must be non-negative",
            ),
            (
                vec!["--net", "out", "--via-cost", "1.5"],
                "--via-cost requires a non-negative integer",
            ),
            (
                vec!["--net", "out", "--ripup", "-1"],
                "--ripup requires a non-negative integer",
            ),
            (vec!["--net", "out", "--bogus"], "unexpected arguments"),
        ];
        for (extra, expected) in &cases {
            let mut argv: Vec<&str> = base.to_vec();
            argv.extend(extra.iter().copied());
            let (status, out, err) = run_capture(&argv);
            assert_eq!(status, 1, "{argv:?} unexpectedly succeeded: {out}");
            assert!(out.is_empty(), "{argv:?}: {out}");
            assert!(
                err.starts_with("icstudio: "),
                "{argv:?}: not a named CLI error: {err}"
            );
            assert!(
                err.contains(expected),
                "{argv:?}: expected '{expected}' in: {err}"
            );
            assert!(
                err.contains("layout route --path PATH"),
                "{argv:?}: usage text missing: {err}"
            );
        }

        // Nothing was committed by any of the usage failures.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 1, "no revision change on usage errors");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
        let _ = std::fs::remove_dir_all(root);
    }

    fn write_route_workspace_session(root: &Path, text: &str) {
        let workspace_path = root.join(".icstudio").join("workspace.json");
        std::fs::create_dir_all(workspace_path.parent().expect("workspace parent")).unwrap();
        std::fs::write(&workspace_path, text).unwrap();
    }

    #[test]
    fn layout_route_workspace_router_options_parser_mirrors_workspace_semantics() {
        fn parse_object(text: &str) -> Result<WorkspaceRouterOptions, String> {
            let value = icstudio_platform::json::parse(text).expect("JSON fixture");
            parse_workspace_router_options(&value)
        }
        // Absent `grid` in an otherwise-present object loads as the
        // documented default 50 (the workspace parser's backward-
        // compatible case); via cost and rip-up iterations may be zero.
        assert_eq!(
            parse_object(r#"{"width":40,"clearance":30,"viaCost":0,"maxRipupIterations":0}"#)
                .unwrap(),
            WorkspaceRouterOptions {
                width: 40,
                clearance: 30,
                grid: 50,
                via_cost: 0,
                max_ripup_iterations: 0,
            }
        );
        assert_eq!(ROUTE_DEFAULT_GRID_DBU, 50);
        assert_eq!(
            parse_object(
                r#"{"width":40,"clearance":30,"grid":25,"viaCost":7,"maxRipupIterations":3}"#
            )
            .unwrap()
            .grid,
            25,
            "a present grid is preserved"
        );
        // The workspace parser's exact error wordings for shared cases.
        for (text, expected) in [
            ("7", "routerOptions is not an object"),
            (
                r#"{"clearance":30,"grid":25,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions is missing width",
            ),
            (
                r#"{"width":"40","clearance":30,"grid":25,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.width is not a non-negative integer",
            ),
            (
                r#"{"width":-1,"clearance":30,"grid":25,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.width is not a non-negative integer",
            ),
            (
                r#"{"width":0,"clearance":30,"grid":25,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.width must be positive",
            ),
            (
                r#"{"width":40,"clearance":0,"grid":25,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.clearance must be positive",
            ),
            (
                r#"{"width":40,"clearance":30,"grid":0,"viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.grid must be positive",
            ),
            (
                r#"{"width":40,"clearance":30,"grid":"25","viaCost":7,"maxRipupIterations":3}"#,
                "routerOptions.grid is not a non-negative integer",
            ),
            (
                r#"{"width":40,"clearance":30,"grid":25,"maxRipupIterations":3}"#,
                "routerOptions is missing viaCost",
            ),
        ] {
            assert_eq!(parse_object(text).unwrap_err(), expected, "{text}");
        }
    }

    #[test]
    fn layout_route_defaults_from_workspace_router_options_and_flag_overrides() {
        // Workspace width 40 with no flags: the routed shapes
        // committed to disk carry width 40.
        let root = layout_route_project(
            "clirouteworkspace",
            &route_single_layout(),
            &route_single_schematic(),
        );
        write_route_workspace_session(
            &root,
            r#"{"routerOptions":{"width":40,"clearance":20,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
        );
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        let reported = summary(&out);
        assert_eq!(
            layout_route_string_array(reported.get("routed").expect("routed")),
            ["out"]
        );
        assert_eq!(
            reported.get("revision").and_then(|value| value.as_i64()),
            Some(2)
        );
        // The output is unchanged by design: no `optionsSource` member,
        // keeping legacy byte-identity when no session file applies.
        assert!(
            reported.get("optionsSource").is_none(),
            "no optionsSource member: {out}"
        );
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 2, "routing commits exactly one revision");
        let segments = layout_route_path_segments(&on_disk.cells["TOP"].shapes[1..]);
        assert!(!segments.is_empty(), "route segments committed");
        assert!(
            segments.iter().all(|(_, width)| *width == 40),
            "workspace width 40 on disk: {segments:?}"
        );
        let points: Vec<(i64, i64)> = segments
            .iter()
            .flat_map(|(segment, _)| segment.iter().copied())
            .collect();
        assert!(
            points.contains(&(50, 50)) && points.contains(&(450, 50)),
            "both terminals routed: {points:?}"
        );
        let _ = std::fs::remove_dir_all(root);

        // An explicit --width overrides the workspace width.
        let root = layout_route_project(
            "clirouteworkspaceexplicit",
            &route_single_layout(),
            &route_single_schematic(),
        );
        write_route_workspace_session(
            &root,
            r#"{"routerOptions":{"width":40,"clearance":20,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
        );
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
            "--width",
            "30",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        let (on_disk, _) = icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        let segments = layout_route_path_segments(&on_disk.cells["TOP"].shapes[1..]);
        assert!(!segments.is_empty(), "route segments committed");
        assert!(
            segments.iter().all(|(_, width)| *width == 30),
            "explicit width 30 wins over workspace 40: {segments:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_workspace_absent_or_null_router_options_use_defaults() {
        // `{}` also pins the extraction-only deviation: no
        // schemaVersion or dock validation, only the one key. (The
        // missing-file case is the existing default-width test above,
        // which creates no workspace file at all.)
        for (label, text) in [
            ("cliroutewoabsent", "{}"),
            ("cliroutewoanull", r#"{"routerOptions":null}"#),
        ] {
            let root =
                layout_route_project(label, &route_single_layout(), &route_single_schematic());
            write_route_workspace_session(&root, text);
            let path = root.to_string_lossy().to_string();
            let (status, out, err) = run_capture(&[
                "layout",
                "route",
                "--path",
                &path,
                "--name",
                "route",
                "--schematic",
                "probe",
                "--net",
                "out",
            ]);
            assert_eq!(status, 0, "{text}: {err}");
            assert_eq!(
                summary(&out)
                    .get("revision")
                    .and_then(|value| value.as_i64()),
                Some(2),
                "{text}: {out}"
            );
            let (on_disk, _) = icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
            let segments = layout_route_path_segments(&on_disk.cells["TOP"].shapes[1..]);
            assert!(!segments.is_empty(), "{text}: route segments committed");
            assert!(
                segments.iter().all(|(_, width)| *width == 20),
                "{text}: built-in default width 20: {segments:?}"
            );
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn layout_route_malformed_workspace_router_options_fail_without_a_revision() {
        let root = layout_route_project(
            "clirouteworkspacebad",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let path = root.to_string_lossy().to_string();
        let workspace_path = root.join(".icstudio").join("workspace.json");
        let cases: [(&str, &str); 8] = [
            (
                r#"{"routerOptions":{"width":0,"clearance":20,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
                "routerOptions.width must be positive",
            ),
            (
                r#"{"routerOptions":{"width":"40","clearance":20,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
                "routerOptions.width is not a non-negative integer",
            ),
            (
                r#"{"routerOptions":{"width":40,"clearance":20,"grid":50,"maxRipupIterations":0}}"#,
                "routerOptions is missing viaCost",
            ),
            (
                r#"{"routerOptions":{"width":40,"clearance":0,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
                "routerOptions.clearance must be positive",
            ),
            (
                r#"{"routerOptions":{"width":40,"clearance":20,"grid":0,"viaCost":50,"maxRipupIterations":0}}"#,
                "routerOptions.grid must be positive",
            ),
            (r#"{"routerOptions":7}"#, "routerOptions is not an object"),
            ("{ broken", "invalid workspace JSON:"),
            ("[]", "workspace is not an object"),
        ];
        for (text, expected) in &cases {
            write_route_workspace_session(&root, text);
            let (status, out, err) = run_capture(&[
                "layout",
                "route",
                "--path",
                &path,
                "--name",
                "route",
                "--schematic",
                "probe",
                "--net",
                "out",
            ]);
            assert_eq!(status, 1, "{text}: unexpectedly succeeded: {out}");
            assert!(out.is_empty(), "{text}: {out}");
            assert!(
                err.contains(expected),
                "{text}: expected '{expected}': {err}"
            );
            assert!(
                err.contains(&workspace_path.display().to_string()),
                "{text}: session path not named: {err}"
            );
        }
        // Explicit flags override stored values, not the atomic
        // validation of a present record: an explicit --width does
        // not bypass a zero stored width.
        write_route_workspace_session(
            &root,
            r#"{"routerOptions":{"width":0,"clearance":20,"grid":50,"viaCost":50,"maxRipupIterations":0}}"#,
        );
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
            "--width",
            "40",
        ]);
        assert_eq!(status, 1, "explicit --width unexpectedly bypassed: {out}");
        assert!(out.is_empty(), "{out}");
        assert!(
            err.contains("routerOptions.width must be positive"),
            "{err}"
        );
        // Nothing was routed or stored by any malformed record.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 1, "no revision change on malformed records");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_workspace_grid_absent_key_routes_with_grid_50() {
        let root = layout_route_project(
            "clirouteworkspacegrid",
            &route_single_layout(),
            &route_single_schematic(),
        );
        // No `grid` key inside the present object: loads as 50 (see
        // the parser unit test for the exact value), so the terminals
        // snap to the 50-grid centres (50, 50) and (450, 50).
        write_route_workspace_session(
            &root,
            r#"{"routerOptions":{"width":40,"clearance":20,"viaCost":50,"maxRipupIterations":0}}"#,
        );
        let path = root.to_string_lossy().to_string();
        let (status, out, err) = run_capture(&[
            "layout",
            "route",
            "--path",
            &path,
            "--name",
            "route",
            "--schematic",
            "probe",
            "--net",
            "out",
        ]);
        assert_eq!(status, 0, "{err}");
        assert_eq!(
            summary(&out)
                .get("revision")
                .and_then(|value| value.as_i64()),
            Some(2)
        );
        let (on_disk, _) = icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        let segments = layout_route_path_segments(&on_disk.cells["TOP"].shapes[1..]);
        assert!(!segments.is_empty(), "route segments committed");
        assert!(
            segments.iter().all(|(_, width)| *width == 40),
            "workspace width 40 on disk: {segments:?}"
        );
        let points: Vec<(i64, i64)> = segments
            .iter()
            .flat_map(|(segment, _)| segment.iter().copied())
            .collect();
        assert!(
            points.contains(&(50, 50)) && points.contains(&(450, 50)),
            "50-grid terminals routed: {points:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_commit_helper_rejects_a_stale_revision() {
        // The commit seam, driven directly: a conflict cannot be
        // manufactured between the open and the save of one
        // in-process command invocation, so this test tampers with
        // the store between the open and the helper's save.
        let root = layout_route_project(
            "cliroutestale",
            &route_single_layout(),
            &route_single_schematic(),
        );
        let (opened, opened_revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("open");
        assert_eq!(opened_revision, 1);

        // Tamper: another writer commits revision 2 first.
        let mut tampered = opened.clone();
        tampered
            .cells
            .get_mut("TOP")
            .expect("top cell")
            .shapes
            .push(route_rectangle(1, 0, 600, 600, 700, 700));
        assert_eq!(
            icstudio_project::LayoutStore::save_at(&root, opened_revision, &tampered).unwrap(),
            2
        );

        let route_shapes = vec![icstudio_project::LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: icstudio_project::Geometry::Path {
                points: vec![(50, 50), (450, 50)],
                width: 20,
            },
        }];
        let mut stale = opened.clone();
        let error = commit_layout_route(&root, opened_revision, &mut stale, &route_shapes)
            .expect_err("a stale revision must be rejected");
        match error {
            CliError::Failure(message) => assert!(
                message.contains("revision conflict: expected 1, current 2"),
                "{message}"
            ),
            CliError::Usage(message) => {
                panic!("usage error, expected revision conflict: {message}")
            }
            CliError::Status(code) => {
                panic!("silent exit {code}, expected revision conflict")
            }
        }
        // Nothing was written by the rejected commit.
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 2);
        assert_eq!(on_disk, tampered, "the tampered state is untouched");

        // The same helper at the current revision appends and saves
        // exactly one new revision.
        let mut fresh = tampered.clone();
        assert_eq!(
            commit_layout_route(&root, 2, &mut fresh, &route_shapes).unwrap(),
            3
        );
        let (on_disk, revision) =
            icstudio_project::LayoutStore::open(&root, "route").expect("reopen");
        assert_eq!(revision, 3);
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 3);
        assert_eq!(on_disk.cells["TOP"].shapes[2], route_shapes[0]);
        let _ = std::fs::remove_dir_all(root);
    }
}
