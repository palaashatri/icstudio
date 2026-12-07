//! Replays every recorded PDK case: a `.input` with either an `.expected`
//! canonical encoding or an `.error` message must behave exactly as recorded.

use std::path::PathBuf;

use icstudio_pdk::PdkCodec;

fn cases() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/pdk/cases")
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
fn every_recorded_pdk_case_matches() {
    let names = case_names();
    assert!(!names.is_empty());
    for name in names {
        let input = std::fs::read_to_string(cases().join(format!("{name}.input"))).unwrap();
        let expected_path = cases().join(format!("{name}.expected"));
        let error_path = cases().join(format!("{name}.error"));
        if expected_path.is_file() {
            let expected = std::fs::read_to_string(expected_path).unwrap();
            let technology =
                PdkCodec::deserialize(&input).unwrap_or_else(|e| panic!("{name}: {e}"));
            let actual = PdkCodec::serialize(&technology).unwrap();
            assert_eq!(expected, actual, "{name}");
        } else {
            let expected_error = std::fs::read_to_string(error_path).unwrap();
            let actual_error = PdkCodec::deserialize(&input).unwrap_err();
            assert_eq!(expected_error, actual_error.0, "{name}");
        }
    }
}

#[test]
fn recorded_open_demo_file_round_trips() {
    let path = cases().parent().unwrap().join("open-demo.pdk");
    let text = std::fs::read_to_string(path).unwrap();
    let technology = PdkCodec::deserialize(&text).unwrap();
    assert_eq!(text, PdkCodec::serialize(&technology).unwrap());
    assert_eq!(technology.layer("metal1", "pin").unwrap().gds_datatype, 16);
}
