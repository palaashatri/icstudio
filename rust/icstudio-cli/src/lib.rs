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
use icstudio_platform::{ProgrammeEvidence, licence::LicencePolicy};
use icstudio_project::{ObjectId, Revision};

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
\x20 license-check [--sbom PATH]\n";

/// CLI failure: a malformed invocation or an execution error.
#[derive(Debug)]
enum CliError {
    Usage(String),
    Failure(String),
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

/// Runs one command. Returns the process exit status; never exits the process.
pub fn run(arguments: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match execute(arguments, out) {
        Ok(()) => 0,
        Err(CliError::Usage(message)) => {
            let _ = write!(err, "icstudio: {message}\n\n{USAGE}\n");
            1
        }
        Err(CliError::Failure(message)) => {
            let _ = writeln!(err, "icstudio: {message}");
            1
        }
    }
}

fn execute(arguments: &[String], out: &mut dyn Write) -> Result<(), CliError> {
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
        other => Err(usage(format!("unknown project command '{other}'"))),
    }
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

fn licence_check(root: &Path, args: &mut Vec<String>, out: &mut dyn Write) -> Result<(), CliError> {
    let sbom = take_option(args, "--sbom")?.map(|value| resolve(root, &value));
    require_empty(args)?;
    ProgrammeEvidence::static_licence_check(root)?;
    let Some(sbom) = sbom else {
        writeln!(
            out,
            "licence policy: MIT project code with a permissive dependency allowlist"
        )?;
        return Ok(());
    };
    for line in LicencePolicy::check(&sbom)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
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
}
