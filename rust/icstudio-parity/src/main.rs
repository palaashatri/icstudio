//! Command-line entry point of the ICStudio parity harness.
//!
//! `cargo run -p icstudio-parity -- --format json|text` runs every registered
//! parity check and convergence study, prints the run, and writes the
//! deterministic audit to `.project/validation/parity-audit.json` (override
//! with `--audit PATH`). The exit code is non-zero when any check or
//! convergence study fails.
//!
//! `--check` verifies the recorded audit instead of rewriting it.

use std::process::ExitCode;

use icstudio_parity::{Audit, default_audit_path, run_audit};

const USAGE: &str = "usage: icstudio-parity [--format json|text] [--audit PATH] [--check]";

fn main() -> ExitCode {
    let mut format = "text".to_string();
    let mut audit_path = default_audit_path();
    let mut check_only = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--format" => match arguments.next().as_deref() {
                Some("json") => format = "json".to_string(),
                Some("text") => format = "text".to_string(),
                other => {
                    eprintln!("--format expects json or text, got {other:?}");
                    return ExitCode::from(2);
                }
            },
            "--audit" => match arguments.next() {
                Some(path) => audit_path = path.into(),
                None => {
                    eprintln!("--audit expects a path");
                    return ExitCode::from(2);
                }
            },
            "--check" => check_only = true,
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument '{other}'\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    let audit = run_audit();
    match format.as_str() {
        "json" => println!("{}", audit.to_json()),
        _ => print!("{}", audit.to_text()),
    }

    let mut ok = audit.all_passed() && audit.convergence.iter().all(|record| record.passed);
    if check_only {
        match std::fs::read_to_string(&audit_path) {
            Ok(recorded) => match Audit::from_json(&recorded) {
                Ok(recorded) if recorded == audit => {}
                Ok(_) => {
                    eprintln!("recorded audit at {} is stale", audit_path.display());
                    ok = false;
                }
                Err(error) => {
                    eprintln!(
                        "recorded audit at {} is unreadable: {error}",
                        audit_path.display()
                    );
                    ok = false;
                }
            },
            Err(error) => {
                eprintln!("cannot read {}: {error}", audit_path.display());
                ok = false;
            }
        }
    } else {
        if let Some(parent) = audit_path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!("cannot create {}: {error}", parent.display());
            ok = false;
        }
        if let Err(error) = std::fs::write(&audit_path, format!("{}\n", audit.to_json())) {
            eprintln!("cannot write {}: {error}", audit_path.display());
            ok = false;
        }
    }

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
