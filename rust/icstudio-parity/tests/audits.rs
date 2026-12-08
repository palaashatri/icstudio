//! M7 audit records: every case passes, every recorded TOML is fresh, and the
//! schema freeze matches `schemas/FROZEN`.
//!
//! Set `ICSTUDIO_RECORD_AUDIT=1` to rewrite the recorded files deliberately.

use std::path::PathBuf;

use icstudio_parity::audit::Report;
use icstudio_parity::{mcp_audit, schema_freeze, security};

fn validation_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".project")
        .join("validation")
        .join(name)
}

fn assert_clean(label: &str, report: &Report) {
    assert!(
        report.all_passed(),
        "{label} audit failures: {:#?}",
        report.failures()
    );
}

fn assert_recorded(name: &str, content: String) {
    let path = validation_path(name);
    match std::fs::read_to_string(&path) {
        Ok(recorded) if recorded == content => {}
        _ if std::env::var("ICSTUDIO_RECORD_AUDIT").as_deref() == Ok("1") => {
            std::fs::write(&path, &content).expect("write recorded audit");
        }
        Ok(recorded) => panic!(
            "recorded audit {} is stale; rerun with ICSTUDIO_RECORD_AUDIT=1\n--- recorded ---\n{recorded}\n--- fresh ---\n{content}",
            path.display()
        ),
        Err(error) => panic!(
            "cannot read {}: {error}; rerun with ICSTUDIO_RECORD_AUDIT=1",
            path.display()
        ),
    }
}

#[test]
fn the_mcp_audit_passes_and_matches_its_record() {
    let report = mcp_audit::audit();
    assert_clean("mcp", &report);
    assert_recorded("mcp-audit.toml", mcp_audit::record_from(&report));
}

#[test]
fn the_security_audit_passes_and_matches_its_record() {
    let report = security::audit();
    assert_clean("security", &report);
    assert_recorded("security-audit.toml", security::record_from(&report));
}

#[test]
fn the_schema_freeze_matches_the_frozen_hashes() {
    let report = schema_freeze::audit();
    assert_clean("schema freeze", &report);
    let current = schema_freeze::current_entries().expect("current schemas");
    let recorded = schema_freeze::recorded_frozen().expect("recorded freeze");
    assert_eq!(
        current, recorded,
        "schemas/FROZEN is stale: update it deliberately with the current FNV-1a-64 digests"
    );
}

#[test]
fn the_schema_freeze_record_matches() {
    let report = schema_freeze::audit();
    assert_clean("schema freeze", &report);
    assert_recorded("schema-freeze.toml", schema_freeze::record_from(&report));
}
