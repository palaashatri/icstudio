//! Replays every recorded result-database case, plus the recorded fixture files
//! and their summary JSON.

use std::path::PathBuf;

use icstudio_results::ResultCodec;

fn oracle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/results")
}

fn case_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(oracle().join("cases"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".input"))
        .map(|name| name.trim_end_matches(".input").to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn every_recorded_result_case_matches() {
    let names = case_names();
    assert!(!names.is_empty());
    for name in names {
        let input =
            std::fs::read_to_string(oracle().join("cases").join(format!("{name}.input"))).unwrap();
        let expected_path = oracle().join("cases").join(format!("{name}.expected"));
        let error_path = oracle().join("cases").join(format!("{name}.error"));
        if expected_path.is_file() {
            let expected = std::fs::read_to_string(expected_path).unwrap();
            let results =
                ResultCodec::deserialize(&input).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                expected,
                ResultCodec::serialize(&results).unwrap(),
                "{name}"
            );
        } else {
            let expected_error = std::fs::read_to_string(error_path).unwrap();
            let actual_error = ResultCodec::deserialize(&input).unwrap_err();
            assert_eq!(expected_error, actual_error.0, "{name}");
        }
    }
}

#[test]
fn recorded_fixtures_match_their_summaries() {
    for (fixture, summary) in [
        ("fixture.icres", "fixture-summary.json"),
        ("special-values.icres", "special-values-summary.json"),
    ] {
        let text = std::fs::read_to_string(oracle().join(fixture)).unwrap();
        let results = ResultCodec::deserialize(&text).unwrap();
        assert_eq!(text, ResultCodec::serialize(&results).unwrap(), "{fixture}");
        let expected = std::fs::read_to_string(oracle().join(summary)).unwrap();
        assert_eq!(expected, results.summary_json().unwrap(), "{summary}");
    }
}
