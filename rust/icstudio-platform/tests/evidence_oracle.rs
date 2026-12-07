//! Compares truth score, capability report, and state hashes with the recorded
//! M1 programme snapshot, and verifies checkpoint resume semantics.

use std::path::{Path, PathBuf};

use icstudio_platform::evidence::fnv1a64;
use icstudio_platform::{CAPABILITIES_PATH, ProgrammeEvidence, TRUTH_PATH};

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("oracle")
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(oracle_root().join(relative)).expect("read oracle fixture")
}

fn unique_temp(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("icstudio-evidence-oracle-{label}-{nanos}"));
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

fn minimal_programme_root(root: &Path) -> PathBuf {
    std::fs::create_dir_all(root).unwrap();
    copy_tree(&oracle_root().join("evidence/programme"), root);
    std::fs::write(root.join("AGENTS.md"), "agents\n").unwrap();
    std::fs::write(
        root.join("LICENSE"),
        "MIT License\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("rust/icstudio-fixture")).unwrap();
    std::fs::write(
        root.join("rust/Cargo.toml"),
        "[workspace]\nmembers = [\"icstudio-fixture\"]\n",
    )
    .unwrap();
    std::fs::write(root.join("rust/Cargo.lock"), "# fixture lockfile\n").unwrap();
    std::fs::write(
        root.join("rust/icstudio-fixture/Cargo.toml"),
        "[package]\nname = \"icstudio-fixture\"\nversion = \"0.1.0\"\nlicense = \"MIT\"\n",
    )
    .unwrap();
    root.to_path_buf()
}

#[test]
fn truth_score_matches_the_m1_snapshot() {
    let programme = oracle_root().join("evidence/programme");
    assert_eq!(
        read("evidence/truth-score.txt").trim(),
        format!("{:.2}", ProgrammeEvidence::truth_score(&programme).unwrap())
    );
}

#[test]
fn capability_report_matches_the_m1_snapshot_exactly() {
    let programme = oracle_root().join("evidence/programme");
    assert_eq!(
        read("evidence/capability-report.md"),
        ProgrammeEvidence::capability_report_markdown(&programme).unwrap()
    );
}

#[test]
fn state_hashes_match_the_recorded_digest() {
    let programme = oracle_root().join("evidence/programme");
    let capabilities = format!(
        "capabilities {}",
        fnv1a64(&std::fs::read(programme.join(CAPABILITIES_PATH)).unwrap())
    );
    let truth = format!(
        "truth {}",
        fnv1a64(&std::fs::read(programme.join(TRUTH_PATH)).unwrap())
    );
    assert_eq!(
        read("evidence/fnv1a64.txt"),
        format!("{capabilities}\n{truth}\n")
    );
}

#[test]
fn checkpoint_resumes_only_while_the_state_is_unchanged() {
    let root = minimal_programme_root(&unique_temp("state"));
    ProgrammeEvidence::create_checkpoint(&root, "CP-ORACLE").unwrap();
    ProgrammeEvidence::resume_check(&root, "CP-ORACLE").unwrap();
    let truth = root.join(TRUTH_PATH);
    let mut text = std::fs::read_to_string(&truth).unwrap();
    text.push('\n');
    std::fs::write(&truth, text).unwrap();
    let error = ProgrammeEvidence::resume_check(&root, "CP-ORACLE").unwrap_err();
    assert!(
        error
            .0
            .starts_with("truth state differs from checkpoint CP-ORACLE"),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn checkpoint_names_are_immutable_and_scoped() {
    let root = minimal_programme_root(&unique_temp("names"));
    ProgrammeEvidence::create_checkpoint(&root, "CP-ONCE").unwrap();
    let duplicate = ProgrammeEvidence::create_checkpoint(&root, "CP-ONCE").unwrap_err();
    assert!(
        duplicate.0.starts_with("checkpoint already exists"),
        "{duplicate}"
    );
    let unscoped = ProgrammeEvidence::create_checkpoint(&root, "../escape").unwrap_err();
    assert_eq!(unscoped.0, "checkpoint names must start with CP-");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn programme_state_requires_the_rust_workspace_manifest() {
    let root = minimal_programme_root(&unique_temp("missing-manifest"));
    std::fs::remove_file(root.join("rust/Cargo.toml")).unwrap();
    let error = ProgrammeEvidence::validate_project_state(&root).unwrap_err();
    assert!(error.0.contains("rust/Cargo.toml"), "{error}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn every_workspace_crate_must_declare_mit() {
    let root = minimal_programme_root(&unique_temp("licence"));
    std::fs::write(
        root.join("rust/icstudio-fixture/Cargo.toml"),
        "[package]\nname = \"icstudio-fixture\"\n",
    )
    .unwrap();
    let error = ProgrammeEvidence::validate_project_state(&root).unwrap_err();
    assert!(
        error.0.contains("does not declare license = \"MIT\""),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(root);
}
