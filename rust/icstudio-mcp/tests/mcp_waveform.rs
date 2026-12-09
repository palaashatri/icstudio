//! `waveform.import_vcd`: bounded VCD import over the active project,
//! traversal rejection, missing/malformed failures, signal/preview caps,
//! and the persist round trip through `icstudio://result/{runId}`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;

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
