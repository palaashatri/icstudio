//! Hidden resource-evidence modes of the parity binary.
//!
//! These modes exist for `.project/validation/resource-evidence.toml` and are
//! exercised by `tests/resource.rs`; they are intentionally absent from the
//! public usage text:
//!
//! - `--stress [--project DIR]`: a heavy but bounded solver workload (repeated
//!   3D electrostatic field extractions). The test spawns it, kills it
//!   mid-run with SIGTERM/SIGKILL, and runs it under a CPU limit; it opens the
//!   project read-only and never writes, so the parent can prove that
//!   cancellation leaves the project byte-identical with no journal or
//!   temporary residue.
//! - `--field-bench SPACING`: one field extraction on a fixed domain at the
//!   given mesh spacing, printing mesh size and solve statistics on one line.
//!   The test runs it under `/usr/bin/time -l` at increasing mesh sizes to
//!   record wall time and peak resident memory.
//!
//! Both modes are deterministic in their solver inputs; only the measured
//! timings and memory depend on the host.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use icstudio_pex::{Conductor, DielectricLayer, FieldOptions, extract_field};
use icstudio_project::{ProjectStore, Rect};

/// Rounds of the stress workload. The workload is sized so that a full run
/// takes several CPU seconds, far longer than the delay before the test kills
/// it or than the one-second CPU limit it is also run under.
pub const STRESS_ROUNDS: usize = 6;

/// Dispatches the hidden modes; `None` means the arguments are the public CLI.
pub fn hidden_mode(arguments: &[String]) -> Option<ExitCode> {
    match arguments.first().map(String::as_str) {
        Some("--stress") => Some(stress(&arguments[1..])),
        Some("--field-bench") => Some(field_bench(&arguments[1..])),
        _ => None,
    }
}

/// The 3D field-extraction domain shared by the stress rounds and the bench:
/// a 96 x 96 mesh-unit square, 96 units of dielectric, two plates at different
/// heights. Conductor footprints are disjoint and each stays inside the
/// domain, and every conductor height is a z line.
fn domain() -> (Rect, [DielectricLayer; 1], [Conductor; 2]) {
    let bounds = Rect::new(0, 0, 96, 96).expect("valid bounds");
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 96,
        relative_permittivity: 3.9,
    }];
    let conductors = [
        Conductor {
            name: "lower".to_string(),
            rect: Rect::new(8, 8, 40, 40).expect("valid rect"),
            z: 40,
        },
        Conductor {
            name: "upper".to_string(),
            rect: Rect::new(56, 56, 88, 88).expect("valid rect"),
            z: 56,
        },
    ];
    (bounds, layers, conductors)
}

fn options(spacing: i64) -> FieldOptions {
    FieldOptions {
        spacing: (spacing, spacing, spacing),
        tolerance: 1e-8,
        max_iterations: 20_000,
        ..FieldOptions::default()
    }
}

/// `--stress [--project DIR]`: repeated field extractions at a fixed mesh.
fn stress(arguments: &[String]) -> ExitCode {
    let mut project: Option<PathBuf> = None;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--project" => match arguments.next() {
                Some(path) => project = Some(path.into()),
                None => {
                    eprintln!("--stress: --project expects a path");
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("--stress: unknown argument {other:?}");
                return ExitCode::from(2);
            }
        }
    }
    if let Some(root) = project {
        match ProjectStore::open(&root) {
            Ok(store) => eprintln!(
                "stress: project {} at revision {} opened read-only",
                store.project().name,
                store.project().revision.0
            ),
            Err(error) => {
                eprintln!("stress: cannot open project: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    eprintln!("stress: begin");
    let (bounds, layers, conductors) = domain();
    let mut total = 0.0f64;
    for round in 0..STRESS_ROUNDS {
        match extract_field(bounds, &layers, &conductors, &options(5)) {
            Ok(extraction) => {
                total += extraction.capacitance.mutual(0, 0);
                eprintln!(
                    "stress: round {round} nodes {} iterations {}",
                    extraction.mesh_nodes, extraction.iterations
                );
            }
            Err(error) => {
                eprintln!("stress: round {round} failed: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    eprintln!("stress: end capacitance sum {total:.6e}");
    ExitCode::SUCCESS
}

/// `--field-bench SPACING`: one extraction at the given mesh spacing.
fn field_bench(arguments: &[String]) -> ExitCode {
    let Some(argument) = arguments.first() else {
        eprintln!("--field-bench expects a positive integer spacing");
        return ExitCode::from(2);
    };
    let Ok(spacing) = argument.parse::<i64>() else {
        eprintln!("--field-bench: invalid spacing {argument:?}");
        return ExitCode::from(2);
    };
    if arguments.len() > 1 {
        eprintln!("--field-bench: unexpected arguments {:?}", &arguments[1..]);
        return ExitCode::from(2);
    }
    let (bounds, layers, conductors) = domain();
    let started = Instant::now();
    match extract_field(bounds, &layers, &conductors, &options(spacing)) {
        Ok(extraction) => {
            let elapsed = started.elapsed().as_secs_f64();
            let capacitance = &extraction.capacitance;
            println!(
                "field-bench spacing={spacing} meshNodes={} meshCells={} iterations={} residual={} self0={} mutual01={} solveSeconds={elapsed}",
                extraction.mesh_nodes,
                extraction.mesh_cells,
                extraction.iterations,
                extraction.residual,
                capacitance.mutual(0, 0),
                capacitance.mutual(0, 1)
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("field-bench: {error}");
            ExitCode::FAILURE
        }
    }
}
