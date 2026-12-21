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

/// The audit records are compared byte for byte on every OS, so they must not
/// embed anything that changes with the platform: absolute paths, OS error
/// text, or fuzz counts that depend on the filesystem.
#[test]
fn audit_records_are_platform_stable() {
    let records = [
        ("mcp-audit.toml", mcp_audit::record()),
        ("security-audit.toml", security::record()),
    ];
    const OS_MARKERS: &[&str] = &[
        // OS error text (Unix and Windows wordings).
        "os error",
        "Access is denied",
        "Permission denied",
        "Is a directory",
        "No such file or directory",
        "The filename, directory name",
        "The system cannot find",
        "operation not permitted",
        // Absolute paths or leaked temporary directories.
        "/Users/",
        "/home/",
        "/private/",
        "/var/",
        "/tmp/",
        "/opt/",
        "\\\\Users\\\\",
        "AppData",
        "C:\\\\",
        "icstudio-parity-security-",
        "icstudio-parity-mcp-",
        // A marker of the old Unix-only case detail.
        "read-only injection exercised",
    ];
    for (name, content) in &records {
        for marker in OS_MARKERS {
            assert!(
                !content.contains(*marker),
                "{name} contains platform-specific text {marker:?}"
            );
        }
    }

    // The seeded fuzz runs over in-memory text codecs only. Pinning the counts
    // means a codec that starts depending on the OS fails here instead of
    // silently producing a different record on one platform.
    let mut counts = Vec::new();
    for line in records[1].1.lines() {
        let Some(rest) = line.strip_prefix("detail = \"500 mutants: ") else {
            continue;
        };
        let rest = rest.trim_end_matches('"');
        let accepted: usize = rest
            .split(" accepted")
            .next()
            .expect("accepted count")
            .parse()
            .expect("accepted number");
        let rejected: usize = rest
            .split(" accepted, ")
            .nth(1)
            .expect("rejected count")
            .split(" rejected")
            .next()
            .expect("rejected number")
            .parse()
            .expect("rejected number");
        let panicked: usize = rest
            .split(" rejected, ")
            .nth(1)
            .expect("panicked count")
            .split(" panicked")
            .next()
            .expect("panicked number")
            .parse()
            .expect("panicked number");
        assert_eq!(panicked, 0, "fuzz mutant panicked: {line}");
        assert_eq!(accepted + rejected + panicked, 500, "fuzz total: {line}");
        counts.push((accepted, rejected));
    }
    assert_eq!(
        counts.as_slice(),
        [
            (12, 488),  // project
            (13, 487),  // schematic
            (49, 451),  // pdk
            (105, 395), // netlist
            (32, 468),  // results
            (70, 430),  // rpc_request
            (22, 478),  // rpc_response
            (11, 489),  // drc_deck
            (23, 477),  // lvs_deck
            (12, 488),  // pex_deck
        ],
        "seeded fuzz counts changed; they must be identical on every platform"
    );
}
