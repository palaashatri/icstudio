//! Replays each recorded CLI invocation from the `rust-oracle` corpus and
//! compares status, stdout, and stderr with the recorded M1 behaviour.
//!
//! The Java-authoritative CLI replaced the Rust `sbom` command with
//! `license-check --sbom`, so the trailing command list is normalized exactly as
//! the M1 conformance suite did; every other byte must match.

use std::path::{Path, PathBuf};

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
    let path = std::env::temp_dir().join(format!("icstudio-cli-oracle-{label}-{nanos}"));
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

fn case_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(oracle_root().join("cli"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| oracle_root().join("cli").join(name).is_dir())
        .collect();
    names.sort();
    names
}

fn comparable(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut cut = normalized.len();
    for marker in ["  license-check", "  sbom --output"] {
        if let Some(index) = normalized.find(marker) {
            cut = cut.min(index);
        }
    }
    normalized[..cut].to_string()
}

#[test]
fn every_recorded_invocation_matches_the_m1_cli() {
    let temporary = unique_temp("replay");
    let programme = temporary.join("programme");
    std::fs::create_dir_all(&programme).unwrap();
    copy_tree(&oracle_root().join("evidence/programme"), &programme);
    let base = project_copy("project/base.icst", &temporary.join("base"));
    let final_root = project_copy("project/expected-final.icst", &temporary.join("final"));

    for name in case_names() {
        let args_text = read(&format!("cli/{name}/args"));
        let arguments: Vec<String> = args_text
            .lines()
            .map(|line| {
                line.replace("@PROGRAMME@", &programme.to_string_lossy())
                    .replace("@BASE@", &base.to_string_lossy())
                    .replace("@FINAL@", &final_root.to_string_lossy())
            })
            .collect();

        let mut stdout: Vec<u8> = Vec::new();
        let mut stderr: Vec<u8> = Vec::new();
        let status = icstudio_cli::run(&arguments, &mut stdout, &mut stderr);

        let expected_exit: i32 = read(&format!("cli/{name}/exit")).trim().parse().unwrap();
        assert_eq!(expected_exit, status, "{name} exit status");
        assert_eq!(
            comparable(&read(&format!("cli/{name}/stdout"))),
            comparable(&String::from_utf8_lossy(&stdout)),
            "{name} stdout"
        );
        assert_eq!(
            comparable(&read(&format!("cli/{name}/stderr"))),
            comparable(&String::from_utf8_lossy(&stderr)),
            "{name} stderr"
        );
    }
    let _ = std::fs::remove_dir_all(temporary);
}
