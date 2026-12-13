//! MCP experiment history spec-checking: the read-only
//! `experiment.check` tool evaluates the recorded run history of the
//! active project against caller-supplied bounds exactly as the CLI
//! `experiment check` command does (per-kind pass/fail/skipped with
//! reasons, exact-match filters, `seq` order, no entry cap), with the
//! MCP argument names (`minYield`/`meanRange`/`maxObjective`) in place
//! of the CLI option spellings in reasons and validation errors. The
//! tool result always succeeds when the history is readable — the
//! CLI's exit-1-on-failure status is CLI-only — so a check with
//! failures still returns its JSON counts.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-check-{}-{}",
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

fn history_file(root: &std::path::Path) -> PathBuf {
    root.join(".icstudio/experiments/history.jsonl")
}

/// One seeded record per evaluation shape, in `seq` order:
///
/// 1. corners pass (mean 0.42 inside 0.4:0.45)
/// 2. montecarlo fail (mean 0.9 outside 0.4:0.45)
/// 3. corners fail (null inner summary: no successful corners/samples)
/// 4. yield pass (1 >= 0.5)
/// 5. yield fail (0 below 0.5)
/// 6. yield pass on another schematic (0.75 >= 0.5)
/// 7. optimize pass (0.05 <= 0.1)
/// 8. optimize fail (null objective: no recorded objective)
/// 9. sensitivity fail (nominal 0.5 outside 0.4:0.45)
/// 10. sensitivity fail (null nominal: no recorded nominal)
/// 11. unknown kind: skipped, no spec bound applies
const SEEDED_LINES: &[&str] = &[
    r#"{"seq":1,"kind":"corners","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":{"count":2,"mean":0.42,"stddev":0,"min":0.42,"max":0.42,"p05":0.42,"p50":0.42,"p95":0.42}},"inputHash":"0000000000000001"}"#,
    r#"{"seq":2,"kind":"montecarlo","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":{"count":2,"mean":0.9,"stddev":0,"min":0.9,"max":0.9,"p05":0.9,"p50":0.9,"p95":0.9}},"inputHash":"0000000000000002"}"#,
    r#"{"seq":3,"kind":"corners","schematic":"divider","measure":"out","setup":null,"summary":{"failed":2,"summary":null},"inputHash":"0000000000000003"}"#,
    r#"{"seq":4,"kind":"yield","schematic":"divider","measure":"out","setup":null,"summary":{"passing":4,"samples":4,"yield":1,"failedMeasures":0},"inputHash":"0000000000000004"}"#,
    r#"{"seq":5,"kind":"yield","schematic":"divider","measure":"out","setup":null,"summary":{"passing":0,"samples":4,"yield":0,"failedMeasures":4},"inputHash":"0000000000000005"}"#,
    r#"{"seq":6,"kind":"yield","schematic":"other","measure":"out","setup":null,"summary":{"passing":3,"samples":4,"yield":0.75,"failedMeasures":1},"inputHash":"0000000000000006"}"#,
    r#"{"seq":7,"kind":"optimize","schematic":"divider","measure":"out","setup":null,"summary":{"objective":0.05,"iterations":3,"converged":true},"inputHash":"0000000000000007"}"#,
    r#"{"seq":8,"kind":"optimize","schematic":"divider","measure":"out","setup":null,"summary":{"objective":null,"iterations":0,"converged":false},"inputHash":"0000000000000008"}"#,
    r#"{"seq":9,"kind":"sensitivity","schematic":"divider","measure":"out","setup":null,"summary":{"nominal":0.5},"inputHash":"0000000000000009"}"#,
    r#"{"seq":10,"kind":"sensitivity","schematic":"divider","measure":"out","setup":null,"summary":{"nominal":null},"inputHash":"0000000000000010"}"#,
    r#"{"seq":11,"kind":"mystery","schematic":"divider","measure":"out","setup":null,"summary":{},"inputHash":"0000000000000011"}"#,
];

fn seeded_project() -> PathBuf {
    let root = unique_temp();
    let file = history_file(&root);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{}\n", SEEDED_LINES.join("\n"))).unwrap();
    root
}

/// (seq, kind, schematic, status, reason) per entry of a check body.
fn entries_of(body: &JsonValue) -> Vec<(i64, String, String, String, String)> {
    body.get("entries")
        .and_then(JsonValue::as_array)
        .expect("entries array")
        .iter()
        .map(|entry| {
            (
                entry
                    .get("seq")
                    .and_then(JsonValue::as_i64)
                    .expect("entry seq"),
                entry
                    .get("kind")
                    .and_then(JsonValue::as_str)
                    .expect("entry kind")
                    .to_string(),
                entry
                    .get("schematic")
                    .and_then(JsonValue::as_str)
                    .expect("entry schematic")
                    .to_string(),
                entry
                    .get("status")
                    .and_then(JsonValue::as_str)
                    .expect("entry status")
                    .to_string(),
                entry
                    .get("reason")
                    .and_then(JsonValue::as_str)
                    .expect("entry reason")
                    .to_string(),
            )
        })
        .collect()
}

/// (total, evaluated, passed, failed, skipped) of a check body.
fn counts_of(body: &JsonValue) -> (i64, i64, i64, i64, i64) {
    let count = |field: &str| {
        body.get(field)
            .and_then(JsonValue::as_i64)
            .unwrap_or_else(|| panic!("count {field}"))
    };
    (
        count("total"),
        count("evaluated"),
        count("passed"),
        count("failed"),
        count("skipped"),
    )
}

fn check(server: &McpServer, arguments: &str) -> JsonValue {
    serve(server, &[tool_call(10, "experiment.check", arguments)])[0].clone()
}

#[test]
fn check_evaluates_seeded_history_per_entry_and_still_succeeds() {
    let root = seeded_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // All three bounds: the tool result succeeds even though entries
    // fail (the CLI exits 1 here; that status is CLI-only).
    let response = check(
        &server,
        "{\"minYield\":0.5,\"meanRange\":{\"low\":0.4,\"high\":0.45},\"maxObjective\":0.1}",
    );
    assert!(response.get("error").is_none(), "{response:?}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (11, 10, 4, 6, 1), "{body:?}");
    let entries = entries_of(&body);
    // (seq, kind, schematic, status, reason); the MCP reasons name the
    // MCP arguments (minYield/meanRange/maxObjective) where the CLI
    // names --min-yield/--mean-range/--max-objective, and are otherwise
    // verbatim — including `no successful corners/samples`.
    assert_eq!(
        entries,
        [
            (
                1,
                "corners".to_string(),
                "divider".to_string(),
                "pass".to_string(),
                "mean 0.42 within meanRange 0.4:0.45".to_string()
            ),
            (
                2,
                "montecarlo".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "mean 0.9 outside meanRange 0.4:0.45".to_string()
            ),
            (
                3,
                "corners".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "no successful corners/samples".to_string()
            ),
            (
                4,
                "yield".to_string(),
                "divider".to_string(),
                "pass".to_string(),
                "yield 1 >= minYield 0.5".to_string()
            ),
            (
                5,
                "yield".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "yield 0 below minYield 0.5".to_string()
            ),
            (
                6,
                "yield".to_string(),
                "other".to_string(),
                "pass".to_string(),
                "yield 0.75 >= minYield 0.5".to_string()
            ),
            (
                7,
                "optimize".to_string(),
                "divider".to_string(),
                "pass".to_string(),
                "objective 0.05 <= maxObjective 0.1".to_string()
            ),
            (
                8,
                "optimize".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "no recorded objective".to_string()
            ),
            (
                9,
                "sensitivity".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "nominal 0.5 outside meanRange 0.4:0.45".to_string()
            ),
            (
                10,
                "sensitivity".to_string(),
                "divider".to_string(),
                "fail".to_string(),
                "no recorded nominal".to_string()
            ),
            (
                11,
                "mystery".to_string(),
                "divider".to_string(),
                "skipped".to_string(),
                "unknown kind 'mystery'; no spec bound applies to this kind".to_string()
            ),
        ]
    );

    // Bounds are inclusive: a yield exactly at minYield and a mean
    // exactly at both meanRange ends pass.
    let response = check(&server, "{\"kind\":\"yield\",\"minYield\":1}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (3, 3, 1, 2, 0), "{body:?}");
    assert_eq!(entries_of(&body)[0].4, "yield 1 >= minYield 1", "{body:?}");
    let response = check(
        &server,
        "{\"kind\":\"corners\",\"meanRange\":{\"low\":0.42,\"high\":0.42}}",
    );
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (2, 2, 1, 1, 0), "{body:?}");
    assert_eq!(
        entries_of(&body)[0].4,
        "mean 0.42 within meanRange 0.42:0.42",
        "{body:?}"
    );
    assert_eq!(
        entries_of(&body)[1].4,
        "no successful corners/samples",
        "{body:?}"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_filters_and_skips_entries_without_a_bound() {
    let root = seeded_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Only minYield: corners/montecarlo/sensitivity skip naming
    // meanRange (including the null-summary corners seq 3, whose
    // missing bound takes precedence over its null summary),
    // optimize skips naming maxObjective, the three yield entries
    // are evaluated, and the unknown kind skips.
    let response = check(&server, "{\"minYield\":0.5}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (11, 3, 2, 1, 8), "{body:?}");
    let entries = entries_of(&body);
    let by_seq = |seq: i64| entries.iter().find(|entry| entry.0 == seq).unwrap().clone();
    assert_eq!(by_seq(1).3, "skipped");
    assert_eq!(by_seq(1).4, "no meanRange bound given for corners entries");
    assert_eq!(
        by_seq(2).4,
        "no meanRange bound given for montecarlo entries"
    );
    assert_eq!(
        by_seq(3).4,
        "no meanRange bound given for corners entries",
        "null-summary corners skip names the missing bound, not the null summary"
    );
    assert_eq!(
        by_seq(7).4,
        "no maxObjective bound given for optimize entries"
    );
    assert_eq!(
        by_seq(9).4,
        "no meanRange bound given for sensitivity entries"
    );
    assert_eq!(by_seq(4).3, "pass");
    assert_eq!(by_seq(5).3, "fail");

    // Yield entries skip naming minYield when only another bound
    // is given; only skipped entries still succeed with zeros evaluated.
    let response = check(&server, "{\"kind\":\"yield\",\"maxObjective\":0.1}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (3, 0, 0, 0, 3), "{body:?}");
    for entry in entries_of(&body) {
        assert_eq!(entry.4, "no minYield bound given for yield entries");
    }

    // The sensitivity nominal passes inside meanRange (the documented
    // reuse of the mean bound for a measured voltage), and its null
    // nominal fails with the recorded-metric reason.
    let response = check(
        &server,
        "{\"kind\":\"sensitivity\",\"meanRange\":{\"low\":0.4,\"high\":0.6}}",
    );
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (2, 2, 1, 1, 0), "{body:?}");
    assert_eq!(
        entries_of(&body)[0].4,
        "nominal 0.5 within meanRange 0.4:0.6",
        "{body:?}"
    );
    assert_eq!(entries_of(&body)[1].4, "no recorded nominal", "{body:?}");

    // Exact-match filters combine, as in experiment.history.
    let response = check(
        &server,
        "{\"schematic\":\"other\",\"kind\":\"yield\",\"minYield\":0.5}",
    );
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (1, 1, 1, 0, 0), "{body:?}");
    assert_eq!(entries_of(&body)[0].0, 6);
    let response = check(&server, "{\"schematic\":\"divider\",\"minYield\":0.5}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (10, 2, 1, 1, 8), "{body:?}");

    // A schematic with no records matches nothing (not an error).
    let response = check(&server, "{\"schematic\":\"absent\",\"minYield\":0.5}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (0, 0, 0, 0, 0), "{body:?}");
    assert!(entries_of(&body).is_empty(), "{body:?}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_reports_entries_in_seq_order_for_an_out_of_order_log() {
    let root = unique_temp();
    let file = history_file(&root);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // seq 2 before seq 1 in the file, as in the CLI test: entries are
    // reported in seq order regardless of log line order.
    std::fs::write(&file, format!("{}\n{}\n", SEEDED_LINES[3], SEEDED_LINES[0])).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let response = check(
        &server,
        "{\"minYield\":0.5,\"meanRange\":{\"low\":0.4,\"high\":0.45}}",
    );
    let body = structured(&response).clone();
    let seqs: Vec<i64> = entries_of(&body).iter().map(|entry| entry.0).collect();
    assert_eq!(seqs, [1, 4], "{body:?}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_rejects_missing_and_bad_bounds_and_unknown_kinds() {
    let root = seeded_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // No spec bound at all: -32602 naming the three options, mirroring
    // the CLI usage error.
    let response = check(&server, "{}");
    assert_eq!(error_code(&response), -32602, "{response:?}");
    let message = error_message(&response).to_string();
    assert!(
        message.contains("requires at least one spec bound"),
        "{message}"
    );
    for option in ["minYield", "meanRange", "maxObjective"] {
        assert!(message.contains(option), "{message}");
    }
    // Filters alone are not a bound either.
    let response = check(&server, "{\"schematic\":\"divider\",\"kind\":\"corners\"}");
    assert_eq!(error_code(&response), -32602, "{response:?}");

    // An unknown kind lists the kinds, as in experiment.history.
    let response = check(&server, "{\"kind\":\"bogus\",\"minYield\":0.5}");
    assert_eq!(error_code(&response), -32602, "{response:?}");
    let message = error_message(&response).to_string();
    assert!(
        message.contains("unknown experiment kind 'bogus'"),
        "{message}"
    );
    for kind in ["corners", "montecarlo", "optimize", "sensitivity", "yield"] {
        assert!(message.contains(kind), "{message}");
    }

    // Malformed bounds are -32602 naming the argument: wrong types,
    // non-finite numbers (1e999 parses to infinity), a reversed or
    // incomplete or non-object meanRange, and unknown meanRange fields.
    for arguments in [
        "{\"minYield\":\"0.5\"}",
        "{\"minYield\":true}",
        "{\"minYield\":null}",
        "{\"minYield\":1e999}",
        "{\"maxObjective\":\"0.1\"}",
        "{\"maxObjective\":1e999}",
        "{\"meanRange\":{\"low\":0.6,\"high\":0.5}}",
        "{\"meanRange\":{\"low\":0.1}}",
        "{\"meanRange\":{\"high\":0.5}}",
        "{\"meanRange\":{\"low\":\"0\",\"high\":1}}",
        "{\"meanRange\":{\"low\":0,\"high\":1e999}}",
        "{\"meanRange\":[0,1]}",
        "{\"meanRange\":0.5}",
        "{\"meanRange\":{\"low\":0,\"high\":1,\"extra\":2}}",
        "{\"schematic\":3,\"minYield\":0.5}",
        "{\"kind\":3,\"minYield\":0.5}",
    ] {
        let response = check(&server, arguments);
        assert_eq!(error_code(&response), -32602, "{arguments}: {response:?}");
    }

    // The bad meanRange cases name the argument (and the low <= high
    // rule for a reversed range).
    let response = check(&server, "{\"meanRange\":{\"low\":0.6,\"high\":0.5}}");
    assert!(
        error_message(&response).contains("low <= high"),
        "{}",
        error_message(&response)
    );
    let response = check(&server, "{\"minYield\":1e999}");
    assert!(
        error_message(&response).contains("'minYield' must be a finite number"),
        "{}",
        error_message(&response)
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_missing_history_is_zeros_and_corrupt_line_fails_named() {
    let root = unique_temp();
    let file = history_file(&root);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // A missing history file is an empty history: success with every
    // count zero, and checking creates nothing.
    let response = check(&server, "{\"minYield\":0.5}");
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (0, 0, 0, 0, 0), "{body:?}");
    assert!(entries_of(&body).is_empty(), "{body:?}");
    assert!(!file.exists(), "checking must create nothing");

    // A corrupt line fails the whole call naming the physical line,
    // exactly as experiment.history does.
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{}\nnot json\n", SEEDED_LINES[0])).unwrap();
    let response = check(&server, "{\"minYield\":0.5}");
    assert_eq!(error_code(&response), -32001, "{response:?}");
    assert!(
        error_message(&response).contains("invalid experiment history line 2"),
        "{}",
        error_message(&response)
    );

    // A valid-JSON non-record line is corrupt at its line too.
    std::fs::write(&file, format!("{}\n[1,2]\n", SEEDED_LINES[0])).unwrap();
    let response = check(&server, "{\"minYield\":0.5}");
    assert_eq!(error_code(&response), -32001, "{response:?}");
    assert!(
        error_message(&response).contains("invalid experiment history line 2"),
        "{}",
        error_message(&response)
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_validates_arguments_before_requiring_an_active_project() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            // A valid check without an active project is -32003.
            tool_call(1, "experiment.check", "{\"minYield\":0.5}"),
            // Invalid arguments are reported before the missing
            // project, matching the neighbouring experiment tools:
            // no bounds, an unknown kind, and a reversed meanRange
            // are all -32602 here.
            tool_call(2, "experiment.check", "{}"),
            tool_call(
                3,
                "experiment.check",
                "{\"kind\":\"bogus\",\"minYield\":0.5}",
            ),
            tool_call(
                4,
                "experiment.check",
                "{\"meanRange\":{\"low\":0.6,\"high\":0.5}}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003, "{responses:?}");
    for response in &responses[1..] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    let _ = std::fs::remove_dir_all(root);
}

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from
/// the schematic parameters `rval`/`r2val` (both `1k`).
fn parameterized_divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

#[test]
fn check_evaluates_history_recorded_by_a_real_corners_run() {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "check-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Seed the history with an actual corners run (mean of 0.5 and
    // 1/3 is about 0.4167), recorded by the shared store.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\"measure\":\"out\"}",
        )],
    );
    structured(&responses[0]);

    let response = check(
        &server,
        "{\"kind\":\"corners\",\"meanRange\":{\"low\":0.4,\"high\":0.45}}",
    );
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (1, 1, 1, 0, 0), "{body:?}");
    let entries = entries_of(&body);
    assert_eq!(entries[0].3, "pass", "{body:?}");
    assert!(
        entries[0].4.contains("within meanRange 0.4:0.45"),
        "{body:?}"
    );

    let response = check(
        &server,
        "{\"kind\":\"corners\",\"meanRange\":{\"low\":0.5,\"high\":0.6}}",
    );
    let body = structured(&response).clone();
    assert_eq!(counts_of(&body), (1, 1, 0, 1, 0), "{body:?}");
    assert!(
        entries_of(&body)[0].4.contains("outside meanRange 0.5:0.6"),
        "{body:?}"
    );
    // Checking wrote no new history line: only the corners run is logged.
    let lines = std::fs::read_to_string(history_file(&root)).unwrap();
    assert_eq!(lines.lines().count(), 1, "{lines}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_tool_list_entry_mirrors_the_history_and_corners_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\",\"params\":{}}".to_string()],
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
            .unwrap_or_else(|| panic!("{name} tool"))
    };
    let check_tool = find("experiment.check");
    // The annotations mirror experiment.history exactly: read-only,
    // non-destructive, idempotent, closed-world (unlike
    // `experiment.corners`, whose runs append history lines).
    assert_eq!(
        check_tool.get("annotations"),
        find("experiment.history").get("annotations")
    );
    assert_eq!(
        find("experiment.corners")
            .get("annotations")
            .unwrap()
            .get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    let annotations = check_tool.get("annotations").expect("annotations");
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

    // The schema carries only the five optional arguments, with the
    // kind enum and the meanRange {low, high} object.
    let schema = check_tool.get("inputSchema").expect("inputSchema");
    assert!(schema.get("required").is_none(), "no required arguments");
    let properties = schema.get("properties").expect("properties");
    for field in ["schematic", "kind", "minYield", "meanRange", "maxObjective"] {
        assert!(properties.get(field).is_some(), "property {field}");
    }
    let kinds: Vec<&str> = properties
        .get("kind")
        .unwrap()
        .get("enum")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        kinds,
        ["corners", "montecarlo", "optimize", "sensitivity", "yield"]
    );
    let mean_range = properties.get("meanRange").unwrap();
    assert_eq!(
        mean_range
            .get("required")
            .and_then(JsonValue::as_array)
            .map(|items| items
                .iter()
                .filter_map(JsonValue::as_str)
                .collect::<Vec<_>>()),
        Some(vec!["low", "high"])
    );

    let _ = std::fs::remove_dir_all(root);
}
