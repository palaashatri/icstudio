//! MCP `experiment.*` autonomous-PSS measure mode: the paired
//! optional `pssAutoPeriod`/`pssAutoTimeStep` arguments (mutually
//! exclusive with the driven `pssPeriod`/`pssTimeStep` pair) switch
//! every measure/persist evaluation to autonomous (free-running)
//! PSS and measure the endpoint (tau = T, the solved period) node
//! voltage, on the stored three-inverter ring fixture whose period
//! is crossing-estimated in-test. Covers the ring corners endpoint
//! (solved period within 20% of the crossing estimate, persisted
//! `pss-auto` manifest, descriptor extension, absent-pair legacy
//! descriptor), a Monte Carlo spot measure, the
//! unpaired/invalid/steps/mutual-exclusion `-32602`-before-`-32003`
//! validation matrix on all five kinds, saved-spec synthesis
//! equality with a direct call plus both-pairs/unpaired saved
//! refusals, and the additive TOOLS schemas.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-pss-auto-{label}-{}-{}",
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

/// Stored three-inverter ring schematic (the `icstudio-spice`
/// `pss_autonomous` / MCP `simulate` ring fixture shape): 1.8 V rail,
/// load capacitors taken from the declared parameter `cload`
/// (default `10p`, so corners/Monte Carlo can sweep it), one-shot
/// kick.
fn ring() -> Schematic {
    let mut schematic = Schematic::new("ring")
        .unwrap()
        .with_parameter("cload", "10p")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap();
    let nodes = ["n1", "n2", "n3"];
    for index in 0..3 {
        let input = nodes[index];
        let output = nodes[(index + 1) % 3];
        schematic = schematic
            .with_instance(
                Instance::primitive(
                    format!("MN{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "0", "0"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "1u")
                .unwrap()
                .with_parameter("l", "0.15u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("MP{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap()
                .with_parameter("w", "2u")
                .unwrap()
                .with_parameter("l", "0.15u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("CL{index}"),
                    DeviceKind::Capacitor,
                    nets(&[output, "0"]),
                    "cload",
                )
                .unwrap(),
            )
            .unwrap();
    }
    schematic
        .with_instance(
            Instance::primitive("KICK", DeviceKind::CurrentSource, nets(&["n1", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,100u,0,0,2n,0")
                .unwrap(),
        )
        .unwrap()
}

fn ring_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-pss-auto-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &ring()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn rising_crossings(times: &[f64], values: &[f64], level: f64) -> Vec<f64> {
    let mut crossings = Vec::new();
    for index in 1..values.len() {
        if values[index - 1] < level && values[index] >= level {
            let span = values[index] - values[index - 1];
            let fraction = if span > 0.0 {
                (level - values[index - 1]) / span
            } else {
                0.0
            };
            crossings.push(times[index - 1] + fraction * (times[index] - times[index - 1]));
        }
    }
    crossings
}

/// Crossing-estimated period of the stored ring from a fine
/// fixed-step transient (the last four rising crossings of `n1` at
/// half-rail), mirroring the spice/MCP `simulate` ring estimate.
fn ring_crossing_estimate(root: &std::path::Path) -> f64 {
    let circuit = icstudio_spice::load_circuit(
        root,
        "ring",
        icstudio_spice::DEFAULT_DEVICE_PACKAGE,
        icstudio_spice::DEFAULT_MODEL_PACKAGE,
    )
    .unwrap();
    let tran = circuit.transient(5.0e-12, 2.0e-7).unwrap();
    let crossings = rising_crossings(&tran.times, tran.trace("n1").unwrap(), 0.9);
    assert!(crossings.len() >= 3, "schematic ring does not oscillate");
    let tail = &crossings[crossings.len() - 4..];
    (tail.last().unwrap() - tail.first().unwrap()) / (tail.len() - 1) as f64
}

fn corner_value(body: &JsonValue) -> f64 {
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 1, "{body:?}");
    assert_eq!(corners[0].get("error"), Some(&JsonValue::Null), "{body:?}");
    corners[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("corner value")
}

#[test]
fn corners_autonomous_endpoint_solved_period_manifest_and_descriptors() {
    let root = ring_project("corners");
    let estimated = ring_crossing_estimate(&root);
    // 200 steps per period: round(period/timeStep) = 200 exactly.
    let time_step = estimated / 200.0;
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Autonomous corners first (its history entry is entries[0]).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                     \"measure\":\"n1\",\"pssAutoPeriod\":{estimated:e},\
                     \"pssAutoTimeStep\":{time_step:e},\"persist\":true}}"
                ),
            ),
            // The same sweep with no PSS pair is the legacy
            // operating-point measure.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                 \"measure\":\"n1\"}",
            ),
            tool_call(
                3,
                "experiment.history",
                "{\"schematic\":\"ring\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let value = corner_value(body);
    assert!(value.is_finite(), "endpoint {value}");

    // Persisted run: manifest names `pss-auto`; the persisted trace's
    // axis ends at the solved period (within 20% of the crossing
    // estimate), and its endpoint is the measured corner value.
    let run_ids = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(run_ids.len(), 1);
    let run_id = run_ids[0].as_str().expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().run_id, run_id);
    assert_eq!(stored.manifest().analysis, "pss-auto");
    let signal = stored.signals().get("n1").unwrap_or_else(|| {
        panic!(
            "persisted n1 signal: {:?}",
            stored.signals().keys().collect::<Vec<_>>()
        )
    });
    let solved = *signal
        .axis
        .last()
        .expect("persisted trace axis is non-empty");
    assert!(
        ((solved - estimated) / estimated).abs() < 0.2,
        "solved period {solved:e} vs crossing estimate {estimated:e}"
    );
    let endpoint = *signal.values.last().expect("persisted trace values");
    assert!(
        (endpoint - value).abs() <= 1e-6,
        "persisted endpoint {endpoint} vs corner value {value}"
    );

    // History descriptors: the autonomous pair extends the legacy
    // descriptor LAST; the absent-pair call hashes the legacy
    // descriptor byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "ring",
        "cload",
        &["10p".to_string()],
        "n1",
    );
    let mut expected_auto = legacy.trim_end_matches('}').to_string();
    expected_auto.push_str(&format!(
        ",\"pssAutoPeriod\":{},\"pssAutoTimeStep\":{}}}",
        icstudio_project::experiment_history_number(estimated),
        icstudio_project::experiment_history_number(time_step)
    ));
    let entries = structured(&responses[2])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected_auto).as_str()),
        "pss-auto-extended descriptor: {expected_auto}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent pair must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_autonomous_spot_measure() {
    let root = ring_project("mc");
    let estimated = ring_crossing_estimate(&root);
    // 100 steps per period keeps the spot check fast in debug builds.
    let time_step = estimated / 100.0;
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.montecarlo",
            &format!(
                "{{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
                 \"variations\":[{{\"parameter\":\"cload\",\
                 \"normal\":{{\"mean\":1e-11,\"stddev\":1e-13}}}}],\
                 \"pssAutoPeriod\":{estimated:e},\"pssAutoTimeStep\":{time_step:e}}}"
            ),
        )],
    );
    // Each drawn sample is measured autonomously: its endpoint
    // equals the direct autonomous corners endpoint at that sample's
    // drawn `cload` (the endpoint's phase is the shooting solution's,
    // so only the same-input direct measure is a sound oracle).
    let samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 2);
    let mut drawn: Vec<(f64, f64)> = Vec::new();
    for sample in samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(value.is_finite(), "sample {value}");
        let cload = sample
            .get("parameters")
            .and_then(|parameters| parameters.get("cload"))
            .and_then(JsonValue::as_f64)
            .expect("drawn cload");
        drawn.push((cload, value));
    }
    let direct_requests: Vec<String> = drawn
        .iter()
        .enumerate()
        .map(|(index, (cload, _))| {
            tool_call(
                10 + index as u64,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"{cload}\"],\
                     \"measure\":\"n1\",\"pssAutoPeriod\":{estimated:e},\
                     \"pssAutoTimeStep\":{time_step:e}}}"
                ),
            )
        })
        .collect();
    let direct_responses = serve(&server, &direct_requests);
    for (response, (_, value)) in direct_responses.iter().zip(&drawn) {
        let direct = corner_value(structured(response));
        assert!(
            (direct - value).abs() <= 1e-6,
            "autonomous Monte Carlo sample {value} vs direct endpoint {direct}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn autonomous_pair_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\"measure\":\"n1\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"cload\",\"normal\":{\"mean\":1e-11,\"stddev\":1e-13}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"cload\",\"normal\":{\"mean\":1e-11,\"stddev\":1e-13}}],\
             \"spec\":{\"low\":0,\"high\":1.8}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"target\":0.9,\
             \"parameters\":[{\"name\":\"cload\",\"low\":5e-12,\"high\":2e-11,\"start\":1e-11}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"parameters\":[\"cload\"]",
        ),
    ];
    // (suffix, expected -32602 message fragments): unpaired naming
    // the missing partner first, each field's positive-finite
    // refusal, then both pairs together naming both pairs.
    let cases: [(&str, &[&str]); 7] = [
        (",\"pssAutoPeriod\":8e-9", &["pssAutoTimeStep"]),
        (",\"pssAutoTimeStep\":4e-11", &["pssAutoPeriod"]),
        (
            ",\"pssAutoPeriod\":0,\"pssAutoTimeStep\":4e-11",
            &["'pssAutoPeriod'"],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":null",
            &["'pssAutoTimeStep'"],
        ),
        (
            ",\"pssAutoPeriod\":\"8ns\",\"pssAutoTimeStep\":4e-11",
            &["'pssAutoPeriod'"],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":1e999",
            &["'pssAutoTimeStep'"],
        ),
        (
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\
             \"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11",
            &[
                "mutually exclusive",
                "pssPeriod",
                "pssAutoPeriod",
                "pssAutoTimeStep",
            ],
        ),
    ];
    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.to_vec()));
        }
        // A well-formed autonomous pair passes argument validation
        // and reaches the active-project check.
        id += 1;
        requests.push(tool_call(
            id,
            tool,
            &format!("{base},\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11}}"),
        ));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"]));
    }
    // Step-count refusals on corners: raw ratio below 2 (including
    // 1.6, which would round to 2) and a rounded count beyond u32,
    // each naming both fields and echoing both values.
    let corner_base = bases[0].1;
    for (suffix, fragments) in [
        (
            ",\"pssAutoPeriod\":1e-9,\"pssAutoTimeStep\":1e-9",
            vec![
                "'pssAutoPeriod'",
                "'pssAutoTimeStep'",
                "below the minimum 2",
                "period=",
                "timeStep=",
            ],
        ),
        (
            ",\"pssAutoPeriod\":1.6e-9,\"pssAutoTimeStep\":1e-9",
            vec![
                "'pssAutoPeriod'",
                "'pssAutoTimeStep'",
                "below the minimum 2",
            ],
        ),
        (
            ",\"pssAutoPeriod\":1,\"pssAutoTimeStep\":1e-12",
            vec![
                "'pssAutoPeriod'",
                "'pssAutoTimeStep'",
                "exceeds the maximum 4294967295",
            ],
        ),
    ] {
        id += 1;
        requests.push(tool_call(
            id,
            "experiment.corners",
            &format!("{corner_base}{suffix}}}"),
        ));
        expectations.push((-32602, fragments));
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragments)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
    }
}

#[test]
fn saved_autonomous_run_equals_direct_and_refusals_name_the_pair() {
    let root = ring_project("saved");
    let estimated = ring_crossing_estimate(&root);
    // 100 steps per period keeps this many-run test fast.
    let time_step = estimated / 100.0;
    let auto_pair = format!("\"pssAutoPeriod\":{estimated:e},\"pssAutoTimeStep\":{time_step:e}");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
         \"measure\":\"n1\",{auto_pair},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"auto-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                     \"measure\":\"n1\",{auto_pair},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"auto-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved autonomous run differs from the direct autonomous call"
    );
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pss-auto");

    // Both pairs together and an unpaired autonomous period are
    // refused by name -- at save when the store validator knows the
    // pair (-32602), otherwise at run (store open / synthesis,
    // -32001). Accept either refusal point, as for the driven pair.
    let both_spec = format!(
        "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"ring\",\"param\":\"cload\",\
         \"values\":[\"10p\"],\"measure\":\"n1\",{auto_pair},\
         \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
    );
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.save",
            &format!("{{\"name\":\"auto-both\",\"spec\":{both_spec}}}"),
        )],
    );
    let save_response = &responses[0];
    if save_response.get("error").is_some() {
        let code = error_code(save_response);
        assert!(code == -32602 || code == -32001, "{save_response:?}");
        assert!(
            error_message(save_response).contains("pssAutoPeriod")
                || error_message(save_response).contains("mutually exclusive"),
            "{}",
            error_message(save_response)
        );
    } else {
        let responses = serve(
            &server,
            &[tool_call(5, "experiment.run", "{\"name\":\"auto-both\"}")],
        );
        let code = error_code(&responses[0]);
        assert!(code == -32001 || code == -32602, "{:?}", responses[0]);
        assert!(
            error_message(&responses[0]).contains("pssAutoPeriod"),
            "{}",
            error_message(&responses[0])
        );
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: an unpaired autonomous period, and both pairs.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("auto-unpaired.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"ring\",\"param\":\"cload\",\
             \"values\":[\"10p\"],\"measure\":\"n1\",\"pssAutoPeriod\":{estimated:e}}}}}"
        ),
    )
    .unwrap();
    std::fs::write(experiments.join("auto-both-handwritten.json"), &both_spec).unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(6, "experiment.run", "{\"name\":\"auto-unpaired\"}"),
            tool_call(7, "experiment.run", "{\"name\":\"auto-both-handwritten\"}"),
        ],
    );
    let code = error_code(&responses[0]);
    assert!(
        code == -32001 || code == -32602,
        "code {code}: {:?}",
        responses[0]
    );
    assert!(
        error_message(&responses[0]).contains("pssAutoTimeStep"),
        "{}",
        error_message(&responses[0])
    );
    let code = error_code(&responses[1]);
    assert!(
        code == -32001 || code == -32602,
        "code {code}: {:?}",
        responses[1]
    );
    let message = error_message(&responses[1]);
    assert!(
        message.contains("pssAutoPeriod") || message.contains("mutually exclusive"),
        "{message}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_the_pss_auto_properties_additively() {
    let root = unique_temp("tools-list");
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
    for name in [
        "experiment.corners",
        "experiment.montecarlo",
        "experiment.optimize",
        "experiment.sensitivity",
        "experiment.yield",
    ] {
        let tool = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("{name} tool"));
        // The run tools append one history line per completed run, so
        // they are not read-only annotations.
        assert_eq!(
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint")),
            Some(&JsonValue::Bool(false)),
            "{name}: {tool:?}"
        );
        let schema = tool.get("inputSchema").expect("inputSchema");
        let properties = schema.get("properties").expect("properties");
        for field in ["pssAutoPeriod", "pssAutoTimeStep"] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some("number"),
                "{name} {field}: {property:?}"
            );
        }
        // The driven properties are still listed beside the new pair.
        for field in ["pssPeriod", "pssTimeStep"] {
            assert!(
                properties.get(field).is_some(),
                "{name} driven {field} property missing"
            );
        }
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(!required.contains(&"pssAutoPeriod"), "{name}: {required:?}");
        assert!(
            !required.contains(&"pssAutoTimeStep"),
            "{name}: {required:?}"
        );
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(
            description.contains("pssAutoPeriod"),
            "{name}: {description}"
        );
        assert!(
            description.contains("pssAutoTimeStep"),
            "{name}: {description}"
        );
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
