//! Replays every recorded GDSII framing case, including the HEADER prefix
//! validation outcome, exactly as the M1 format oracle dumps it.

use std::path::PathBuf;

use icstudio_project::gds;

fn oracle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/formats")
}

fn hex_decode(text: &str) -> Vec<u8> {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).unwrap();
            u8::from_str_radix(pair, 16).unwrap()
        })
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The recorded oracle dump: framing outcome, every record, then prefix validation.
fn dump(input: &[u8]) -> String {
    let mut output = String::new();
    match gds::parse(input) {
        Ok(records) => {
            output.push_str("ok\n");
            for record in records {
                output.push_str(&format!(
                    "record\t{}\t{:02x}\t{:02x}\t{}\n",
                    record.offset,
                    record.record_type,
                    record.data_type,
                    hex_encode(&record.payload)
                ));
            }
        }
        Err(error) => {
            output = format!("error\t{}\n", error.0);
        }
    }
    match gds::validate_library_prefix(input) {
        Ok(()) => output.push_str("prefix\tok\n"),
        Err(error) => output.push_str(&format!("prefix\terror\t{}\n", error.0)),
    }
    output
}

#[test]
fn every_recorded_format_case_matches() {
    let mut names: Vec<String> = std::fs::read_dir(oracle())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".input"))
        .map(|name| name.trim_end_matches(".input").to_string())
        .collect();
    names.sort();
    assert!(!names.is_empty());
    for name in names {
        let input = std::fs::read_to_string(oracle().join(format!("{name}.input"))).unwrap();
        let expected = std::fs::read_to_string(oracle().join(format!("{name}.expected"))).unwrap();
        assert_eq!(expected, dump(&hex_decode(&input)), "{name}");
    }
}
