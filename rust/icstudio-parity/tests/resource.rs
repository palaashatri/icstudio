//! Local resource-scaling and cancellation evidence for the M6 gate
//! "resource scaling and cancellation verified on OpenStack runners".
//!
//! The OpenStack runners are not reachable from this repository, so this test
//! gathers the evidence that can be gathered honestly on the local host and
//! `.project/validation/resource-evidence.toml` records it. It covers:
//!
//! 1. Cancellation: the parity binary's hidden `--stress` workload is spawned,
//!    then killed mid-run with SIGTERM and with SIGKILL. The test asserts that
//!    the parent survives, that the project snapshot written before the spawn
//!    is byte-identical afterwards, that no journal or temporary residue
//!    appears, and that the child had not finished its workload.
//! 2. A CPU limit: the same workload is spawned under
//!    `sh -c 'ulimit -t 1; exec <binary> --stress'`; the child must terminate
//!    on the limit (signal or non-zero status) before finishing, while the
//!    parent and the project state survive.
//! 3. Scaling: the 3D electrostatic field PEX solver runs at four increasing
//!    mesh sizes under `/usr/bin/time -l`, and the table records mesh nodes,
//!    cells, iterations, wall time and peak resident memory; the mesh and both
//!    resource measures must grow monotonically.
//!
//! The timing and memory measurements are meaningful only on the host that
//! produced them, so this test is scoped to macOS (the recorded evidence host)
//! and the recorded table is not a cross-platform claim. If a step cannot be
//! measured the test fails with the observed output instead of inventing a
//! number.
//!
//! Run with `cargo test -p icstudio-parity --test resource -- --nocapture` to
//! print the observed table.

#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use icstudio_project::{ObjectId, ProjectStore};

/// Project id used for the cancellation project (deterministic).
const PROJECT_ID: ObjectId = ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888);

/// Delay after the stress workload starts before the signal is sent, so the
/// kill lands inside a solve rather than between startup and the first round.
const KILL_DELAY: Duration = Duration::from_millis(200);

/// Scaling mesh spacings. The 3D mesher refines around the conductors, so the
/// node counts are not simply proportional to 1/spacing^2; the sequence below
/// was chosen because it is monotone (measured in the table) with large gaps.
const SCALING_SPACINGS: [i64; 4] = [16, 10, 6, 5];

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_icstudio-parity")
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-parity-resource-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temporary directory");
    path
}

fn new_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    ProjectStore::create(&root, "resource-evidence", PROJECT_ID).expect("create the project");
    root
}

/// Every file under the project state directory, relative and sorted, with its
/// bytes. Comparing two of these proves both the snapshot bytes and the
/// absence of journal or temporary residue.
fn project_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(directory: &Path, prefix: &str, out: &mut Vec<(String, Vec<u8>)>) {
        let mut entries: Vec<_> = std::fs::read_dir(directory)
            .unwrap_or_else(|error| panic!("read {}: {error}", directory.display()))
            .map(|entry| entry.expect("directory entry"))
            .collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let path = entry.path();
            if path.is_dir() {
                walk(&path, &relative, out);
            } else {
                out.push((relative, std::fs::read(&path).expect("read project file")));
            }
        }
    }
    let mut tree = Vec::new();
    walk(&ProjectStore::state_path(root), "", &mut tree);
    tree
}

fn spawn_stress(project: &Path) -> Child {
    Command::new(binary())
        .arg("--stress")
        .arg("--project")
        .arg(project)
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the stress child")
}

fn send_signal(child: &Child, signal: &str) {
    let status = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(child.id().to_string())
        .status()
        .expect("run kill");
    assert!(status.success(), "kill -{signal} {}", child.id());
}

fn read_line(reader: &mut BufReader<std::process::ChildStderr>) -> String {
    let mut line = String::new();
    reader.read_line(&mut line).expect("read child stderr");
    line.trim_end().to_string()
}

/// One observed cancellation.
struct Cancellation {
    signal: &'static str,
    exit_code: Option<i32>,
    term_signal: Option<i32>,
    wall_seconds: f64,
    project_intact: bool,
    workload_finished: bool,
}

fn cancel_and_observe(signal: &'static str, project: &Path) -> Cancellation {
    let before = project_tree(project);
    let started = Instant::now();
    let mut child = spawn_stress(project);
    let mut reader = BufReader::new(child.stderr.take().expect("piped stderr"));
    let mut transcript = String::new();
    loop {
        let line = read_line(&mut reader);
        assert!(
            !line.is_empty(),
            "the stress child exited before starting its workload: {transcript:?}"
        );
        transcript.push_str(&line);
        transcript.push('\n');
        if line.contains("stress: begin") {
            break;
        }
    }
    std::thread::sleep(KILL_DELAY);
    send_signal(&child, signal);
    let status = child.wait().expect("wait for the stress child");
    let wall_seconds = started.elapsed().as_secs_f64();
    let mut rest = String::new();
    reader
        .read_to_string(&mut rest)
        .expect("read remaining stderr");
    let after = project_tree(project);
    let workload_finished = format!("{transcript}{rest}").contains("stress: end");
    Cancellation {
        signal,
        exit_code: status.code(),
        term_signal: status.signal(),
        wall_seconds,
        project_intact: before == after,
        workload_finished,
    }
}

/// One row of the field-solver scaling table.
struct Bench {
    spacing: i64,
    nodes: usize,
    cells: usize,
    iterations: usize,
    wall_seconds: f64,
    peak_rss_bytes: u64,
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    let prefix = format!("{key}=");
    line.split_whitespace()
        .find_map(|token| token.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("field {key} is missing from {line:?}"))
}

/// Wall seconds from the first `/usr/bin/time -l` line
/// (`0.05 real  0.00 user  0.00 sys`).
fn time_real(stderr: &str) -> f64 {
    for line in stderr.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if let Some(index) = tokens.iter().position(|token| *token == "real")
            && let Some(value) = index.checked_sub(1).and_then(|index| tokens.get(index))
        {
            return value
                .parse()
                .unwrap_or_else(|error| panic!("invalid real time {value:?}: {error}"));
        }
    }
    panic!("no real time in /usr/bin/time -l output:\n{stderr}");
}

/// Peak resident set size in bytes from `/usr/bin/time -l`.
fn time_max_rss(stderr: &str) -> u64 {
    for line in stderr.lines() {
        if line.contains("maximum resident set size")
            && let Some(value) = line.split_whitespace().next()
        {
            return value
                .parse()
                .unwrap_or_else(|error| panic!("invalid maximum RSS {value:?}: {error}"));
        }
    }
    panic!("no maximum resident set size in /usr/bin/time -l output:\n{stderr}");
}

fn run_bench(spacing: i64) -> Bench {
    let output = Command::new("/usr/bin/time")
        .arg("-l")
        .arg(binary())
        .arg("--field-bench")
        .arg(spacing.to_string())
        .output()
        .expect("/usr/bin/time runs");
    assert!(
        output.status.success(),
        "field bench at spacing {spacing} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("field-bench "))
        .unwrap_or_else(|| panic!("no field-bench line in stdout:\n{stdout}"));
    Bench {
        spacing,
        nodes: field(line, "meshNodes").parse().expect("mesh nodes"),
        cells: field(line, "meshCells").parse().expect("mesh cells"),
        iterations: field(line, "iterations").parse().expect("iterations"),
        wall_seconds: time_real(&stderr),
        peak_rss_bytes: time_max_rss(&stderr),
    }
}

#[test]
fn local_resource_scaling_and_cancellation_evidence() {
    // 1. Cancellation with SIGTERM and SIGKILL.
    let project = new_project("cancel");
    for (signal, number) in [("TERM", 15), ("KILL", 9)] {
        let observed = cancel_and_observe(signal, &project);
        println!(
            "cancel SIG{}: exit {:?} signal {:?} after {:.3}s; project intact {}; workload finished {}",
            observed.signal,
            observed.exit_code,
            observed.term_signal,
            observed.wall_seconds,
            observed.project_intact,
            observed.workload_finished
        );
        assert_eq!(
            observed.term_signal,
            Some(number),
            "the stress child was not terminated by SIG{signal}: {observed:?}",
            observed = (observed.exit_code, observed.term_signal)
        );
        assert!(
            !observed.workload_finished,
            "the stress workload finished before SIG{signal} arrived; it is too short for this test"
        );
        assert!(
            observed.project_intact,
            "the project state changed or left residue after SIG{signal}"
        );
    }

    // 2. A one-second CPU limit terminates the same workload early.
    let limit_project = new_project("limit");
    let before = project_tree(&limit_project);
    let started = Instant::now();
    let output = Command::new("sh")
        .arg("-c")
        .arg("ulimit -t 1; exec \"$0\" --stress --project \"$1\"")
        .arg(binary())
        .arg(&limit_project)
        .current_dir(&limit_project)
        .stdin(Stdio::null())
        .output()
        .expect("run the CPU-limited stress child");
    let limit_seconds = started.elapsed().as_secs_f64();
    let stderr = String::from_utf8_lossy(&output.stderr);
    println!(
        "cpu limit: exit {:?} signal {:?} after {:.3}s; project intact {}; workload finished {}",
        output.status.code(),
        output.status.signal(),
        limit_seconds,
        before == project_tree(&limit_project),
        stderr.contains("stress: end")
    );
    assert!(
        !output.status.success(),
        "the stress child finished under a one-second CPU limit; the workload is too short for this test"
    );
    assert!(
        !stderr.contains("stress: end"),
        "the stress workload finished before the CPU limit hit"
    );
    assert!(
        limit_seconds < 60.0,
        "the CPU-limited child ran for {limit_seconds:.1}s; the limit did not cut it short"
    );
    assert_eq!(
        before,
        project_tree(&limit_project),
        "the project state changed or left residue after the CPU limit"
    );

    // 3. Monotone resource growth of the field solver across mesh sizes.
    let table: Vec<Bench> = SCALING_SPACINGS.iter().copied().map(run_bench).collect();
    println!("scaling: spacing nodes cells iterations wall_s peak_rss_bytes");
    for row in &table {
        println!(
            "scaling: {:>7} {:>5} {:>5} {:>10} {:>6.3} {:>10}",
            row.spacing, row.nodes, row.cells, row.iterations, row.wall_seconds, row.peak_rss_bytes
        );
    }
    for pair in table.windows(2) {
        assert!(
            pair[1].nodes > pair[0].nodes,
            "mesh nodes did not grow from spacing {} to {}: {} vs {}",
            pair[0].spacing,
            pair[1].spacing,
            pair[0].nodes,
            pair[1].nodes
        );
        assert!(
            pair[1].wall_seconds >= pair[0].wall_seconds,
            "wall time did not grow monotonically from spacing {} ({:.3}s) to {} ({:.3}s)",
            pair[0].spacing,
            pair[0].wall_seconds,
            pair[1].spacing,
            pair[1].wall_seconds
        );
        assert!(
            pair[1].peak_rss_bytes >= pair[0].peak_rss_bytes,
            "peak RSS did not grow monotonically from spacing {} ({} bytes) to {} ({} bytes)",
            pair[0].spacing,
            pair[0].peak_rss_bytes,
            pair[1].spacing,
            pair[1].peak_rss_bytes
        );
    }

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_dir_all(&limit_project);
}
