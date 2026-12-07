//! Replays every recorded netlist case: parse and canonicalize, or reproduce
//! the recorded diagnostic exactly.

use std::path::PathBuf;

use icstudio_netlist::{SpiceParser, SpiceWriter};

fn cases() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/netlist/cases")
}

fn case_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(cases())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".input"))
        .map(|name| name.trim_end_matches(".input").to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn every_recorded_netlist_case_matches() {
    let names = case_names();
    assert!(!names.is_empty());
    for name in names {
        let input = std::fs::read_to_string(cases().join(format!("{name}.input"))).unwrap();
        let expected_path = cases().join(format!("{name}.expected"));
        let error_path = cases().join(format!("{name}.error"));
        if expected_path.is_file() {
            let expected = std::fs::read_to_string(expected_path).unwrap();
            let netlist = SpiceParser::parse(&input).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                expected,
                SpiceWriter::canonical_text(&netlist).unwrap(),
                "{name}"
            );
        } else {
            let expected_error = std::fs::read_to_string(error_path).unwrap();
            let actual_error = SpiceParser::parse(&input).unwrap_err();
            assert_eq!(expected_error, actual_error.0, "{name}");
        }
    }
}
