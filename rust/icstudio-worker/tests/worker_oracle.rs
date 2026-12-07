//! Runs real worker processes and compares their envelopes, statuses, and crash
//! containment with the recorded M1 worker behaviour.

use std::io::Write;
use std::path::{Path, PathBuf};

use icstudio_worker::{Request, exchange_with};

fn oracle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/worker")
}

fn read(name: &str, extension: &str) -> String {
    std::fs::read_to_string(oracle().join(format!("{name}.{extension}"))).unwrap()
}

fn worker_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_icstudio-worker"))
}

#[test]
fn ping_envelope_matches_the_m1_worker() {
    let request = Request::new(
        "ping-1",
        "0123456789abcdef0123456789abcdef",
        7,
        "worker.ping",
        "health-check",
    )
    .unwrap();
    let outcome = exchange_with(worker_binary(), &request).unwrap();
    assert_eq!(Some(0), outcome.exit_code);
    assert_eq!(
        read("ping", "stdout").trim(),
        outcome.response.unwrap().encode()
    );
}

#[test]
fn unknown_command_is_reported_as_an_error_response() {
    let request = Request::new(
        "unknown-1",
        "0123456789abcdef0123456789abcdef",
        1,
        "worker.nope",
        "",
    )
    .unwrap();
    let outcome = exchange_with(worker_binary(), &request).unwrap();
    assert_eq!(Some(0), outcome.exit_code);
    let response = outcome.response.unwrap();
    assert!(!response.success);
    assert_eq!(read("unknown-command", "stdout").trim(), response.encode());
}

#[test]
fn crash_kills_only_the_worker_and_reports_no_response() {
    let request = Request::new(
        "crash-1",
        "0123456789abcdef0123456789abcdef",
        0,
        "worker.crash",
        "",
    )
    .unwrap();
    let outcome = exchange_with(worker_binary(), &request).unwrap();
    assert_ne!(Some(0), outcome.exit_code);
    assert!(outcome.crashed());
}

#[test]
fn malformed_envelope_exits_with_the_recorded_status() {
    use std::process::Stdio;
    let mut child = std::process::Command::new(worker_binary())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(read("bad-version", "input").as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(64, output.status.code().unwrap());
    assert_eq!(
        read("bad-version", "stderr").trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
}
