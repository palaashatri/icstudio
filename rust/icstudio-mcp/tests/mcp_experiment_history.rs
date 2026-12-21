//! MCP experiment run history: the one-shot `experiment.*` tools and
//! `experiment.run` append one shared-store history line per completed
//! run (CLI-identical summary and `inputHash` descriptors), and the
//! read-only `experiment.history` tool lists/filter/bounds the log
//! exactly as the CLI `experiment history` command does.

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
        "icstudio-mcp-experiment-history-{}-{}",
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

/// An openable project holding the parameterized divider at revision 1.
fn parameterized_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "history-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn history_file(root: &std::path::Path) -> PathBuf {
    root.join(".icstudio/experiments/history.jsonl")
}

/// The parsed records of `root`'s history log, in file order.
fn history_records(root: &std::path::Path) -> Vec<JsonValue> {
    let text = std::fs::read_to_string(history_file(root)).expect("history log text");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| parse(line).expect("history record JSON"))
        .collect()
}

const CORNERS_ARGUMENTS: &str =
    "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\"measure\":\"out\"}";

#[test]
fn direct_corners_records_seq_one_with_null_setup_and_the_cli_hash() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.corners", CORNERS_ARGUMENTS)],
    );
    let body = structured(&responses[0]).clone();

    let records = history_records(&root);
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.get("seq").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        record.get("kind").and_then(JsonValue::as_str),
        Some("corners")
    );
    assert_eq!(
        record.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(
        record.get("measure").and_then(JsonValue::as_str),
        Some("out")
    );
    // A direct one-shot call records no saved setup.
    assert_eq!(record.get("setup"), Some(&JsonValue::Null));
    // The summary copies the printed outcome fields.
    let summary = record.get("summary").expect("record summary");
    assert_eq!(summary.get("failed"), body.get("failed"));
    assert_eq!(summary.get("summary"), body.get("summary"));
    assert_eq!(summary.get("failed").and_then(JsonValue::as_i64), Some(0));
    // The inputHash is the CLI descriptor's FNV-1a hash, byte-for-byte.
    assert_eq!(
        record.get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#,
            )
            .as_str()
        )
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_with_temperature_records_the_extended_descriptor_hash() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
                 \"temperatureCelsius\":125}",
            ),
            tool_call(2, "experiment.corners", CORNERS_ARGUMENTS),
        ],
    );
    for response in &responses {
        structured(response);
    }
    let records = history_records(&root);
    assert_eq!(records.len(), 2);
    // Present temperature: the legacy descriptor extended with one
    // trailing `temperatureCelsius` field after `measure`.
    assert_eq!(
        records[0].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out","temperatureCelsius":125}"#,
            )
            .as_str()
        )
    );
    // Absent temperature: the legacy descriptor byte-for-byte (the
    // pre-existing hash assertion above, unchanged).
    assert_eq!(
        records[1].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#,
            )
            .as_str()
        )
    );
    assert_ne!(records[0].get("inputHash"), records[1].get("inputHash"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_yield_optimize_and_sensitivity_with_temperature_record_extended_hashes() {
    // Present temperature: each legacy descriptor extended with one
    // trailing `temperatureCelsius` field appended last (after
    // `variations` for montecarlo, after `spec` for yield, after
    // `tolerance` for optimize, after `stepScale` for sensitivity).
    // Absent: the legacy descriptors byte-for-byte.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"temperatureCelsius\":125}",
            ),
            tool_call(
                2,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.4,\"high\":0.6},\"temperatureCelsius\":125}",
            ),
            tool_call(
                3,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000},\
                 {\"name\":\"r2val\",\"low\":500,\"high\":2000,\"start\":1000}],\
                 \"temperatureCelsius\":125}",
            ),
            tool_call(
                4,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                 \"temperatureCelsius\":125}",
            ),
            tool_call(
                5,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]}",
            ),
            tool_call(
                6,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.4,\"high\":0.6}}",
            ),
            tool_call(
                7,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000},\
                 {\"name\":\"r2val\",\"low\":500,\"high\":2000,\"start\":1000}]}",
            ),
            tool_call(
                8,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"]}",
            ),
        ],
    );
    for response in &responses {
        structured(response);
    }
    let records = history_records(&root);
    assert_eq!(records.len(), 8);
    let hot_descriptors: [&[u8]; 4] = [
        br#"{"kind":"montecarlo","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"temperatureCelsius":125}"#,
        br#"{"kind":"yield","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.4,"high":0.6},"temperatureCelsius":125}"#,
        br#"{"kind":"optimize","schematic":"divider","measure":"out","target":0.5,"parameters":["r2val=500:2000:1000","rval=500:2000:1000"],"maxIterations":1000,"tolerance":0.00000001,"temperatureCelsius":125}"#,
        br#"{"kind":"sensitivity","schematic":"divider","measure":"out","parameters":[{"parameter":"rval","nominal":1000}],"stepScale":1,"temperatureCelsius":125}"#,
    ];
    let legacy_descriptors: [&[u8]; 4] = [
        br#"{"kind":"montecarlo","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
        br#"{"kind":"yield","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.4,"high":0.6}}"#,
        br#"{"kind":"optimize","schematic":"divider","measure":"out","target":0.5,"parameters":["r2val=500:2000:1000","rval=500:2000:1000"],"maxIterations":1000,"tolerance":0.00000001}"#,
        br#"{"kind":"sensitivity","schematic":"divider","measure":"out","parameters":[{"parameter":"rval","nominal":1000}],"stepScale":1}"#,
    ];
    for index in 0..4 {
        assert_eq!(
            records[index].get("inputHash").and_then(JsonValue::as_str),
            Some(icstudio_platform::evidence::fnv1a64(hot_descriptors[index]).as_str()),
            "hot record {index}"
        );
        assert_eq!(
            records[index + 4]
                .get("inputHash")
                .and_then(JsonValue::as_str),
            Some(icstudio_platform::evidence::fnv1a64(legacy_descriptors[index]).as_str()),
            "absent record {}",
            index + 4
        );
        assert_ne!(
            records[index].get("inputHash"),
            records[index + 4].get("inputHash")
        );
        // Measured summaries are invariant (Level-1 honest bound): the
        // hot summary equals the absent summary for each kind.
        assert_eq!(
            records[index].get("summary"),
            records[index + 4].get("summary"),
            "kind {index} summary invariance"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_run_records_the_setup_name_and_hashes_like_the_direct_call() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.save",
                "{\"name\":\"corners-setup\",\"spec\":{\"kind\":\"corners\",\
                 \"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\"}}}",
            ),
            tool_call(2, "experiment.run", "{\"name\":\"corners-setup\"}"),
            tool_call(3, "experiment.corners", CORNERS_ARGUMENTS),
        ],
    );
    assert_eq!(
        structured(&responses[0])
            .get("kind")
            .and_then(JsonValue::as_str),
        Some("corners")
    );
    // The saved run's structured result equals the direct call's.
    assert_eq!(structured(&responses[1]), structured(&responses[2]));

    let records = history_records(&root);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].get("seq").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        records[0].get("setup").and_then(JsonValue::as_str),
        Some("corners-setup"),
        "saved run records the setup name: {:?}",
        records[0]
    );
    assert_eq!(records[1].get("seq").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(records[1].get("setup"), Some(&JsonValue::Null));
    // The same inputs hash the same whether run saved or direct.
    assert_eq!(records[0].get("inputHash"), records[1].get("inputHash"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_yield_optimize_and_sensitivity_record_cli_summaries_and_hashes() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]}",
            ),
            tool_call(
                2,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.4,\"high\":0.6}}",
            ),
            tool_call(
                3,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000},\
                 {\"name\":\"r2val\",\"low\":500,\"high\":2000,\"start\":1000}]}",
            ),
            tool_call(
                4,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"]}",
            ),
        ],
    );
    for response in &responses {
        structured(response);
    }

    let records = history_records(&root);
    assert_eq!(records.len(), 4);
    let kinds: Vec<Option<&str>> = records
        .iter()
        .map(|record| record.get("kind").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(
        kinds,
        [
            Some("montecarlo"),
            Some("yield"),
            Some("optimize"),
            Some("sensitivity")
        ]
    );
    for (index, record) in records.iter().enumerate() {
        assert_eq!(
            record.get("seq").and_then(JsonValue::as_i64),
            Some(index as i64 + 1)
        );
        assert_eq!(record.get("setup"), Some(&JsonValue::Null));
    }

    // Monte Carlo: failed count + summary-or-null, copied from output,
    // hashed over the CLI montecarlo descriptor.
    let mc_summary = records[0].get("summary").expect("montecarlo summary");
    assert_eq!(
        mc_summary.get("failed"),
        structured(&responses[0]).get("failed")
    );
    assert_eq!(
        mc_summary.get("summary"),
        structured(&responses[0]).get("summary")
    );
    assert_eq!(
        records[0].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"montecarlo","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
            )
            .as_str()
        )
    );

    // Yield: passing/samples/yield/failedMeasures, copied from output.
    let yield_summary = records[1].get("summary").expect("yield summary");
    for field in ["passing", "samples", "yield", "failedMeasures"] {
        assert_eq!(
            yield_summary.get(field),
            structured(&responses[1]).get(field),
            "yield summary field {field}"
        );
    }
    assert_eq!(
        records[1].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"yield","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.4,"high":0.6}}"#,
            )
            .as_str()
        )
    );

    // Optimize: objective/iterations/converged, copied from output;
    // hashed over the sorted `--param`-style specs in number text.
    let opt_summary = records[2].get("summary").expect("optimize summary");
    for field in ["objective", "iterations", "converged"] {
        assert_eq!(
            opt_summary.get(field),
            structured(&responses[2]).get(field),
            "optimize summary field {field}"
        );
    }
    assert_eq!(
        records[2].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"optimize","schematic":"divider","measure":"out","target":0.5,"parameters":["r2val=500:2000:1000","rval=500:2000:1000"],"maxIterations":1000,"tolerance":0.00000001}"#,
            )
            .as_str()
        )
    );

    // Sensitivity: the nominal output, copied from output; hashed over
    // the sorted nominal parameters at their parsed values.
    let sens_summary = records[3].get("summary").expect("sensitivity summary");
    assert_eq!(
        sens_summary.get("nominal"),
        structured(&responses[3]).get("nominal")
    );
    assert_eq!(
        records[3].get("inputHash").and_then(JsonValue::as_str),
        Some(
            icstudio_platform::evidence::fnv1a64(
                br#"{"kind":"sensitivity","schematic":"divider","measure":"out","parameters":[{"parameter":"rval","nominal":1000}],"stepScale":1}"#,
            )
            .as_str()
        )
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn history_tool_filters_limits_and_reports_missing_and_corrupt_logs() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let file = history_file(&root);

    // A missing history file is an empty history, not an error.
    let responses = serve(&server, &[tool_call(1, "experiment.history", "{}")]);
    let body = structured(&responses[0]).clone();
    assert_eq!(body.get("total").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(body.get("shown").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("entries")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(0)
    );
    assert!(!file.exists(), "listing must create nothing");

    // Seed a log with distinguishable records.
    let lines = [
        r#"{"seq":1,"kind":"corners","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":null},"inputHash":"0000000000000001"}"#,
        r#"{"seq":2,"kind":"montecarlo","schematic":"divider","measure":"out","setup":null,"summary":{"failed":0,"summary":null},"inputHash":"0000000000000002"}"#,
        r#"{"seq":3,"kind":"corners","schematic":"other","measure":"out","setup":"s1","summary":{"failed":1,"summary":null},"inputHash":"0000000000000003"}"#,
        r#"{"seq":4,"kind":"yield","schematic":"divider","measure":"out","setup":null,"summary":{"passing":2,"samples":4,"yield":0.5,"failedMeasures":0},"inputHash":"0000000000000004"}"#,
    ];
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{}\n", lines.join("\n"))).unwrap();

    let history = |arguments: &str| {
        serve(&server, &[tool_call(10, "experiment.history", arguments)])[0].clone()
    };
    let seqs_of = |response: &JsonValue| -> Vec<i64> {
        structured(response)
            .get("entries")
            .and_then(JsonValue::as_array)
            .expect("entries array")
            .iter()
            .map(|entry| {
                entry
                    .get("seq")
                    .and_then(JsonValue::as_i64)
                    .expect("entry seq")
            })
            .collect()
    };

    // Unfiltered: every record, verbatim, in log order.
    let response = history("{}");
    let body = structured(&response).clone();
    assert_eq!(body.get("total").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(body.get("shown").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(seqs_of(&response), [1, 2, 3, 4]);
    for entry in body.get("entries").and_then(JsonValue::as_array).unwrap() {
        assert!(lines.contains(&icstudio_project::experiment_ordered_json(entry).as_str()));
    }

    // Exact-match filters, singly and combined.
    assert_eq!(seqs_of(&history("{\"schematic\":\"divider\"}")), [1, 2, 4]);
    assert_eq!(seqs_of(&history("{\"kind\":\"corners\"}")), [1, 3]);
    assert_eq!(
        seqs_of(&history("{\"schematic\":\"divider\",\"kind\":\"corners\"}")),
        [1]
    );
    let response = history("{\"schematic\":\"absent\"}");
    assert_eq!(
        structured(&response)
            .get("total")
            .and_then(JsonValue::as_i64),
        Some(0)
    );

    // Limit shows the last N matching; total stays exact.
    let response = history("{\"limit\":2}");
    assert_eq!(
        structured(&response)
            .get("total")
            .and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        structured(&response)
            .get("shown")
            .and_then(JsonValue::as_i64),
        Some(2)
    );
    assert_eq!(seqs_of(&response), [3, 4]);
    assert_eq!(
        seqs_of(&history("{\"schematic\":\"divider\",\"limit\":1}")),
        [4]
    );
    assert_eq!(
        seqs_of(&history("{\"kind\":\"corners\",\"limit\":99}")),
        [1, 3]
    );

    // An unknown kind is an invalid parameter listing the kinds; a
    // non-positive or mistyped limit is an invalid parameter too.
    let response = history("{\"kind\":\"bogus\"}");
    assert_eq!(error_code(&response), -32602);
    let message = error_message(&response).to_string();
    assert!(
        message.contains("unknown experiment kind 'bogus'"),
        "{message}"
    );
    for kind in ["corners", "montecarlo", "optimize", "sensitivity", "yield"] {
        assert!(message.contains(kind), "{message}");
    }
    for arguments in [
        "{\"limit\":0}",
        "{\"limit\":-1}",
        "{\"limit\":\"2\"}",
        "{\"limit\":1.5}",
        "{\"kind\":3}",
        "{\"schematic\":3}",
    ] {
        let response = history(arguments);
        assert_eq!(error_code(&response), -32602, "{arguments}");
    }

    // A corrupt line fails the whole call naming the physical line.
    std::fs::write(&file, format!("{}\nnot json\n", lines[0])).unwrap();
    let response = history("{}");
    assert_eq!(error_code(&response), -32001);
    assert!(
        error_message(&response).contains("invalid experiment history line 2"),
        "{}",
        error_message(&response)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn history_tool_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.history", "{}"),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `experiment.corners`.
            tool_call(2, "experiment.history", "{\"kind\":\"bogus\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn recording_failure_is_silent_best_effort_and_the_tool_still_succeeds() {
    let root = parameterized_divider_project();
    // Make the history path a directory: appending must fail, the call
    // must still succeed with its normal result (the documented MCP
    // choice: silent best-effort, no output change).
    std::fs::create_dir_all(history_file(&root)).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.corners", CORNERS_ARGUMENTS)],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    assert!(history_file(&root).is_dir());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn history_tool_list_entry_mirrors_the_corners_annotations() {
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
    let history = find("experiment.history");
    let corners = find("experiment.corners");
    // Read-only, non-destructive, idempotent, closed-world (unlike
    // `experiment.corners`, whose runs append the history lines
    // this tool reads). The corners annotations are referenced so
    // the contrast is explicit.
    assert_eq!(
        corners.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    let annotations = history.get("annotations").expect("annotations");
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

    // The schema carries only the three optional arguments.
    let schema = history.get("inputSchema").expect("inputSchema");
    assert!(schema.get("required").is_none(), "no required arguments");
    let properties = schema.get("properties").expect("properties");
    for field in ["schematic", "kind", "limit"] {
        assert!(properties.get(field).is_some(), "property {field}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn model_package_appends_last_to_the_descriptor_hash_only_when_non_default() {
    // A non-default `modelPackage` appends `,"modelPackage":"<name>"`
    // LAST (after `temperatureCelsius` when present) to each kind's
    // legacy descriptor; absent/explicit `open_demo_level1` leaves
    // the descriptor byte-identical (unlike temperature
    // presence-keying, explicit level1 equals absent).
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", CORNERS_ARGUMENTS),
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
                 \"modelPackage\":\"open_demo_level1\"}",
            ),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
                 \"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                5,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                6,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.4,\"high\":0.6},\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                7,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000},\
                 {\"name\":\"r2val\",\"low\":500,\"high\":2000,\"start\":1000}],\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                8,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\"}",
            ),
        ],
    );
    for response in &responses {
        structured(response);
    }
    let records = history_records(&root);
    assert_eq!(records.len(), 8);
    let descriptors: [&[u8]; 8] = [
        br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#,
        // Explicit level1: byte-identical to the absent descriptor.
        br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#,
        br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out","modelPackage":"open_demo_bsim4"}"#,
        br#"{"kind":"corners","schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out","temperatureCelsius":125,"modelPackage":"open_demo_bsim4"}"#,
        br#"{"kind":"montecarlo","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"temperatureCelsius":125,"modelPackage":"open_demo_bsim4"}"#,
        br#"{"kind":"yield","schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.4,"high":0.6},"temperatureCelsius":125,"modelPackage":"open_demo_bsim4"}"#,
        br#"{"kind":"optimize","schematic":"divider","measure":"out","target":0.5,"parameters":["r2val=500:2000:1000","rval=500:2000:1000"],"maxIterations":1000,"tolerance":0.00000001,"temperatureCelsius":125,"modelPackage":"open_demo_bsim4"}"#,
        br#"{"kind":"sensitivity","schematic":"divider","measure":"out","parameters":[{"parameter":"rval","nominal":1000}],"stepScale":1,"temperatureCelsius":125,"modelPackage":"open_demo_bsim4"}"#,
    ];
    for (index, descriptor) in descriptors.iter().enumerate() {
        assert_eq!(
            records[index].get("inputHash").and_then(JsonValue::as_str),
            Some(icstudio_platform::evidence::fnv1a64(descriptor).as_str()),
            "record {index}"
        );
    }
    assert_eq!(records[0].get("inputHash"), records[1].get("inputHash"));
    assert_ne!(records[2].get("inputHash"), records[0].get("inputHash"));
    assert_ne!(records[3].get("inputHash"), records[2].get("inputHash"));
    let _ = std::fs::remove_dir_all(root);
}
