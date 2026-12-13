//! MCP argument discipline: `simulate` stray analysis-specific
//! fields refused by name (`-32602`), unknown top-level tool
//! arguments refused generically from each tool's advertised
//! schema, saved-experiment synthesis refusing unknown nested
//! fields, the saved-path invalid-spec error code (`-32602`) versus
//! a corrupt stored file (`-32001`), and direct integer spellings
//! staying strict where saved synthesis canonicalizes (the
//! canonicalization itself is pinned by the unit tests in
//! `saved_experiments.rs`).

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ExperimentStore, ProjectStore};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-argument-discipline-{label}-{}-{}",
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

fn divider_project() -> PathBuf {
    let root = unique_temp("divider");
    ProjectStore::create(
        &root,
        "argument-discipline-divider",
        icstudio_project::ObjectId::new(0x4242_4242_4242_4242, 0x7777_7777_7777_7777),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn simulate_stray_fields_refused_by_name_and_right_analysis_unaffected() {
    let root = unique_temp("no-active");
    let server = McpServer::new(root.clone(), None);

    // (wrong analysis, stray field): presence alone -- even a
    // wrong-typed `"bogus"` value -- is refused `-32602` naming the
    // field, before the no-active-project `-32003`.
    let strays: &[(&str, &str, &str)] = &[
        ("op", "source", "\"bogus\""),
        ("tran", "start", "\"bogus\""),
        ("ac", "stop", "\"bogus\""),
        ("noise", "step", "\"bogus\""),
        ("op", "timeStep", "\"bogus\""),
        ("dc", "stopTime", "\"bogus\""),
        ("op", "startFrequency", "\"bogus\""),
        ("tran", "stopFrequency", "\"bogus\""),
        ("pss", "points", "\"bogus\""),
        ("ac", "outputNode", "\"bogus\""),
        ("dc", "inputSource", "\"bogus\""),
        ("pac", "inputSources", "\"bogus\""),
        // The previously guarded fields stay refused by name too.
        ("op", "period", "\"bogus\""),
        ("tran", "harmonics", "\"bogus\""),
        ("hb", "pacSteps", "\"bogus\""),
        ("pac", "pxfSteps", "\"bogus\""),
        ("ac", "pnoiseSteps", "\"bogus\""),
        ("hb", "conversionSideband", "\"bogus\""),
        ("op", "adaptive", "true"),
    ];
    let requests: Vec<String> = strays
        .iter()
        .enumerate()
        .map(|(index, (analysis, field, value))| {
            tool_call(
                100 + index as u64,
                "simulate",
                &format!(
                    "{{\"name\":\"divider\",\"analysis\":\"{analysis}\",\"{field}\":{value}}}"
                ),
            )
        })
        .collect();
    let responses = serve(&server, &requests);
    for ((_, field, _), response) in strays.iter().zip(&responses) {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains(field),
            "{field}: {}",
            error_message(response)
        );
    }

    // The same fields on an analysis that reads them are unaffected:
    // each well-formed call passes argument validation and reaches
    // the no-active-project refusal.
    let right: &[&str] = &[
        "{\"name\":\"divider\",\"analysis\":\"op\"}",
        "{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"V1\",\"start\":0,\"stop\":1,\"step\":0.5}",
        "{\"name\":\"divider\",\"analysis\":\"tran\",\"timeStep\":0.001,\"stopTime\":0.01,\"adaptive\":true}",
        "{\"name\":\"divider\",\"analysis\":\"pss\",\"period\":0.001,\"timeStep\":0.00001}",
        "{\"name\":\"divider\",\"analysis\":\"pss-auto\",\"period\":0.001,\"timeStep\":0.0001}",
        "{\"name\":\"divider\",\"analysis\":\"hb\",\"period\":0.001,\"harmonics\":3}",
        "{\"name\":\"divider\",\"analysis\":\"pac\",\"period\":0.001,\"harmonics\":3,\
         \"inputSource\":\"V1\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2,\"pacSteps\":0}",
        "{\"name\":\"divider\",\"analysis\":\"pxf\",\"period\":0.001,\"harmonics\":3,\
         \"inputSources\":[\"V1\"],\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2,\"pxfSteps\":0}",
        "{\"name\":\"divider\",\"analysis\":\"pnoise\",\"period\":0.001,\"harmonics\":3,\
         \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2,\"inputSource\":\"V1\",\"conversionSideband\":0,\"pnoiseSteps\":0}",
        "{\"name\":\"divider\",\"analysis\":\"ac\",\"startFrequency\":300,\"stopFrequency\":1700,\"points\":2}",
        "{\"name\":\"divider\",\"analysis\":\"noise\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2,\"outputNode\":\"out\",\"inputSource\":\"V1\"}",
    ];
    let requests: Vec<String> = right
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(200 + index as u64, "simulate", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for (arguments, response) in right.iter().zip(&responses) {
        assert_eq!(error_code(response), -32003, "{arguments}: {response:?}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn top_level_unknown_keys_refused_for_every_tool_shape() {
    // The repository root carries `.project` evidence, so
    // `capability.report` with accepted (absent/`{}`) arguments
    // succeeds against it.
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let server = McpServer::new(repo_root, None);

    let no_arguments = "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\
        \"params\":{\"name\":\"capability.report\"}}"
        .to_string();
    let requests = vec![
        tool_call(1, "capability.report", "{\"bogus\":1}"),
        tool_call(2, "capability.report", "{}"),
        no_arguments,
        tool_call(4, "project.inspect", "{\"bogus\":1}"),
        tool_call(5, "project.inspect", "{}"),
        tool_call(6, "simulate", "{\"analysis\":\"op\",\"bogus\":1}"),
        tool_call(7, "simulate", "{\"name\":\"divider\",\"analysis\":\"op\"}"),
        tool_call(8, "branch.list", "{\"bogus\":1}"),
        tool_call(9, "technology.list", "{\"bogus\":1}"),
        tool_call(10, "experiment.list", "{\"bogus\":1}"),
        tool_call(11, "nope.tool", "{\"bogus\":1}"),
    ];
    let responses = serve(&server, &requests);

    // `capability.report` previously bypassed `tool_arguments`
    // entirely: a bogus key is now refused naming tool and field,
    // while `{}` and absent arguments are accepted.
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(message.contains("capability.report"), "{message}");
    assert!(message.contains("unsupported field 'bogus'"), "{message}");
    assert!(responses[1].get("result").is_some(), "{responses:?}");
    assert!(responses[2].get("result").is_some(), "{responses:?}");

    assert_eq!(error_code(&responses[3]), -32602, "{responses:?}");
    let message = error_message(&responses[3]);
    assert!(message.contains("project.inspect"), "{message}");
    assert!(message.contains("unsupported field 'bogus'"), "{message}");
    // The accepted shape still reaches the handler (`-32003` here).
    assert_eq!(error_code(&responses[4]), -32003, "{responses:?}");

    assert_eq!(error_code(&responses[5]), -32602, "{responses:?}");
    let message = error_message(&responses[5]);
    assert!(message.contains("simulate"), "{message}");
    assert!(message.contains("unsupported field 'bogus'"), "{message}");
    assert_eq!(error_code(&responses[6]), -32003, "{responses:?}");

    // Zero-argument tools reject every key.
    for (index, tool) in [
        (7, "branch.list"),
        (8, "technology.list"),
        (9, "experiment.list"),
    ] {
        assert_eq!(error_code(&responses[index]), -32602, "{responses:?}");
        let message = error_message(&responses[index]);
        assert!(message.contains(tool), "{message}");
        assert!(message.contains("unsupported field 'bogus'"), "{message}");
    }

    // An unknown tool keeps the unknown-tool refusal.
    assert_eq!(error_code(&responses[10]), -32602, "{responses:?}");
    assert!(
        error_message(&responses[10]).contains("unknown tool: nope.tool"),
        "{}",
        error_message(&responses[10])
    );
}

#[test]
fn saved_nested_unknown_fields_refused_32602_with_field_named() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let directory = ExperimentStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();

    let cases: &[(&str, &str, &str)] = &[
        // (setup name, stored document, expected context needle)
        (
            "mc-entry-unknown",
            "{\"kind\":\"montecarlo\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
             \"uniform\":{\"low\":1000,\"high\":3000},\"bogus\":1}]}}",
            "variation 0: unsupported field 'bogus'",
        ),
        (
            "mc-uniform-unknown",
            "{\"kind\":\"montecarlo\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
             \"uniform\":{\"low\":1000,\"high\":3000,\"bogus\":1}}]}}",
            "variation 0.uniform: unsupported field 'bogus'",
        ),
        (
            "mc-normal-unknown",
            "{\"kind\":\"montecarlo\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
             \"normal\":{\"mean\":1000,\"stddev\":100,\"bogus\":1}}]}}",
            "variation 0.normal: unsupported field 'bogus'",
        ),
        (
            "yield-spec-unknown",
            "{\"kind\":\"yield\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
             \"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"spec\":{\"low\":0.25,\"high\":0.5,\"bogus\":1}}}",
            "spec: unsupported field 'bogus'",
        ),
        (
            "opt-entry-unknown",
            "{\"kind\":\"optimize\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"target\":0.5,\"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"bogus\":1}]}}",
            "parameter 0: unsupported field 'bogus'",
        ),
    ];
    for (name, document, _) in cases {
        std::fs::write(directory.join(format!("{name}.json")), document).unwrap();
    }
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, (name, _, _))| {
            tool_call(
                300 + index as u64,
                "experiment.run",
                &format!("{{\"name\":\"{name}\"}}"),
            )
        })
        .collect();
    let responses = serve(&server, &requests);
    for ((_, _, needle), response) in cases.iter().zip(&responses) {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains(needle),
            "{}",
            error_message(response)
        );
    }

    // Both distributions in one entry never reach synthesis: the
    // store's open-time validation refuses it first (its wording),
    // as an invalid spec.
    std::fs::write(
        directory.join("mc-both.json"),
        "{\"kind\":\"montecarlo\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
         \"uniform\":{\"low\":1000,\"high\":3000},\
         \"normal\":{\"mean\":1000,\"stddev\":100}}]}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(400, "experiment.run", "{\"name\":\"mc-both\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    assert!(
        error_message(&responses[0])
            .contains("must contain exactly one of 'uniform' or 'normal', found both"),
        "{}",
        error_message(&responses[0])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_invalid_spec_is_32602_but_corrupt_file_stays_32001() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let directory = ExperimentStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();

    // A hand-written `pacSteps` below its floor (4*1+1): an invalid
    // user spec, refused `-32602` naming `pacSteps`.
    std::fs::write(
        directory.join("pac-floor.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"pacPeriod\":0.001,\"pacHarmonics\":1,\
         \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2,\"pacSteps\":4}}",
    )
    .unwrap();
    // A corrupt (unparseable) stored file stays `-32001`.
    std::fs::write(directory.join("corrupt.json"), "not json").unwrap();

    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.run", "{\"name\":\"pac-floor\"}"),
            tool_call(2, "experiment.run", "{\"name\":\"corrupt\"}"),
            tool_call(3, "experiment.run", "{\"name\":\"missing-setup\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("'pacSteps' must be 0 or at least 5 (4*pacHarmonics + 1)"),
        "{message}"
    );
    assert_eq!(error_code(&responses[1]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[1]).contains("invalid experiment 'corrupt'"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(error_code(&responses[2]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[2]).contains("unknown experiment 'missing-setup'"),
        "{}",
        error_message(&responses[2])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn direct_integer_spellings_stay_strict() {
    // The saved-path canonicalization (`3.0` synthesizing as `3`,
    // pinned by the unit tests in `saved_experiments.rs`) is a
    // stored-file leniency only: the direct `experiment.corners`
    // call still refuses the `hbHarmonics` spelling `3.0` by name.
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"hbPeriod\":0.001,\"hbHarmonics\":3.0}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("hbHarmonics"),
        "{}",
        error_message(&responses[0])
    );
    let _ = std::fs::remove_dir_all(root);
}
