//! Replays the recorded RPC envelope encode/decode corpus.

use std::path::PathBuf;

use icstudio_worker::{Request, Response};

fn oracle() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle/rpc")
}

fn case_names(directory: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(oracle().join(directory))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".input"))
        .map(|name| name.trim_end_matches(".input").to_string())
        .collect();
    names.sort();
    names
}

fn read(directory: &str, name: &str, extension: &str) -> String {
    std::fs::read_to_string(oracle().join(directory).join(format!("{name}.{extension}")))
        .unwrap_or_else(|_| panic!("missing {directory}/{name}.{extension}"))
}

fn exists(directory: &str, name: &str, extension: &str) -> bool {
    oracle()
        .join(directory)
        .join(format!("{name}.{extension}"))
        .is_file()
}

#[test]
fn encoding_matches_the_recorded_envelopes() {
    for name in case_names("encode") {
        let input = read("encode", &name, "input");
        let fields: Vec<&str> = input.split('\t').collect();
        if name.starts_with("response") {
            let response = Response::new(fields[0], fields[1] == "ok", fields[2]).unwrap();
            assert_eq!(
                read("encode", &name, "expected"),
                response.encode(),
                "{name}"
            );
            continue;
        }
        let revision: u64 = fields[2].parse().unwrap();
        if exists("encode", &name, "error") {
            let error =
                Request::new(fields[0], fields[1], revision, fields[3], fields[4]).unwrap_err();
            assert_eq!(read("encode", &name, "error"), error.0, "{name}");
        } else {
            let request =
                Request::new(fields[0], fields[1], revision, fields[3], fields[4]).unwrap();
            assert_eq!(
                read("encode", &name, "expected"),
                request.encode(),
                "{name}"
            );
        }
    }
}

#[test]
fn decoding_matches_the_recorded_outcome() {
    for name in case_names("decode") {
        let line = read("decode", &name, "input");
        let outcome = if line.starts_with("request\t") {
            Request::decode(&line).map(|request| request.encode())
        } else {
            Response::decode(&line).map(|response| response.encode())
        };
        if exists("decode", &name, "error") {
            assert_eq!(
                read("decode", &name, "error"),
                outcome.unwrap_err().0,
                "{name}"
            );
        } else {
            assert_eq!(
                read("decode", &name, "expected"),
                outcome.unwrap(),
                "{name}"
            );
        }
    }
}
