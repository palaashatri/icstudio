//! Command-line entry point of the ICStudio parity harness.
//!
//! `cargo run -p icstudio-parity -- --format json|text` runs every registered
//! parity check and convergence study, prints the run, and writes the
//! deterministic audit to `.project/validation/parity-audit.json` (override
//! with `--audit PATH`). The exit code is non-zero when any check or
//! convergence study fails.
//!
//! `--check` verifies the recorded audit instead of rewriting it.
//!
//! `--record-baseline PATH` records the signed benchmark baseline (signing
//! with `ICSTUDIO_BASELINE_KEY` when it is set) and `--verify-baseline PATH`
//! recomputes the harness, checks the manifest and signature, and fails on
//! drift.
//!
//! Two hidden evidence modes are documented in [`resource`] and absent from
//! the usage text: `--stress` (a bounded heavy solver workload for
//! cancellation tests) and `--field-bench SPACING` (one field extraction for
//! the local scaling table).

mod resource;

use std::path::PathBuf;
use std::process::ExitCode;

use icstudio_parity::baseline::{Baseline, KEY_ENV, verify_file};
use icstudio_parity::{Audit, default_audit_path, run_audit};

const USAGE: &str = "usage: icstudio-parity [--format json|text] [--audit PATH] [--check] [--record-baseline PATH] [--verify-baseline PATH]";

fn baseline_key() -> Option<Vec<u8>> {
    std::env::var(KEY_ENV)
        .ok()
        .filter(|key| !key.is_empty())
        .map(String::into_bytes)
}

fn record_baseline(path: &std::path::Path) -> ExitCode {
    let audit = run_audit();
    let mut baseline = match Baseline::from_audit(&audit) {
        Ok(baseline) => baseline,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(key) = baseline_key() {
        baseline.sign(&key);
    }
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        eprintln!("cannot create {}: {error}", parent.display());
        return ExitCode::FAILURE;
    }
    match std::fs::write(path, baseline.render()) {
        Ok(()) => {
            println!(
                "baseline recorded: {} checks, signature {}, manifest {} -> {}",
                baseline.checks.len(),
                baseline.signature,
                baseline.manifest_sha256,
                path.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("cannot write {}: {error}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = resource::hidden_mode(&arguments) {
        return code;
    }
    let mut format = "text".to_string();
    let mut audit_path = default_audit_path();
    let mut check_only = false;
    let mut record_baseline_path: Option<PathBuf> = None;
    let mut verify_baseline_path: Option<PathBuf> = None;
    let mut arguments = arguments.into_iter();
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
            "--record-baseline" => match arguments.next() {
                Some(path) => record_baseline_path = Some(path.into()),
                None => {
                    eprintln!("--record-baseline expects a path");
                    return ExitCode::from(2);
                }
            },
            "--verify-baseline" => match arguments.next() {
                Some(path) => verify_baseline_path = Some(path.into()),
                None => {
                    eprintln!("--verify-baseline expects a path");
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

    if record_baseline_path.is_some() && verify_baseline_path.is_some() {
        eprintln!("--record-baseline and --verify-baseline are mutually exclusive\n{USAGE}");
        return ExitCode::from(2);
    }
    if let Some(path) = record_baseline_path {
        return record_baseline(&path);
    }
    if let Some(path) = verify_baseline_path {
        return match verify_file(&path, baseline_key().as_deref()) {
            Ok(summary) => {
                println!("{summary}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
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
                Ok(recorded) => {
                    let differences = recorded.record_differences(&audit);
                    if !differences.is_empty() {
                        eprintln!(
                            "recorded audit at {} is stale: {differences:#?}",
                            audit_path.display()
                        );
                        ok = false;
                    }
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
