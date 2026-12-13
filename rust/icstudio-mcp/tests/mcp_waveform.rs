//! `waveform.import_vcd`, `waveform.import_fst`, `waveform.export_vcd`,
//! `waveform.export_fst`, `waveform.export`, and `waveform.stats`: bounded
//! VCD/FST import over the active project, traversal rejection,
//! missing/malformed failures, signal/preview caps, the persist round
//! trip through `icstudio://result/{runId}`, threshold-digital file
//! export, and per-signal statistics of a persisted run.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal, read_fst, read_vcd};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-waveform-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn serve(server: &McpServer, requests: &[String]) -> Vec<JsonValue> {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| parse(line).expect("response is JSON"))
        .collect()
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

fn resource_read(id: u64, uri: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/read\",\"params\":{{\"uri\":\"{uri}\"}}}}"
    )
}

fn resources_list(id: u64) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/list\",\"params\":{{}}}}")
}

fn structured(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful result: {response:?}"))
        .get("structuredContent")
        .expect("structured content")
}

fn error_code(response: &JsonValue) -> i64 {
    response
        .get("error")
        .expect("error response")
        .get("code")
        .expect("error code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

/// Text of the first content entry of a successful resource read.
fn resource_text(response: &JsonValue) -> String {
    response
        .get("result")
        .expect("successful resource read")
        .get("contents")
        .expect("contents")
        .as_array()
        .expect("contents array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("text body")
        .to_string()
}

/// An openable project root in a fresh temp directory.
fn vcd_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "vcd-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    root
}

fn write_file(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, text).unwrap();
}

fn write_bytes(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, bytes).unwrap();
}

/// `top.clk` toggles 0/1/0 and `top.q` goes 0/0/x (NaN) over t = 0/10/20.
fn small_vcd() -> &'static str {
    "$timescale 1ns $end\n\
     $scope module top $end\n\
     $var wire 1 ! clk $end\n\
     $var wire 1 \" q $end\n\
     $upscope $end\n\
     $enddefinitions $end\n\
     #0\n\
     0!\n\
     0\"\n\
     #10\n\
     1!\n\
     #20\n\
     0!\n\
     x\"\n"
}

/// 20 nets over 300 timestamps: beyond both summary caps (16 signals,
/// 256 preview points). `n00` toggles every step; the rest hold 0.
fn capped_vcd() -> String {
    let code = |index: usize| (b'!' + index as u8) as char;
    let mut text = String::new();
    for index in 0..20 {
        text.push_str(&format!("$var wire 1 {} n{index:02} $end\n", code(index)));
    }
    text.push_str("$enddefinitions $end\n#0\n");
    for index in 0..20 {
        text.push_str(&format!("0{}\n", code(index)));
    }
    for step in 1..300 {
        text.push_str(&format!("#{step}\n"));
        text.push_str(if step % 2 == 1 { "1!\n" } else { "0!\n" });
    }
    text
}

// Minimal valid FST stream (497 bytes) produced by the test-builder
// logic in `icstudio-results` (`vcd.rs` test helpers: big-endian block
// framing, a 321-byte header with timescale -9, a raw geometry block
// `[1]`, a zlib hierarchy block for scope `top` / wire var `clk`
// (length 1), and one `FST_BL_VCDATA_DYN_ALIAS2` block whose bits
// array is `0` at time 0 and whose single scalar wave changes `clk`
// to `1` at time 5). `icstudio-mcp` has no FST writer and does not
// depend on `flate2`, so the builder's output bytes are embedded
// here (copied from the `icstudio-cli` results-import FST test) as an
// escaped byte-string literal instead of being rebuilt in-test.
// Decoding it with `icstudio_results::read_fst` yields one signal,
// `top.clk`, on axis `[0, 5]` with values `[0, 1]`.
const FST_FIXTURE: &[u8] = b"\
    \x00\x00\x00\x00\x00\x00\x00\x01\x49\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x05\x40\x05\xbf\x0a\x8b\x14\x57\
    \x69\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x01\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\
    \x01\x00\x00\x00\x00\x00\x00\x00\x01\xf7\x74\x65\x73\x74\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x00\x00\x00\x00\x00\
    \x00\x00\x63\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x05\x00\x00\x00\x00\x00\x00\x00\x02\x01\x09\x01\x78\x9c\
    \x33\x00\x00\x00\x31\x00\x31\x01\x5a\x01\x78\x9c\x63\x03\x00\x00\
    \x07\x00\x07\x03\x00\x00\x00\x00\x00\x00\x00\x01\x78\x9c\x63\x60\
    \x05\x00\x00\x07\x00\x06\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\
    \x00\x00\x00\x00\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x02\x03\x00\
    \x00\x00\x00\x00\x00\x00\x19\x00\x00\x00\x00\x00\x00\x00\x01\x00\
    \x00\x00\x00\x00\x00\x00\x01\x01\x04\x00\x00\x00\x00\x00\x00\x00\
    \x28\x00\x00\x00\x00\x00\x00\x00\x10\x78\x9c\xfb\xc7\x50\x92\x5f\
    \xc0\xc0\x20\xc0\x90\x9c\x93\xcd\xc0\xc8\xf0\x1f\x00\x2a\x11\x04\
    \x9c";

fn signal_named<'a>(signals: &'a [JsonValue], name: &str) -> &'a JsonValue {
    signals
        .iter()
        .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(name))
        .unwrap_or_else(|| panic!("signal '{name}' in {signals:?}"))
}

#[test]
fn import_vcd_returns_the_bounded_result_summary() {
    let root = vcd_project();
    write_file(&root, "waves/top.vcd", small_vcd());
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "waveform.import_vcd",
            "{\"path\":\"waves/top.vcd\"}",
        )],
    );
    let summary = structured(&responses[0]);
    let manifest = summary.get("manifest").expect("manifest");
    assert_eq!(
        manifest.get("runId").and_then(JsonValue::as_str),
        Some("vcd-import")
    );
    assert_eq!(
        manifest.get("analysis").and_then(JsonValue::as_str),
        Some("digital")
    );
    assert_eq!(
        summary.get("signalCount").and_then(JsonValue::as_i64),
        Some(2)
    );
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(false)));
    assert!(summary.get("persistedRun").is_none());

    let signals = summary.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 2);
    let clk = signal_named(signals, "top.clk");
    assert_eq!(clk.get("unit").and_then(JsonValue::as_str), Some("logic"));
    assert_eq!(clk.get("samples").and_then(JsonValue::as_i64), Some(3));
    assert_eq!(clk.get("min").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(clk.get("max").and_then(JsonValue::as_f64), Some(1.0));
    assert_eq!(clk.get("first").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(clk.get("last").and_then(JsonValue::as_f64), Some(0.0));
    let preview: Vec<(f64, f64)> = clk
        .get("preview")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            let pair = point.as_array().unwrap();
            (pair[0].as_f64().unwrap(), pair[1].as_f64().unwrap())
        })
        .collect();
    assert_eq!(preview, [(0.0, 0.0), (10.0, 1.0), (20.0, 0.0)]);

    // The `x` on `top.q` at t=20 is NaN, rendered as JSON null.
    let q = signal_named(signals, "top.q");
    assert_eq!(q.get("last"), Some(&JsonValue::Null));
    let q_preview = q.get("preview").unwrap().as_array().unwrap();
    assert_eq!(q_preview[2].as_array().unwrap()[1], JsonValue::Null);

    // Without persist nothing is stored.
    assert!(!root.join(".icstudio/results").exists());
}

#[test]
fn import_vcd_caps_signals_and_preview_points() {
    let root = vcd_project();
    write_file(&root, "big.vcd", &capped_vcd());
    let server = McpServer::new(root.clone(), Some(root));

    let responses = serve(
        &server,
        &[tool_call(
            2,
            "waveform.import_vcd",
            "{\"path\":\"big.vcd\"}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("signalCount").and_then(JsonValue::as_i64),
        Some(20)
    );
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(true)));
    let signals = summary.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 16);
    for signal in signals {
        let preview = signal.get("preview").unwrap().as_array().unwrap();
        assert_eq!(preview.len(), 256);
    }
    let first = signal_named(signals, "n00");
    let preview = first.get("preview").unwrap().as_array().unwrap();
    // Decimation keeps both endpoints: t=0 (0) and t=299 (1, an odd step).
    assert_eq!(preview[0].as_array().unwrap()[0].as_f64(), Some(0.0));
    assert_eq!(preview[255].as_array().unwrap()[0].as_f64(), Some(299.0));
    assert_eq!(preview[255].as_array().unwrap()[1].as_f64(), Some(1.0));
}

#[test]
fn import_vcd_rejects_traversal_and_absolute_paths() {
    let root = vcd_project();
    let server = McpServer::new(root.clone(), Some(root));
    let arguments = [
        "{\"path\":\"/tmp/abs.vcd\"}",
        "{\"path\":\"../escape.vcd\"}",
        "{\"path\":\"waves/../../escape.vcd\"}",
        "{\"path\":\"\"}",
        // The path field itself is required.
        "{}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 10, "waveform.import_vcd", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[1]).contains(".."));
    assert!(error_message(&responses[4]).contains("path"));
}

#[test]
fn import_vcd_maps_missing_and_malformed_files_to_32001() {
    let root = vcd_project();
    write_file(
        &root,
        "bad.vcd",
        "$frobnicate x $end\n$enddefinitions $end\n",
    );
    let server = McpServer::new(root.clone(), Some(root));

    let responses = serve(
        &server,
        &[
            tool_call(20, "waveform.import_vcd", "{\"path\":\"missing.vcd\"}"),
            tool_call(21, "waveform.import_vcd", "{\"path\":\"bad.vcd\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing.vcd"));
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("unknown VCD section"),
        "{}",
        error_message(&responses[1])
    );
}

#[test]
fn import_vcd_persist_round_trips_through_the_result_resource() {
    let root = vcd_project();
    write_file(&root, "top.vcd", small_vcd());
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            30,
            "waveform.import_vcd",
            "{\"path\":\"top.vcd\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run")
        .to_string();
    assert_eq!(run, "vcd-import");
    assert_eq!(
        summary.get("signalCount").and_then(JsonValue::as_i64),
        Some(2)
    );

    // The exact result set is stored under .icstudio/results/<runId>/.
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run))
        .expect("persisted result set");
    assert_eq!(stored.manifest().run_id, run);
    assert_eq!(stored.signals().len(), 2);
    assert_eq!(stored.signals()["top.clk"].values, [0.0, 1.0, 0.0]);
    assert!(stored.signals()["top.q"].values[2].is_nan());

    // And it reads back through the bounded result resource.
    let uri = format!("icstudio://result/{run}");
    let responses = serve(&server, &[resources_list(31), resource_read(32, &uri)]);
    let uris: Vec<&str> = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(uris.contains(&uri.as_str()), "{uris:?}");
    let body = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        body.get("manifest")
            .unwrap()
            .get("runId")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
    assert_eq!(body.get("signalCount").and_then(JsonValue::as_i64), Some(2));
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 2);
    assert_eq!(
        signal_named(signals, "top.clk")
            .get("max")
            .and_then(JsonValue::as_f64),
        Some(1.0)
    );
}

#[test]
fn import_fst_returns_the_bounded_result_summary() {
    let root = vcd_project();
    write_bytes(&root, "waves/top.fst", FST_FIXTURE);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            130,
            "waveform.import_fst",
            "{\"path\":\"waves/top.fst\"}",
        )],
    );
    let summary = structured(&responses[0]);
    let manifest = summary.get("manifest").expect("manifest");
    assert_eq!(
        manifest.get("runId").and_then(JsonValue::as_str),
        Some("fst-import")
    );
    assert_eq!(
        manifest.get("analysis").and_then(JsonValue::as_str),
        Some("digital")
    );
    assert_eq!(
        manifest.get("solver").and_then(JsonValue::as_str),
        Some("fst")
    );
    assert_eq!(
        summary.get("signalCount").and_then(JsonValue::as_i64),
        Some(1)
    );
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(false)));
    assert!(summary.get("persistedRun").is_none());

    let signals = summary.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 1);
    let clk = signal_named(signals, "top.clk");
    assert_eq!(clk.get("unit").and_then(JsonValue::as_str), Some("logic"));
    assert_eq!(clk.get("samples").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(clk.get("min").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(clk.get("max").and_then(JsonValue::as_f64), Some(1.0));
    assert_eq!(clk.get("first").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(clk.get("last").and_then(JsonValue::as_f64), Some(1.0));
    let preview: Vec<(f64, f64)> = clk
        .get("preview")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|point| {
            let pair = point.as_array().unwrap();
            (pair[0].as_f64().unwrap(), pair[1].as_f64().unwrap())
        })
        .collect();
    assert_eq!(preview, [(0.0, 0.0), (5.0, 1.0)]);

    // Without persist nothing is stored.
    assert!(!root.join(".icstudio/results").exists());
}

#[test]
fn import_fst_persist_round_trips_through_the_result_resource() {
    let root = vcd_project();
    write_bytes(&root, "waves/top.fst", FST_FIXTURE);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            131,
            "waveform.import_fst",
            "{\"path\":\"waves/top.fst\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run")
        .to_string();
    assert_eq!(run, "fst-import");
    assert_eq!(
        summary.get("signalCount").and_then(JsonValue::as_i64),
        Some(1)
    );

    // The exact result set is stored under .icstudio/results/<runId>/ and
    // reopens equal to the reader's result set.
    let expected = read_fst(FST_FIXTURE).expect("parse fixture FST");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run))
        .expect("persisted result set");
    assert_eq!(stored, expected);
    assert_eq!(stored.manifest().run_id, run);
    assert_eq!(stored.signals().len(), 1);
    assert_eq!(stored.signals()["top.clk"].axis, [0.0, 5.0]);
    assert_eq!(stored.signals()["top.clk"].values, [0.0, 1.0]);
    assert_eq!(stored.signals()["top.clk"].unit, "logic");

    // And it reads back through the bounded result resource.
    let uri = format!("icstudio://result/{run}");
    let responses = serve(&server, &[resources_list(132), resource_read(133, &uri)]);
    let uris: Vec<&str> = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(uris.contains(&uri.as_str()), "{uris:?}");
    let body = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        body.get("manifest")
            .unwrap()
            .get("runId")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
    assert_eq!(body.get("signalCount").and_then(JsonValue::as_i64), Some(1));
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 1);
    assert_eq!(
        signal_named(signals, "top.clk")
            .get("max")
            .and_then(JsonValue::as_f64),
        Some(1.0)
    );
}

#[test]
fn import_fst_rejects_traversal_absolute_paths_and_bad_arguments() {
    let root = vcd_project();
    write_bytes(&root, "waves/top.fst", FST_FIXTURE);
    let server = McpServer::new(root.clone(), Some(root));
    let arguments = [
        "{\"path\":\"/tmp/abs.fst\"}",
        "{\"path\":\"../escape.fst\"}",
        "{\"path\":\"waves/../../escape.fst\"}",
        "{\"path\":\"\"}",
        // The path field itself is required and must be a string, and
        // persist must be a boolean (the same discipline as import_vcd).
        "{}",
        "{\"path\":123}",
        "{\"path\":\"waves/top.fst\",\"persist\":\"yes\"}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 140, "waveform.import_fst", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[0]).contains("FST"));
    assert!(error_message(&responses[1]).contains(".."));
    assert!(error_message(&responses[4]).contains("path"));
}

#[test]
fn import_fst_maps_missing_and_malformed_files_to_32001() {
    let root = vcd_project();
    write_bytes(&root, "bad.fst", b"not an fst file");
    write_bytes(&root, "empty.fst", b"");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            tool_call(150, "waveform.import_fst", "{\"path\":\"missing.fst\"}"),
            tool_call(151, "waveform.import_fst", "{\"path\":\"bad.fst\"}"),
            tool_call(152, "waveform.import_fst", "{\"path\":\"empty.fst\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot read FST 'missing.fst':"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("invalid FST 'bad.fst':"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(error_code(&responses[2]), -32001);
    assert!(
        error_message(&responses[2]).contains("invalid FST 'empty.fst':"),
        "{}",
        error_message(&responses[2])
    );
    // Nothing was persisted for any refused import.
    assert!(!root.join(".icstudio/results").exists());
}

#[test]
fn import_fst_requires_an_active_project() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            160,
            "waveform.import_fst",
            "{\"path\":\"top.fst\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

/// Stored fixture for export: a sine-like sweep (midpoint 0), a square wave
/// (midpoint 0.5), and a signal with a NaN sample (x) over t = 0/10/20/30.
fn export_fixture(root: &Path, run_id: &str) {
    let manifest = RunManifest {
        run_id: run_id.to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 1,
        analysis: "transient".to_string(),
        input_hash: "export".to_string(),
        solver: "test".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let axis = vec![0.0, 10.0, 20.0, 30.0];
    let results = ResultSet::new(
        manifest,
        [
            Signal {
                name: "v(in)".to_string(),
                unit: "V".to_string(),
                axis: axis.clone(),
                values: vec![-1.0, -0.25, 0.25, 1.0],
            },
            Signal {
                name: "clk".to_string(),
                unit: "V".to_string(),
                axis: axis.clone(),
                values: vec![0.0, 0.0, 1.0, 1.0],
            },
            Signal {
                name: "q".to_string(),
                unit: "V".to_string(),
                axis,
                values: vec![0.0, f64::NAN, 1.0, 0.0],
            },
        ],
    )
    .expect("export fixture");
    ResultStore::save(&root.join(".icstudio/results").join(run_id), &results)
        .expect("store export fixture");
}

fn exported_value_at(set: &ResultSet, name: &str, time: f64) -> f64 {
    let signal = &set.signals()[name];
    let index = signal
        .axis
        .iter()
        .position(|candidate| *candidate == time)
        .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
    signal.values[index]
}

/// Stored fixture whose fractional axis is outside the FST subset.
fn fractional_export_fixture(root: &Path, run_id: &str) {
    let manifest = RunManifest {
        run_id: run_id.to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 1,
        analysis: "transient".to_string(),
        input_hash: "export".to_string(),
        solver: "test".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let results = ResultSet::new(
        manifest,
        [Signal {
            name: "v(out)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0, 0.5, 1.5],
            values: vec![-1.0, 0.5, 1.0],
        }],
    )
    .expect("fractional export fixture");
    ResultStore::save(&root.join(".icstudio/results").join(run_id), &results)
        .expect("store fractional export fixture");
}

/// Stored fixture for analog export: over the integer axis 0/10/20/30, a
/// fractional/negative sine-like signal and a NaN-bearing signal (both
/// writer-classified real), an integer vector signal, and a scalar
/// signal. Returns the stored set so tests can compare bit-exactly.
fn analog_export_fixture(root: &Path, run_id: &str) -> ResultSet {
    let manifest = RunManifest {
        run_id: run_id.to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 1,
        analysis: "transient".to_string(),
        input_hash: "export-analog".to_string(),
        solver: "test".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let axis = vec![0.0, 10.0, 20.0, 30.0];
    let results = ResultSet::new(
        manifest,
        [
            Signal {
                name: "top.v(in)".to_string(),
                unit: "V".to_string(),
                axis: axis.clone(),
                values: vec![-1.0, -0.25, 0.25, 1.0],
            },
            Signal {
                name: "top.v(out)".to_string(),
                unit: "V".to_string(),
                axis: axis.clone(),
                values: vec![0.0, f64::NAN, -0.75, 2.5],
            },
            Signal {
                name: "top.bus".to_string(),
                unit: "V".to_string(),
                axis: axis.clone(),
                values: vec![0.0, 3.0, 15.0, 2.0],
            },
            Signal {
                name: "top.clk".to_string(),
                unit: "V".to_string(),
                axis,
                values: vec![0.0, 0.0, 1.0, 1.0],
            },
        ],
    )
    .expect("analog export fixture");
    ResultStore::save(&root.join(".icstudio/results").join(run_id), &results)
        .expect("store analog export fixture");
    results
}

/// NaN-aware signal comparison (manifests differ by construction:
/// `vcd-import` versus `fst-import`, so only signals are compared).
fn assert_result_signals_equal(expected: &ResultSet, actual: &ResultSet) {
    assert_eq!(actual.signals().len(), expected.signals().len());
    for (name, expected_signal) in expected.signals() {
        let actual_signal = &actual.signals()[name];
        assert_eq!(actual_signal.unit, expected_signal.unit, "{name}");
        assert_eq!(actual_signal.axis, expected_signal.axis, "{name}");
        assert_eq!(
            actual_signal.values.len(),
            expected_signal.values.len(),
            "{name}"
        );
        for (expected_value, actual_value) in
            expected_signal.values.iter().zip(&actual_signal.values)
        {
            assert!(
                (expected_value.is_nan() && actual_value.is_nan())
                    || expected_value == actual_value,
                "{name}: expected {expected_value}, got {actual_value}"
            );
        }
    }
}

#[test]
fn export_vcd_writes_a_readable_file_and_reports_counts() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            50,
            "waveform.export_vcd",
            "{\"runId\":\"export-run-1\",\"output\":\"waves/export.vcd\"}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("output").and_then(JsonValue::as_str),
        Some("waves/export.vcd")
    );
    assert_eq!(summary.get("signals").and_then(JsonValue::as_i64), Some(3));
    assert_eq!(summary.get("samples").and_then(JsonValue::as_i64), Some(12));
    assert_eq!(summary.get("thresholdUsed"), Some(&JsonValue::Null));

    // Persist-free readback: the written file parses on its own, with the
    // writer's `top` scope prefix, and the export stored no new run.
    let path = root.join("waves/export.vcd");
    let text = std::fs::read_to_string(&path).expect("written VCD");
    assert_eq!(
        summary.get("bytes").and_then(JsonValue::as_i64),
        Some(text.len() as i64)
    );
    let imported = read_vcd(&text).expect("exported VCD parses");
    assert_eq!(exported_value_at(&imported, "top.v(in)", 0.0), 0.0);
    assert_eq!(exported_value_at(&imported, "top.v(in)", 10.0), 0.0);
    assert_eq!(exported_value_at(&imported, "top.v(in)", 20.0), 1.0);
    assert_eq!(exported_value_at(&imported, "top.v(in)", 30.0), 1.0);
    assert_eq!(exported_value_at(&imported, "top.clk", 10.0), 0.0);
    assert_eq!(exported_value_at(&imported, "top.clk", 20.0), 1.0);
    assert!(exported_value_at(&imported, "top.q", 10.0).is_nan());
    assert_eq!(exported_value_at(&imported, "top.q", 20.0), 1.0);
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        ["export-run-1".to_string()]
    );
}

#[test]
fn export_vcd_threshold_override_changes_the_output() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            60,
            "waveform.export_vcd",
            "{\"runId\":\"export-run-1\",\"output\":\"waves/threshold.vcd\",\"threshold\":0.75}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("thresholdUsed").and_then(JsonValue::as_f64),
        Some(0.75)
    );
    let text = std::fs::read_to_string(root.join("waves/threshold.vcd")).expect("written VCD");
    let imported = read_vcd(&text).expect("exported VCD parses");
    // 0.25 digitized high against the default midpoint 0, but low at 0.75.
    assert_eq!(exported_value_at(&imported, "top.v(in)", 20.0), 0.0);
    assert_eq!(exported_value_at(&imported, "top.v(in)", 30.0), 1.0);
    assert_eq!(exported_value_at(&imported, "top.clk", 20.0), 1.0);
}

#[test]
fn export_vcd_rejects_traversal_and_absolute_paths() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root));
    let arguments = [
        "{\"runId\":\"export-run-1\",\"output\":\"/tmp/abs.vcd\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"../escape.vcd\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/../../escape.vcd\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"\"}",
        // runId and output are both required; threshold must be a number.
        "{\"output\":\"waves/x.vcd\"}",
        "{\"runId\":\"export-run-1\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.vcd\",\"threshold\":\"high\"}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 70, "waveform.export_vcd", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[1]).contains(".."));
}

#[test]
fn export_vcd_maps_missing_and_malformed_runs_to_32001() {
    let root = vcd_project();
    let bad = root.join(".icstudio/results/bad-run");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join(ResultStore::MANIFEST), "garbage\n").unwrap();
    let server = McpServer::new(root.clone(), Some(root));

    let responses = serve(
        &server,
        &[
            tool_call(
                80,
                "waveform.export_vcd",
                "{\"runId\":\"missing-run\",\"output\":\"waves/x.vcd\"}",
            ),
            tool_call(
                81,
                "waveform.export_vcd",
                "{\"runId\":\"bad-run\",\"output\":\"waves/x.vcd\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing-run"));
    assert_eq!(error_code(&responses[1]), -32001);
}

#[test]
fn export_vcd_requires_an_active_project() {
    let root = unique_temp();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            82,
            "waveform.export_vcd",
            "{\"runId\":\"export-run-1\",\"output\":\"waves/x.vcd\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn export_fst_matches_vcd_for_the_same_threshold_and_reports_counts() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Default (per-signal midpoint) threshold: the FST export reads
    // back as exactly the signals the VCD export of the same run
    // imports as.
    let responses = serve(
        &server,
        &[
            tool_call(
                170,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/export.fst\"}",
            ),
            tool_call(
                171,
                "waveform.export_vcd",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/export.vcd\"}",
            ),
        ],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("output").and_then(JsonValue::as_str),
        Some("waves/export.fst")
    );
    assert_eq!(
        summary.get("format").and_then(JsonValue::as_str),
        Some("fst")
    );
    assert_eq!(summary.get("signals").and_then(JsonValue::as_i64), Some(3));
    assert_eq!(summary.get("samples").and_then(JsonValue::as_i64), Some(12));
    assert_eq!(summary.get("thresholdUsed"), Some(&JsonValue::Null));
    let fst_bytes = std::fs::read(root.join("waves/export.fst")).expect("written FST");
    assert_eq!(
        summary.get("bytes").and_then(JsonValue::as_i64),
        Some(fst_bytes.len() as i64)
    );
    let fst_set = read_fst(&fst_bytes).expect("exported FST parses");
    let vcd_set =
        read_vcd(&std::fs::read_to_string(root.join("waves/export.vcd")).expect("written VCD"))
            .expect("exported VCD parses");
    assert_result_signals_equal(&vcd_set, &fst_set);
    assert_eq!(exported_value_at(&fst_set, "top.v(in)", 0.0), 0.0);
    assert_eq!(exported_value_at(&fst_set, "top.v(in)", 10.0), 0.0);
    assert_eq!(exported_value_at(&fst_set, "top.v(in)", 20.0), 1.0);
    assert_eq!(exported_value_at(&fst_set, "top.v(in)", 30.0), 1.0);
    assert_eq!(exported_value_at(&fst_set, "top.clk", 10.0), 0.0);
    assert_eq!(exported_value_at(&fst_set, "top.clk", 20.0), 1.0);
    assert!(exported_value_at(&fst_set, "top.q", 10.0).is_nan());
    assert_eq!(exported_value_at(&fst_set, "top.q", 20.0), 1.0);

    // The same pairing at an explicit threshold digitizes both
    // formats identically.
    let responses = serve(
        &server,
        &[
            tool_call(
                172,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/threshold.fst\",\"threshold\":0.75}",
            ),
            tool_call(
                173,
                "waveform.export_vcd",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/threshold.vcd\",\"threshold\":0.75}",
            ),
        ],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("thresholdUsed").and_then(JsonValue::as_f64),
        Some(0.75)
    );
    let thresholded_fst =
        read_fst(&std::fs::read(root.join("waves/threshold.fst")).expect("written FST"))
            .expect("thresholded FST parses");
    let thresholded_vcd =
        read_vcd(&std::fs::read_to_string(root.join("waves/threshold.vcd")).expect("written VCD"))
            .expect("thresholded VCD parses");
    assert_result_signals_equal(&thresholded_vcd, &thresholded_fst);
    // 0.25 digitized high against the default midpoint 0, but low at 0.75.
    assert_eq!(exported_value_at(&thresholded_fst, "top.v(in)", 20.0), 0.0);
    assert_eq!(exported_value_at(&thresholded_fst, "top.v(in)", 30.0), 1.0);

    // Export stored no new run.
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        ["export-run-1".to_string()]
    );
}

#[test]
fn export_fst_refuses_a_fractional_axis_and_writes_nothing() {
    let root = vcd_project();
    fractional_export_fixture(&root, "frac-run");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let destination = root.join("waves/frac.fst");
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, b"sentinel").unwrap();

    let responses = serve(
        &server,
        &[tool_call(
            180,
            "waveform.export_fst",
            "{\"runId\":\"frac-run\",\"output\":\"waves/frac.fst\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot export run 'frac-run' as fst:"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("fractional"),
        "{}",
        error_message(&responses[0])
    );
    // Serialization happens before the output is opened: the
    // pre-existing destination is untouched.
    assert_eq!(std::fs::read(&destination).unwrap(), b"sentinel");

    // And a refused export does not even create parent directories.
    let responses = serve(
        &server,
        &[tool_call(
            181,
            "waveform.export_fst",
            "{\"runId\":\"frac-run\",\"output\":\"newdir/frac.fst\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(!root.join("newdir").exists());
}

#[test]
fn export_fst_rejects_bad_arguments_and_maps_unknown_runs() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let bad = root.join(".icstudio/results/bad-run");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join(ResultStore::MANIFEST), "garbage\n").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = [
        "{\"runId\":\"export-run-1\",\"output\":\"/tmp/abs.fst\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"../escape.fst\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/../../escape.fst\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"\"}",
        // runId and output are both required strings; threshold must
        // be a finite number; the FST format is fixed by the tool, so
        // no `format` argument is accepted or needed.
        "{\"output\":\"waves/x.fst\"}",
        "{\"runId\":\"export-run-1\"}",
        "{\"runId\":42,\"output\":\"waves/x.fst\"}",
        "{\"runId\":\"export-run-1\",\"output\":42}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"threshold\":\"high\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"threshold\":true}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 190, "waveform.export_fst", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[1]).contains(".."));

    let responses = serve(
        &server,
        &[
            tool_call(
                220,
                "waveform.export_fst",
                "{\"runId\":\"missing-run\",\"output\":\"waves/x.fst\"}",
            ),
            tool_call(
                221,
                "waveform.export_fst",
                "{\"runId\":\"bad-run\",\"output\":\"waves/x.fst\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing-run"));
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(!root.join("waves/x.fst").exists());
}

#[test]
fn export_fst_requires_an_active_project() {
    let root = unique_temp();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            230,
            "waveform.export_fst",
            "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn export_fst_is_advertised_with_the_waveform_export_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":240,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("tool '{name}' advertised"))
    };
    // The new tool mirrors waveform.export / waveform.export_vcd:
    // each export unconditionally writes its destination file, so
    // none is read-only and all join the parity mutating inventory
    // (destructiveHint stays false, as for layout.export).
    for name in [
        "waveform.export_fst",
        "waveform.export_vcd",
        "waveform.export",
    ] {
        let annotations = find(name).get("annotations").expect("annotations");
        assert_eq!(
            annotations.get("readOnlyHint"),
            Some(&JsonValue::Bool(false)),
            "{name}"
        );
        assert_eq!(
            annotations.get("destructiveHint"),
            Some(&JsonValue::Bool(false)),
            "{name}"
        );
        assert_eq!(
            annotations.get("idempotentHint"),
            Some(&JsonValue::Bool(true)),
            "{name}"
        );
        assert_eq!(
            annotations.get("openWorldHint"),
            Some(&JsonValue::Bool(false)),
            "{name}"
        );
    }
    let schema = find("waveform.export_fst")
        .get("inputSchema")
        .expect("input schema");
    let required: Vec<&str> = schema
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["runId", "output"]);
    let properties = schema.get("properties").expect("properties");
    for field in ["runId", "output", "threshold"] {
        assert!(properties.get(field).is_some(), "property '{field}'");
    }
    assert_eq!(
        properties
            .get("threshold")
            .unwrap()
            .get("type")
            .and_then(JsonValue::as_str),
        Some("number")
    );
}

#[test]
fn export_fst_analog_writes_stored_values_directly_bit_exact() {
    let root = vcd_project();
    let expected = analog_export_fixture(&root, "analog-run");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            310,
            "waveform.export_fst",
            "{\"runId\":\"analog-run\",\"output\":\"waves/analog.fst\",\"analog\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("output").and_then(JsonValue::as_str),
        Some("waves/analog.fst")
    );
    // Decision: analog reports format "fst-analog" and thresholdUsed
    // null (no threshold used; format distinguishes it from a digital
    // export on its per-signal default).
    assert_eq!(
        summary.get("format").and_then(JsonValue::as_str),
        Some("fst-analog")
    );
    assert_eq!(summary.get("signals").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(summary.get("samples").and_then(JsonValue::as_i64), Some(16));
    assert_eq!(summary.get("thresholdUsed"), Some(&JsonValue::Null));
    let bytes = std::fs::read(root.join("waves/analog.fst")).expect("written analog FST");
    assert_eq!(
        summary.get("bytes").and_then(JsonValue::as_i64),
        Some(bytes.len() as i64)
    );

    // Direct write_fst on the stored set: signal names are the stored
    // ones (no VCD `top.` re-materialization), units are the reader's
    // `logic`, and every axis/value is bit-equal to the stored run —
    // fractional and negative reals, the vector and scalar signals, and
    // the NaN sample position included.
    let decoded = read_fst(&bytes).expect("analog FST parses");
    assert_eq!(
        decoded.signals().keys().collect::<Vec<_>>(),
        expected.signals().keys().collect::<Vec<_>>()
    );
    for (name, expected_signal) in expected.signals() {
        let actual = &decoded.signals()[name];
        assert_eq!(
            actual
                .axis
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            expected_signal
                .axis
                .iter()
                .map(|value| value.to_bits())
                .collect::<Vec<_>>(),
            "axis of {name}"
        );
        assert_eq!(actual.values.len(), expected_signal.values.len(), "{name}");
        for (index, (actual_value, expected_value)) in actual
            .values
            .iter()
            .zip(&expected_signal.values)
            .enumerate()
        {
            assert_eq!(
                actual_value.to_bits(),
                expected_value.to_bits(),
                "{name} at index {index}"
            );
        }
    }
    assert!(exported_value_at(&decoded, "top.v(out)", 10.0).is_nan());
    assert_eq!(exported_value_at(&decoded, "top.v(in)", 0.0), -1.0);
    assert_eq!(exported_value_at(&decoded, "top.v(in)", 10.0), -0.25);
    assert_eq!(exported_value_at(&decoded, "top.v(out)", 20.0), -0.75);
    assert_eq!(exported_value_at(&decoded, "top.bus", 20.0), 15.0);

    // Export stored no new run.
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        ["analog-run".to_string()]
    );
}

#[test]
fn export_fst_analog_refuses_a_fractional_axis_and_writes_nothing() {
    let root = vcd_project();
    fractional_export_fixture(&root, "frac-run");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let destination = root.join("waves/frac.fst");
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, b"sentinel").unwrap();

    let responses = serve(
        &server,
        &[tool_call(
            320,
            "waveform.export_fst",
            "{\"runId\":\"frac-run\",\"output\":\"waves/frac.fst\",\"analog\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot export run 'frac-run' as fst:"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("fractional"),
        "{}",
        error_message(&responses[0])
    );
    // Serialization happens before the output is opened: the
    // pre-existing destination is untouched.
    assert_eq!(std::fs::read(&destination).unwrap(), b"sentinel");

    // And a refused analog export does not even create parent directories.
    let responses = serve(
        &server,
        &[tool_call(
            321,
            "waveform.export_fst",
            "{\"runId\":\"frac-run\",\"output\":\"newdir/frac.fst\",\"analog\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(!root.join("newdir").exists());
}

#[test]
fn export_fst_analog_rejects_threshold_combination_and_wrong_types() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = [
        // analog:true with a threshold names the combination.
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":true,\"threshold\":0.5}",
        // Wrong-typed analog is a -32602, never silently coerced.
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":\"yes\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":1}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":null}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 330, "waveform.export_fst", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    let combination = error_message(&responses[0]);
    assert!(
        combination.contains("analog") && combination.contains("threshold"),
        "{combination}"
    );
    assert!(error_message(&responses[1]).contains("boolean"));
    assert!(!root.join("waves/x.fst").exists());

    // Argument errors precede the active-project check: without an
    // active project these still answer -32602, not -32003.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[
            tool_call(
                340,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":true,\"threshold\":0.5}",
            ),
            tool_call(
                341,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/x.fst\",\"analog\":\"yes\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{:?}", responses[0]);
    assert_eq!(error_code(&responses[1]), -32602, "{:?}", responses[1]);
}

#[test]
fn export_fst_analog_false_is_byte_identical_to_absent() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            tool_call(
                350,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/absent.fst\"}",
            ),
            tool_call(
                351,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/false.fst\",\"analog\":false}",
            ),
            tool_call(
                352,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/threshold-absent.fst\",\"threshold\":0.75}",
            ),
            tool_call(
                353,
                "waveform.export_fst",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/threshold-false.fst\",\"analog\":false,\"threshold\":0.75}",
            ),
        ],
    );
    for response in &responses {
        let summary = structured(response);
        assert_eq!(
            summary.get("format").and_then(JsonValue::as_str),
            Some("fst"),
            "{response:?}"
        );
    }
    assert_eq!(
        structured(&responses[0]).get("thresholdUsed"),
        Some(&JsonValue::Null)
    );
    assert_eq!(
        structured(&responses[2])
            .get("thresholdUsed")
            .and_then(JsonValue::as_f64),
        Some(0.75)
    );
    assert_eq!(
        std::fs::read(root.join("waves/absent.fst")).unwrap(),
        std::fs::read(root.join("waves/false.fst")).unwrap()
    );
    assert_eq!(
        std::fs::read(root.join("waves/threshold-absent.fst")).unwrap(),
        std::fs::read(root.join("waves/threshold-false.fst")).unwrap()
    );
}

#[test]
fn export_fst_advertises_the_optional_analog_argument() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":360,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("waveform.export_fst"))
        .expect("waveform.export_fst advertised");
    let description = tool
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("tool description");
    assert!(description.contains("fst-analog"), "{description}");
    assert!(description.contains("analog:true"), "{description}");
    let schema = tool.get("inputSchema").expect("input schema");
    let required: Vec<&str> = schema
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["runId", "output"]);
    let analog = schema
        .get("properties")
        .expect("properties")
        .get("analog")
        .expect("analog property");
    assert_eq!(
        analog.get("type").and_then(JsonValue::as_str),
        Some("boolean")
    );
    assert_eq!(analog.get("default"), Some(&JsonValue::Bool(false)));
    let analog_description = analog
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("analog description");
    assert!(
        analog_description.contains("write_fst"),
        "{analog_description}"
    );
    assert!(
        analog_description.contains("no threshold digitization"),
        "{analog_description}"
    );
    assert!(
        analog_description.contains("'threshold' is rejected"),
        "{analog_description}"
    );
    // The export unconditionally writes its destination file, so
    // it is not read-only (destructiveHint stays false, as for
    // layout.export).
    let annotations = tool.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("idempotentHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("openWorldHint"),
        Some(&JsonValue::Bool(false))
    );
}

#[test]
fn export_writes_csv_and_png_and_reports_counts() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            tool_call(
                90,
                "waveform.export",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/export.csv\",\"format\":\"csv\"}",
            ),
            tool_call(
                91,
                "waveform.export",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/export.png\",\"format\":\"png\",\"width\":32,\"height\":24}",
            ),
            // PNG dimensions default to 800x600 when omitted.
            tool_call(
                92,
                "waveform.export",
                "{\"runId\":\"export-run-1\",\"output\":\"waves/default.png\",\"format\":\"png\"}",
            ),
        ],
    );

    // CSV: sorted signal order over the shared axis; the NaN sample of `q`
    // at t=10 is the empty field in its row.
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("output").and_then(JsonValue::as_str),
        Some("waves/export.csv")
    );
    assert_eq!(
        summary.get("format").and_then(JsonValue::as_str),
        Some("csv")
    );
    assert_eq!(summary.get("signals").and_then(JsonValue::as_i64), Some(3));
    assert_eq!(summary.get("samples").and_then(JsonValue::as_i64), Some(12));
    let csv = std::fs::read_to_string(root.join("waves/export.csv")).expect("written CSV");
    assert_eq!(
        csv,
        "axis,clk,q,v(in)\n0,0,0,-1\n10,0,,-0.25\n20,1,1,0.25\n30,1,0,1\n"
    );
    assert_eq!(
        summary.get("bytes").and_then(JsonValue::as_i64),
        Some(csv.len() as i64)
    );

    // PNG: the requested dimensions land in the IHDR chunk.
    let summary = structured(&responses[1]);
    assert_eq!(
        summary.get("format").and_then(JsonValue::as_str),
        Some("png")
    );
    assert_eq!(summary.get("signals").and_then(JsonValue::as_i64), Some(3));
    assert_eq!(summary.get("samples").and_then(JsonValue::as_i64), Some(12));
    let png = std::fs::read(root.join("waves/export.png")).expect("written PNG");
    assert_eq!(
        summary.get("bytes").and_then(JsonValue::as_i64),
        Some(png.len() as i64)
    );
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 32);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 24);

    let default_png = std::fs::read(root.join("waves/default.png")).expect("written PNG");
    assert_eq!(
        u32::from_be_bytes(default_png[16..20].try_into().unwrap()),
        800
    );
    assert_eq!(
        u32::from_be_bytes(default_png[20..24].try_into().unwrap()),
        600
    );

    // Export stored no new run.
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        ["export-run-1".to_string()]
    );
}

#[test]
fn export_rejects_traversal_bad_format_and_bad_dimensions() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root));
    let arguments = [
        "{\"runId\":\"export-run-1\",\"output\":\"/tmp/abs.csv\",\"format\":\"csv\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"../escape.csv\",\"format\":\"csv\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/../../escape.png\",\"format\":\"png\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"\",\"format\":\"csv\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.csv\",\"format\":\"svg\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.csv\"}",
        "{\"output\":\"waves/x.csv\",\"format\":\"csv\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.png\",\"format\":\"png\",\"width\":0}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.png\",\"format\":\"png\",\"height\":\"tall\"}",
        "{\"runId\":\"export-run-1\",\"output\":\"waves/x.png\",\"format\":\"png\",\"width\":99999}",
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 100, "waveform.export", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[1]).contains(".."));
    assert!(error_message(&responses[4]).contains("svg"));
}

#[test]
fn export_maps_missing_runs_to_32001_and_requires_a_project() {
    let root = vcd_project();
    export_fixture(&root, "export-run-1");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            120,
            "waveform.export",
            "{\"runId\":\"missing-run\",\"output\":\"waves/x.csv\",\"format\":\"csv\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing-run"));

    let orphan = McpServer::new(root, None);
    let responses = serve(
        &orphan,
        &[tool_call(
            121,
            "waveform.export",
            "{\"runId\":\"export-run-1\",\"output\":\"waves/x.png\",\"format\":\"png\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn import_vcd_requires_an_active_project() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            40,
            "waveform.import_vcd",
            "{\"path\":\"top.vcd\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

/// Stored fixture for `waveform.stats`: an arbitrary run under
/// `<root>/.icstudio/results/<run_id>` carrying exactly `signals`.
fn stats_fixture(root: &Path, run_id: &str, signals: Vec<Signal>) {
    let manifest = RunManifest {
        run_id: run_id.to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 1,
        analysis: "transient".to_string(),
        input_hash: "stats".to_string(),
        solver: "test".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let results = ResultSet::new(manifest, signals).expect("stats fixture");
    ResultStore::save(&root.join(".icstudio/results").join(run_id), &results)
        .expect("store stats fixture");
}

fn stats_signal(name: &str, values: Vec<f64>) -> Signal {
    let axis: Vec<f64> = (0..values.len()).map(|index| index as f64).collect();
    Signal {
        name: name.to_string(),
        unit: "V".to_string(),
        axis,
        values,
    }
}

#[test]
fn stats_reports_exact_per_signal_summaries() {
    let root = vcd_project();
    let ramp: Vec<f64> = (1..=100).map(|value| value as f64).collect();
    let constant = vec![2.5; 5];
    let single = vec![7.0];
    // Inserted out of order on purpose: the output follows the
    // `ResultSet` (`BTreeMap`) signal order, not insertion order.
    stats_fixture(
        &root,
        "stats-run",
        vec![
            stats_signal("c-single", single.clone()),
            stats_signal("b-const", constant.clone()),
            stats_signal("a-ramp", ramp.clone()),
        ],
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            250,
            "waveform.stats",
            "{\"runId\":\"stats-run\"}",
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("runId").and_then(JsonValue::as_str),
        Some("stats-run")
    );
    let signals = body.get("signals").unwrap().as_array().unwrap();
    let names: Vec<Option<&str>> = signals
        .iter()
        .map(|signal| signal.get("name").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(names, [Some("a-ramp"), Some("b-const"), Some("c-single")]);

    // Every field equals an independently computed `Summary`.
    for (signal, values) in signals.iter().zip([&ramp, &constant, &single]) {
        let expected = icstudio_experiment::Summary::from_measurements(values).unwrap();
        assert_eq!(
            signal.get("count").and_then(JsonValue::as_i64),
            Some(expected.count as i64),
            "{signal:?}"
        );
        for (field, actual) in [
            ("mean", expected.mean),
            ("stddev", expected.stddev),
            ("min", expected.min),
            ("max", expected.max),
            ("p05", expected.p05),
            ("p50", expected.p50),
            ("p95", expected.p95),
        ] {
            assert_eq!(
                signal.get(field).and_then(JsonValue::as_f64),
                Some(actual),
                "{field} in {signal:?}"
            );
        }
    }

    // The ramp's known values, independent of the shared `Summary`:
    // mean 50.5, sample stddev sqrt(100 * 101 / 12), and nearest-rank
    // percentiles of 1..=100 are the 5th, 50th and 95th smallest.
    let ramp_signal = &signals[0];
    assert_eq!(
        ramp_signal.get("mean").and_then(JsonValue::as_f64),
        Some(50.5)
    );
    let stddev = ramp_signal
        .get("stddev")
        .and_then(JsonValue::as_f64)
        .unwrap();
    assert!(
        (stddev - (100.0 * 101.0 / 12.0f64).sqrt()).abs() <= 1e-12,
        "ramp stddev {stddev}"
    );
    assert_eq!(
        ramp_signal.get("min").and_then(JsonValue::as_f64),
        Some(1.0)
    );
    assert_eq!(
        ramp_signal.get("max").and_then(JsonValue::as_f64),
        Some(100.0)
    );
    assert_eq!(
        ramp_signal.get("p05").and_then(JsonValue::as_f64),
        Some(5.0)
    );
    assert_eq!(
        ramp_signal.get("p50").and_then(JsonValue::as_f64),
        Some(50.0)
    );
    assert_eq!(
        ramp_signal.get("p95").and_then(JsonValue::as_f64),
        Some(95.0)
    );
    // A constant signal has zero stddev; a single sample is its own
    // mean, extrema and percentiles.
    assert_eq!(
        signals[1].get("stddev").and_then(JsonValue::as_f64),
        Some(0.0)
    );
    assert_eq!(signals[2].get("count").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        signals[2].get("stddev").and_then(JsonValue::as_f64),
        Some(0.0)
    );
    assert_eq!(signals[2].get("p50").and_then(JsonValue::as_f64), Some(7.0));

    // Statistics are read-only: the stored run is untouched.
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        ["stats-run".to_string()]
    );
}

#[test]
fn stats_fails_whole_call_on_a_non_finite_sample() {
    let root = vcd_project();
    stats_fixture(
        &root,
        "stats-nan",
        vec![
            stats_signal("a-good", vec![1.0, 2.0, 3.0]),
            stats_signal("b-bad", vec![1.0, f64::NAN, 3.0]),
        ],
    );
    stats_fixture(
        &root,
        "stats-inf",
        vec![stats_signal("v(inf)", vec![1.0, f64::INFINITY])],
    );
    let server = McpServer::new(root.clone(), Some(root));

    // Nothing is returned: the failure is whole-call, naming the signal
    // and its first non-finite index.
    let responses = serve(
        &server,
        &[
            tool_call(260, "waveform.stats", "{\"runId\":\"stats-nan\"}"),
            tool_call(261, "waveform.stats", "{\"runId\":\"stats-inf\"}"),
        ],
    );
    for (response, run, name, index) in [
        (&responses[0], "stats-nan", "b-bad", 1),
        (&responses[1], "stats-inf", "v(inf)", 1),
    ] {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(response.get("result").is_none(), "{response:?}");
        assert!(
            error_message(response).contains(&format!(
                "cannot compute stats for run '{run}': signal '{name}' has a non-finite sample at index {index}"
            )),
            "{}",
            error_message(response)
        );
    }
}

#[test]
fn stats_caps_display_validates_every_signal_and_guards_overflow() {
    let root = vcd_project();
    let single_signal = |index: usize| stats_signal(&format!("s{index:02}"), vec![index as f64]);

    // 20 signals: display is capped at 16 (the shared bounded-result
    // bound), in order, with exact counts for the shown signals.
    let many: Vec<Signal> = (0..20).map(single_signal).collect();
    stats_fixture(&root, "stats-many", many);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            270,
            "waveform.stats",
            "{\"runId\":\"stats-many\"}",
        )],
    );
    let body = structured(&responses[0]);
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 16);
    for (index, signal) in signals.iter().enumerate() {
        assert_eq!(
            signal.get("name").and_then(JsonValue::as_str),
            Some(format!("s{index:02}").as_str()),
            "{signal:?}"
        );
        assert_eq!(
            signal.get("count").and_then(JsonValue::as_i64),
            Some(1),
            "{signal:?}"
        );
        assert_eq!(
            signal.get("mean").and_then(JsonValue::as_f64),
            Some(index as f64),
            "{signal:?}"
        );
    }

    // A non-finite sample beyond the display cap still fails the whole
    // call (every signal is summarised before truncation).
    let mut hidden_bad: Vec<Signal> = (0..19).map(single_signal).collect();
    hidden_bad.push(stats_signal("s19", vec![1.0, f64::NAN]));
    stats_fixture(&root, "stats-hidden-bad", hidden_bad);

    // Finite samples whose mean overflows to infinity are a named
    // failure naming the signal and statistic, never an invalid JSON
    // number or a partial result.
    stats_fixture(
        &root,
        "stats-overflow",
        vec![stats_signal("v(big)", vec![f64::MAX, f64::MAX])],
    );

    let responses = serve(
        &server,
        &[
            tool_call(271, "waveform.stats", "{\"runId\":\"stats-hidden-bad\"}"),
            tool_call(272, "waveform.stats", "{\"runId\":\"stats-overflow\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(responses[0].get("result").is_none());
    assert!(
        error_message(&responses[0]).contains("signal 's19' has a non-finite sample at index 1"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(responses[1].get("result").is_none());
    assert!(
        error_message(&responses[1]).contains("signal 'v(big)' produces a non-finite mean"),
        "{}",
        error_message(&responses[1])
    );
}

#[test]
fn stats_maps_unknown_and_malformed_runs_and_rejects_bad_arguments() {
    let root = vcd_project();
    stats_fixture(&root, "stats-run", vec![stats_signal("v(out)", vec![1.0])]);
    let bad = root.join(".icstudio/results/bad-run");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join(ResultStore::MANIFEST), "garbage\n").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Unknown and malformed runs are execution failures naming the run
    // exactly like the neighbouring waveform read tools.
    let responses = serve(
        &server,
        &[
            tool_call(280, "waveform.stats", "{\"runId\":\"missing-run\"}"),
            tool_call(281, "waveform.stats", "{\"runId\":\"../escape\"}"),
            tool_call(282, "waveform.stats", "{\"runId\":\"bad-run\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("unknown result run: missing-run"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("unknown result run: ../escape"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(error_code(&responses[2]), -32001);

    // Missing or mistyped runId is an invalid parameter.
    let arguments = ["{}", "{\"runId\":42}", "{\"runId\":true}"];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(index as u64 + 283, "waveform.stats", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[0]).contains("runId"));
}

#[test]
fn stats_requires_an_active_project() {
    let root = unique_temp();
    stats_fixture(&root, "stats-run", vec![stats_signal("v(out)", vec![1.0])]);
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[
            tool_call(290, "waveform.stats", "{\"runId\":\"stats-run\"}"),
            // Argument validation precedes the project check, as for
            // the neighbouring waveform tools.
            tool_call(291, "waveform.stats", "{}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
}

#[test]
fn stats_is_advertised_with_read_only_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":300,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("waveform.stats"))
        .expect("waveform.stats advertised");
    // Like the neighbouring waveform read tools: read-only hints, so it
    // is not a mutating tool in the parity permission model.
    let annotations = tool.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("idempotentHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("openWorldHint"),
        Some(&JsonValue::Bool(false))
    );
    let schema = tool.get("inputSchema").expect("input schema");
    let required: Vec<&str> = schema
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["runId"]);
    assert_eq!(
        schema.get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let properties = schema.get("properties").expect("properties");
    assert_eq!(
        properties
            .get("runId")
            .unwrap()
            .get("type")
            .and_then(JsonValue::as_str),
        Some("string")
    );
}
