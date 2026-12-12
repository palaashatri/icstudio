//! Parity harness acceptance tests: the registry runs and passes, every
//! engine family is represented, two runs are byte-identical, the audit file
//! round-trips, the recorded audit matches a fresh run, the accuracy
//! envelopes cover every engine with sourced claims, and a deliberately
//! broken check is reported as failed (negative control).

use std::collections::BTreeSet;

use icstudio_parity::{
    Audit, Check, canonical, checks, convergence, default_audit_path, default_envelopes_path,
    registry, run_all, run_audit,
};

#[test]
fn the_registry_runs_and_every_check_passes() {
    let checks = run_all();
    assert_eq!(checks.len(), registry().len());
    let failures: Vec<String> = checks
        .iter()
        .filter(|check| !check.passed)
        .map(|check| {
            format!(
                "{}/{}: expected {} measured {} ({})",
                check.engine, check.name, check.expected, check.measured, check.detail
            )
        })
        .collect();
    assert!(failures.is_empty(), "failed checks: {failures:#?}");
}

#[test]
fn every_engine_family_is_represented() {
    let engines: BTreeSet<String> = run_all().into_iter().map(|check| check.engine).collect();
    for engine in [
        "spice",
        "drc",
        "lvs",
        "pex",
        "emir",
        "thermal",
        "photonics",
        "em3d",
        "models",
        "experiment",
    ] {
        assert!(
            engines.contains(engine),
            "engine {engine} has no check; registered: {engines:?}"
        );
    }
}

#[test]
fn every_convergence_study_passes() {
    let records = convergence::studies();
    assert!(!records.is_empty());
    let failures: Vec<String> = records
        .iter()
        .filter(|record| !record.passed)
        .map(|record| format!("{}/{}: {}", record.engine, record.case, record.verdict))
        .collect();
    assert!(
        failures.is_empty(),
        "failed convergence studies: {failures:#?}"
    );
}

#[test]
fn two_runs_are_byte_identical() {
    let first = run_audit();
    let second = run_audit();
    assert_eq!(first, second);
    assert_eq!(first.to_json(), second.to_json());
}

#[test]
fn the_audit_json_round_trips() {
    let audit = run_audit();
    let text = audit.to_json();
    let parsed = Audit::from_json(&text).expect("the audit JSON parses");
    // In-memory measurements stay exact (the analytic criterion uses them);
    // the record is canonical, so equality is asserted on the serialized form.
    assert_eq!(audit.to_json(), parsed.to_json());
    assert_eq!(text, parsed.to_json());
}

#[test]
fn the_recorded_audit_matches_a_fresh_run() {
    let path = default_audit_path();
    let recorded = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let recorded = Audit::from_json(&recorded).expect("the recorded audit parses");
    let differences = recorded.record_differences(&run_audit());
    assert!(
        differences.is_empty(),
        "the recorded audit at {} is stale; rerun cargo run -p icstudio-parity:\n{differences:#?}",
        path.display()
    );
}

/// Moves `value` by `ulps` representable steps; zero and non-finite values are
/// left alone (a zero has no meaningful ULP neighbourhood here).
fn nudge(value: f64, ulps: u64) -> f64 {
    if value == 0.0 || !value.is_finite() {
        return value;
    }
    let bits = value.to_bits();
    f64::from_bits(if value > 0.0 {
        bits + ulps
    } else {
        bits - ulps
    })
}

/// A few ULPs of platform difference in any measurement still match the
/// record; the comparison, not the rounded text, is what CI relies on.
#[test]
#[allow(clippy::excessive_precision)] // the Windows literal is the exact reported value
fn last_bit_perturbations_do_not_change_the_record() {
    // The known cross-platform pair for one em3d measurement.
    let macos = 367.90142977415746_f64;
    let windows = 367.90142977415714_f64;
    assert_ne!(macos, windows);
    assert_eq!(canonical(macos), canonical(windows));

    let audit = run_audit();
    let mut perturbed = audit.clone();
    for check in &mut perturbed.checks {
        check.expected = nudge(check.expected, 4);
        check.measured = nudge(check.measured, 4);
        check.tolerance = nudge(check.tolerance, 4);
    }
    for record in &mut perturbed.convergence {
        for value in &mut record.values {
            *value = nudge(*value, 4);
        }
        for error in &mut record.errors {
            *error = nudge(*error, 4);
        }
        record.observed_order = record.observed_order.map(|order| nudge(order, 4));
    }
    let differences = audit.record_differences(&perturbed);
    assert!(differences.is_empty(), "{differences:#?}");
}

/// Canonical rounding is not a licence to ignore real regressions.
#[test]
fn a_real_value_change_is_still_detected() {
    let audit = run_audit();
    let mut changed = audit.clone();
    let check = changed
        .checks
        .iter_mut()
        .find(|check| check.measured.abs() > 1e-6)
        .expect("the audit has a non-trivial measurement");
    check.measured *= 1.01;
    assert!(!audit.record_differences(&changed).is_empty());

    let value = 367.90142977415746_f64;
    assert_ne!(canonical(value), canonical(value * 1.01));
}

#[test]
fn the_accuracy_envelopes_cover_every_engine_with_sourced_claims() {
    let path = default_envelopes_path();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let engines: BTreeSet<String> = run_all().into_iter().map(|check| check.engine).collect();
    let mut seen = BTreeSet::new();
    for block in text.split("[[engine]]").skip(1) {
        let id = block
            .lines()
            .find_map(|line| line.strip_prefix("id = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .expect("every engine block has an id");
        assert!(
            block.lines().any(|line| line.starts_with("version = ")),
            "{id} has no version"
        );
        for key in [
            "supported_analyses",
            "accuracy_limits",
            "unsupported_constructs",
        ] {
            assert!(block.contains(&format!("{key} = [")), "{id} has no {key}");
        }
        for line in block
            .lines()
            .filter(|line| line.trim_start().starts_with("{ "))
        {
            assert!(
                line.contains("source = "),
                "{id}: claim without a source: {line}"
            );
        }
        seen.insert(id.to_string());
    }
    assert_eq!(
        seen, engines,
        "envelope engines differ from audited engines"
    );
}

#[test]
fn a_deliberately_broken_check_is_reported_as_failed() {
    // Negative control: the real divider check passes, and the same engine
    // measurement compared with a wrong reference value must fail.
    let good = checks::spice::divider();
    assert!(good.passed, "the divider check must pass first");
    let broken = Check::relative(
        "spice",
        "divider_broken",
        4.0,
        good.measured,
        1e-8,
        "negative control: wrong expected value",
    );
    assert!(!broken.passed);
    let audit = Audit::new(vec![good, broken], Vec::new());
    assert_eq!(1, audit.passed());
    assert_eq!(1, audit.failed());
    assert!(!audit.all_passed());
    let summaries = audit.engines();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].failed, 1);
    assert!(audit.to_text().contains("FAIL"));
}

#[test]
fn the_binary_writes_an_audit_and_checks_it() {
    let binary = env!("CARGO_BIN_EXE_icstudio-parity");
    let path =
        std::env::temp_dir().join(format!("icstudio-parity-test-{}.json", std::process::id()));
    let output = std::process::Command::new(binary)
        .args(["--format", "text", "--audit"])
        .arg(&path)
        .output()
        .expect("the parity binary runs");
    assert!(
        output.status.success(),
        "status {:?}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("0 failed"), "{text}");
    let written = std::fs::read_to_string(&path).expect("the binary wrote the audit");
    let written = Audit::from_json(&written).expect("the written audit parses");
    let differences = written.record_differences(&run_audit());
    assert!(differences.is_empty(), "{differences:#?}");
    let checked = std::process::Command::new(binary)
        .args(["--check", "--audit"])
        .arg(&path)
        .output()
        .expect("the parity binary runs");
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let _ = std::fs::remove_file(&path);
}
