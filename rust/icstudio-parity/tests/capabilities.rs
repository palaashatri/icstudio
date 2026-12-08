//! M8 capability-matrix audit tests: the repository matrix passes, the
//! recorded TOML is fresh and round-trips, and an unearned accepted status, a
//! tier mismatch, a duplicate id, an unknown tier/milestone, and an empty name
//! each fail with the offending capability id.
//!
//! Set `ICSTUDIO_RECORD_AUDIT=1` to rewrite the recorded matrix deliberately.

use icstudio_parity::capabilities::{self, Matrix, MatrixDocument};

/// Two milestones: one accepted, one not.
const TRUTH: &str =
    r#"{"milestones":[{"id":"M1","status":"accepted"},{"id":"M2","status":"not-started"}]}"#;

fn capability(id: &str, name: &str, status: &str, tier: i64, milestone: &str) -> String {
    format!(
        r#"{{"id":"{id}","name":"{name}","status":"{status}","tier":{tier},"milestone":"{milestone}"}}"#
    )
}

fn matrix(records: &[String]) -> Matrix {
    Matrix::from_json(
        &format!(r#"{{"capabilities":[{}]}}"#, records.join(",")),
        TRUTH,
    )
    .expect("the synthetic capability matrix parses")
}

fn failures(matrix: &Matrix) -> Vec<String> {
    matrix.audit().failures()
}

fn repository() -> Matrix {
    Matrix::load(&capabilities::repository_root()).expect("the repository capability matrix loads")
}

#[test]
fn the_repository_capability_matrix_passes() {
    let matrix = repository();
    let report = matrix.audit();
    assert!(
        report.all_passed(),
        "capability matrix failures: {:#?}",
        report.failures()
    );
}

#[test]
fn the_recorded_matrix_matches_a_fresh_render() {
    let matrix = repository();
    let fresh = matrix.render().expect("the repository matrix renders");
    let path = capabilities::default_matrix_path();
    match std::fs::read_to_string(&path) {
        Ok(recorded) if recorded == fresh => {}
        _ if std::env::var("ICSTUDIO_RECORD_AUDIT").as_deref() == Ok("1") => {
            std::fs::write(&path, &fresh).expect("write recorded matrix");
        }
        Ok(recorded) => panic!(
            "recorded matrix {} is stale; rerun with ICSTUDIO_RECORD_AUDIT=1\n--- recorded ---\n{recorded}\n--- fresh ---\n{fresh}",
            path.display()
        ),
        Err(error) => panic!(
            "cannot read {}: {error}; rerun with ICSTUDIO_RECORD_AUDIT=1",
            path.display()
        ),
    }
}

#[test]
fn the_rendered_matrix_round_trips() {
    let matrix = repository();
    let document = matrix.document().expect("the repository matrix documents");
    let text = document.render();
    let parsed = MatrixDocument::parse(&text).expect("the rendered matrix parses");
    assert_eq!(document, parsed);
    assert_eq!(text, parsed.render());
    // Deterministic: a second render is byte-identical.
    assert_eq!(
        text,
        matrix
            .render()
            .expect("the repository matrix renders again")
    );
}

#[test]
fn an_unearned_accepted_status_fails() {
    for status in ["accepted", "implemented"] {
        let matrix = matrix(&[capability("CAP-SYNTH", "Synthetic", status, 0, "M2")]);
        let failures = failures(&matrix);
        assert!(
            failures.iter().any(|failure| failure.contains("CAP-SYNTH")
                && failure.contains(&format!("status '{status}'"))
                && failure.contains("M2 is not accepted")),
            "{failures:#?}"
        );
    }
}

#[test]
fn a_tier_mismatch_fails() {
    // A declared Tier 1 in a milestone that is not accepted.
    let unearned = matrix(&[capability("CAP-TIER1", "Synthetic", "planned", 1, "M2")]);
    let unearned_failures = failures(&unearned);
    assert!(
        unearned_failures
            .iter()
            .any(|failure| failure.contains("CAP-TIER1")
                && failure.contains("Tier 1 but milestone M2 is not accepted")),
        "{unearned_failures:#?}"
    );

    // An accepted milestone whose capability is not Tier 1.
    let unlisted = matrix(&[capability("CAP-TIER2", "Synthetic", "planned", 2, "M1")]);
    let unlisted_failures = failures(&unlisted);
    assert!(
        unlisted_failures
            .iter()
            .any(|failure| failure.contains("CAP-TIER2")
                && failure.contains("milestone M1 is accepted but the matrix tier is 2, not 1")),
        "{unlisted_failures:#?}"
    );
}

#[test]
fn a_duplicate_id_fails() {
    let matrix = matrix(&[
        capability("CAP-DUP", "First", "planned", 0, "M2"),
        capability("CAP-DUP", "Second", "planned", 0, "M2"),
    ]);
    let failures = failures(&matrix);
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("CAP-DUP") && failure.contains("2 times")),
        "{failures:#?}"
    );
}

#[test]
fn unknown_tiers_and_milestones_fail() {
    let matrix = matrix(&[
        capability("CAP-TIER", "Synthetic", "planned", 7, "M1"),
        capability("CAP-MILE", "Synthetic", "planned", 0, "M9"),
    ]);
    let failures = failures(&matrix);
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("CAP-TIER") && failure.contains("tier 7")),
        "{failures:#?}"
    );
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("CAP-MILE") && failure.contains("M9")),
        "{failures:#?}"
    );
}

#[test]
fn an_empty_name_fails() {
    let matrix = matrix(&[capability("CAP-NAME", "", "planned", 0, "M2")]);
    let failures = failures(&matrix);
    assert!(
        failures
            .iter()
            .any(|failure| failure.contains("CAP-NAME") && failure.contains("empty name")),
        "{failures:#?}"
    );
}

#[test]
fn a_failed_audit_is_not_rendered() {
    let matrix = matrix(&[capability("CAP-BAD", "Synthetic", "accepted", 0, "M2")]);
    assert!(matrix.document().is_err());
}
