//! Replays the recorded JSON-RPC transcript and compares every response line
//! with the M1 gateway. The scoped architecture claim is the only deliberate
//! difference, exactly as in the M1 conformance suite.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use icstudio_mcp::{CLAIM, McpServer};
use icstudio_platform::json::escape;

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle")
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(oracle_root().join(relative)).expect("read oracle fixture")
}

fn unique_temp(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("icstudio-mcp-oracle-{label}-{nanos}"));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn copy_tree(source: &Path, target: &Path) {
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&destination).unwrap();
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), &destination).unwrap();
        }
    }
}

fn project_copy(snapshot: &str, target: &Path) -> PathBuf {
    let state = target.join(".icstudio");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::copy(oracle_root().join(snapshot), state.join("project.icst")).unwrap();
    target.to_path_buf()
}

/// The architecture claim recorded in the M1 transcript.
const RECORDED_CLAIM: &str =
    "Java 25 Swing migration in progress; Rust M1 retained as conformance oracle";

#[test]
fn transcript_matches_the_m1_gateway_line_for_line() {
    let temporary = unique_temp("replay");
    let programme = temporary.join("programme");
    std::fs::create_dir_all(&programme).unwrap();
    copy_tree(&oracle_root().join("evidence/programme"), &programme);
    let active = project_copy("project/expected-final.icst", &temporary.join("active"));

    let server = McpServer::new(programme, Some(active));
    let requests = read("mcp/requests.jsonl");
    let mut responses: Vec<u8> = Vec::new();
    server
        .serve(&mut Cursor::new(requests.into_bytes()), &mut responses)
        .unwrap();

    let actual = String::from_utf8(responses).unwrap();
    let actual: Vec<&str> = actual.lines().collect();
    let expected_text = read("mcp/responses.jsonl");
    let expected: Vec<&str> = expected_text.lines().collect();

    assert_eq!(expected.len(), actual.len(), "response count");
    for (index, (expected, actual)) in expected.iter().zip(actual.iter()).enumerate() {
        let normalized = actual.replace(&escape(CLAIM), &escape(RECORDED_CLAIM));
        assert_eq!(*expected, normalized, "response {index}");
    }
    let _ = std::fs::remove_dir_all(temporary);
}
