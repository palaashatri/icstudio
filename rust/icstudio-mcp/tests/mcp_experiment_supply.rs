//! MCP experiment supply pair on the non-corners arms:
//! `experiment.montecarlo|optimize|sensitivity|yield` accept the paired
//! optional `supplySource`/`supplyVolts` override (corners already does):
//! absent is byte-identical legacy, a present pair overrides the named
//! voltage source in every evaluation and persisted re-run, exactly one
//! present (or a wrong-typed/non-finite value) is `-32602` naming the
//! argument or its missing partner before the `-32003` active-project
//! check, and an unknown source surfaces the spice named error in the
//! arm's own failure shape with nothing persisted.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::ExperimentHistoryVariation;
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-supply-{}-{}",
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

fn serve_raw(server: &McpServer, requests: &[String]) -> String {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output).unwrap()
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

/// A divider whose rail is the named voltage source `VDD` at 1.8 V:
/// R1/R2 (both `rval`/`r2val` at `1k`) divide `vdd` onto `out`, so at
/// nominal values `out` is analytically half the `VDD` value --
/// 0.9 V absent any override, 0.45 V under a 0.9 V supply override,
/// and 0 V under an explicit 0.0 V override (the corners fixture).
fn supply_divider() -> Schematic {
    Schematic::new("supplydivider")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["vdd", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

fn supply_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "supply-divider-demo",
        icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &supply_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn persisted_ids(body: &JsonValue) -> Vec<Option<String>> {
    body.get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")
        .iter()
        .map(|entry| entry.as_str().map(str::to_string))
        .collect()
}

fn stored_out(root: &Path, run_id: &str) -> f64 {
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .expect("persisted run opens");
    let signal = stored.signals().get("out").expect("out signal");
    signal.values[0]
}

const SUPPLY_PAIR: &str = "\"supplySource\":\"VDD\",\"supplyVolts\":0.9";

#[test]
fn montecarlo_supply_pair_overrides_and_absent_is_legacy() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // A constant normal draw (1000 ohms) against the fixed 1k r2val:
    // out = supply * 1000 / (1000 + 1000) = supply / 2, analytically.
    let run = |suffix: &str| {
        format!(
            "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
             \"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.montecarlo", &run("")),
            tool_call(
                2,
                "experiment.montecarlo",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":0.9"),
            ),
            tool_call(
                3,
                "experiment.montecarlo",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":0.0"),
            ),
            tool_call(
                4,
                "experiment.montecarlo",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":-1.8"),
            ),
        ],
    );
    let expected = [0.9, 0.45, 0.0, -0.9];
    let mut all_ids: Vec<String> = Vec::new();
    for (response, expected_value) in responses.iter().zip(expected) {
        let body = structured(response);
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
        assert!(body.get("supplySource").is_none(), "{body:?}");
        let samples = body
            .get("samples")
            .and_then(JsonValue::as_array)
            .expect("samples array");
        assert_eq!(samples.len(), 3);
        for sample in samples {
            let value = sample
                .get("value")
                .and_then(JsonValue::as_f64)
                .expect("sample value");
            assert!(
                (value - expected_value).abs() < 1e-6,
                "sample {value} vs analytic {expected_value}"
            );
        }
        let mean = body
            .get("summary")
            .and_then(|summary| summary.get("mean"))
            .and_then(JsonValue::as_f64)
            .expect("summary mean");
        assert!((mean - expected_value).abs() < 1e-6, "mean {mean}");
        for id in persisted_ids(body) {
            all_ids.push(id.expect("persisted run id"));
        }
    }
    // Every supply configuration folds into run identity; the distinct
    // draws within one run share ids, the four runs do not.
    let mut distinct = all_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 4, "run ids: {all_ids:?}");
    // The persisted 0.9 V override run stores the overridden measurement.
    let ids = persisted_ids(structured(&responses[1]));
    assert!((stored_out(&root, ids[0].as_deref().unwrap()) - 0.45).abs() < 1e-6);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_supply_pair_overrides_and_absent_is_legacy() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // Constant 1000-ohm draw: out = supply / 2. The spec [0.4, 0.5]
    // passes only under the 0.9 V override (out 0.45); the legacy
    // 1.8 V rail (0.9) and an explicit 0.0 V override (0.0) both fail it.
    let run = |suffix: &str| {
        format!(
            "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
             \"spec\":{{\"low\":0.4,\"high\":0.5}},\"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.yield", &run("")),
            tool_call(2, "experiment.yield", &run(&format!(",{SUPPLY_PAIR}"))),
            tool_call(
                3,
                "experiment.yield",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":0.0"),
            ),
        ],
    );
    let expected_passing = [0_i64, 3, 0];
    let mut run_ids = Vec::new();
    for (response, passing) in responses.iter().zip(expected_passing) {
        let body = structured(response);
        assert_eq!(
            body.get("passing").and_then(JsonValue::as_i64),
            Some(passing),
            "{body:?}"
        );
        assert_eq!(
            body.get("failedMeasures").and_then(JsonValue::as_i64),
            Some(0)
        );
        let yield_fraction = body
            .get("yield")
            .and_then(JsonValue::as_f64)
            .expect("yield");
        assert!(
            (yield_fraction - passing as f64 / 3.0).abs() < 1e-12,
            "yield {yield_fraction}"
        );
        run_ids.push(persisted_ids(body)[0].clone().expect("persisted run id"));
    }
    let mut distinct = run_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "run ids: {run_ids:?}");
    assert!((stored_out(&root, &run_ids[1]) - 0.45).abs() < 1e-6);
    assert!((stored_out(&root, &run_ids[2]) - 0.0).abs() < 1e-6);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_supply_pair_shifts_the_optimum_and_absent_is_legacy() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // out(rval) = supply * 1000 / (rval + 1000); target 0.3.
    // Absent (1.8 V rail): optimum rval = 5000 lies above the 3000 bound,
    // so the best is the boundary 3000 with objective (0.45 - 0.3)^2, and
    // the start (1000) objective is (0.9 - 0.3)^2 = 0.36.
    // Under a 0.9 V override: optimum rval = 2000 exactly (objective 0),
    // start objective (0.45 - 0.3)^2 = 0.0225.
    let run = |suffix: &str| {
        format!(
            "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"target\":0.3,\
             \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
             \"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.optimize", &run("")),
            tool_call(2, "experiment.optimize", &run(&format!(",{SUPPLY_PAIR}"))),
            tool_call(
                3,
                "experiment.optimize",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":0.0"),
            ),
        ],
    );
    let absent = structured(&responses[0]);
    let best_absent = absent
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (best_absent - 3000.0).abs() < 1.0,
        "absent best at the bound: {best_absent}"
    );
    let objective_absent = absent
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("absent objective");
    assert!(
        (objective_absent - 0.0225).abs() < 1e-6,
        "absent objective {objective_absent}"
    );
    let history_absent = absent
        .get("history")
        .and_then(JsonValue::as_array)
        .expect("history");
    assert!(
        (history_absent[0].as_f64().unwrap() - 0.36).abs() < 1e-9,
        "absent start objective {:?}",
        history_absent[0]
    );

    let supplied = structured(&responses[1]);
    let best_supplied = supplied
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (best_supplied - 2000.0).abs() < 0.01,
        "supply optimum is the analytic 2000: {best_supplied}"
    );
    let objective_supplied = supplied
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("supply objective");
    assert!(
        (0.0..=1e-9).contains(&objective_supplied),
        "supply objective {objective_supplied}"
    );
    let history_supplied = supplied
        .get("history")
        .and_then(JsonValue::as_array)
        .expect("history");
    assert!(
        (history_supplied[0].as_f64().unwrap() - 0.0225).abs() < 1e-9,
        "supply start objective {:?}",
        history_supplied[0]
    );

    // Explicit 0.0 is a distinct run identity, and the persisted supply
    // re-run stores the overridden operating point (out = 0.3 at rval 2000).
    let mut ids = Vec::new();
    for response in &responses {
        ids.push(
            structured(response)
                .get("persistedRun")
                .and_then(JsonValue::as_str)
                .expect("persistedRun id")
                .to_string(),
        );
    }
    let mut distinct = ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "run ids: {ids:?}");
    assert!((stored_out(&root, &ids[1]) - 0.3).abs() < 1e-6);
    assert!((stored_out(&root, &ids[2]) - 0.0).abs() < 1e-6);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_supply_pair_shifts_nominal_and_gradient() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // out = supply * r2 / (rval + r2) at 1000/1000: nominal supply/2,
    // d(out)/d(rval) = -supply * 1000 / 2000^2 = -supply/4000, and the
    // relative sensitivity -0.5 (the supply cancels). Under an explicit
    // 0.0 override the nominal output is 0, so the relative value is
    // non-finite (null + nonFinite) while the gradient is 0.
    let run = |suffix: &str| {
        format!(
            "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
             \"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.sensitivity", &run("")),
            tool_call(
                2,
                "experiment.sensitivity",
                &run(&format!(",{SUPPLY_PAIR}")),
            ),
            tool_call(
                3,
                "experiment.sensitivity",
                &run(",\"supplySource\":\"VDD\",\"supplyVolts\":0.0"),
            ),
        ],
    );
    let mut ids = Vec::new();
    for (response, (expected_nominal, expected_gradient)) in responses[..2]
        .iter()
        .zip([(0.9, -4.5e-4), (0.45, -2.25e-4)])
    {
        let body = structured(response);
        let nominal = body
            .get("nominal")
            .and_then(JsonValue::as_f64)
            .expect("nominal output");
        assert!(
            (nominal - expected_nominal).abs() < 1e-6,
            "nominal {nominal} vs analytic {expected_nominal}"
        );
        let entries = body
            .get("sensitivities")
            .and_then(JsonValue::as_array)
            .expect("sensitivities");
        assert_eq!(entries.len(), 1);
        let gradient = entries[0]
            .get("gradient")
            .and_then(JsonValue::as_f64)
            .expect("gradient");
        assert!(
            (gradient - expected_gradient).abs() < 1e-9,
            "gradient {gradient} vs analytic {expected_gradient}"
        );
        let value = entries[0]
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("relative sensitivity");
        assert!((value + 0.5).abs() < 1e-6, "value {value}");
        assert_eq!(entries[0].get("nonFinite"), Some(&JsonValue::Bool(false)));
        ids.push(
            body.get("persistedRun")
                .and_then(JsonValue::as_str)
                .expect("persistedRun id")
                .to_string(),
        );
    }
    // Explicit 0.0: zero nominal output.
    let zero_body = structured(&responses[2]);
    let zero_nominal = zero_body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("zero nominal");
    assert!(zero_nominal.abs() < 1e-9, "zero nominal {zero_nominal}");
    let zero_entries = zero_body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities");
    assert_eq!(zero_entries[0].get("value"), Some(&JsonValue::Null));
    assert_eq!(
        zero_entries[0].get("nonFinite"),
        Some(&JsonValue::Bool(true))
    );
    ids.push(
        zero_body
            .get("persistedRun")
            .and_then(JsonValue::as_str)
            .expect("persistedRun id")
            .to_string(),
    );
    let mut distinct = ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "run ids: {ids:?}");
    assert!((stored_out(&root, &ids[1]) - 0.45).abs() < 1e-6);
    assert!((stored_out(&root, &ids[2]) - 0.0).abs() < 1e-6);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn supply_pairing_and_types_are_rejected_before_the_active_project_check_on_every_arm() {
    let root = supply_divider_project();
    // No active project: every bad supply argument is still `-32602`
    // naming the argument or its missing partner (before `-32003`),
    // and a valid pair reaches the `-32003` check.
    let unconfigured = McpServer::new(root.clone(), None);
    let bases: Vec<(&str, String)> = vec![
        (
            "experiment.montecarlo",
            "{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]"
                .to_string(),
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"spec\":{\"low\":0,\"high\":1}"
                .to_string(),
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"target\":0.3,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000}]"
                .to_string(),
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"]"
                .to_string(),
        ),
    ];
    let bad_suffixes: Vec<(String, &str)> = vec![
        (",\"supplySource\":\"VDD\"}".to_string(), "supplyVolts"),
        (",\"supplyVolts\":0.9}".to_string(), "supplySource"),
        (
            ",\"supplySource\":42,\"supplyVolts\":0.9}".to_string(),
            "supplySource",
        ),
        (
            ",\"supplySource\":null,\"supplyVolts\":0.9}".to_string(),
            "supplySource",
        ),
        (
            ",\"supplySource\":\"\",\"supplyVolts\":0.9}".to_string(),
            "supplySource",
        ),
        (
            ",\"supplySource\":\"VDD\",\"supplyVolts\":\"0.9\"}".to_string(),
            "supplyVolts",
        ),
        (
            ",\"supplySource\":\"VDD\",\"supplyVolts\":null}".to_string(),
            "supplyVolts",
        ),
        (
            ",\"supplySource\":\"VDD\",\"supplyVolts\":1e999}".to_string(),
            "supplyVolts",
        ),
    ];
    for (tool, base) in &bases {
        let mut requests: Vec<String> = bad_suffixes
            .iter()
            .enumerate()
            .map(|(index, (suffix, _))| {
                tool_call(10 + index as u64, tool, &format!("{base}{suffix}"))
            })
            .collect();
        requests.push(tool_call(
            99,
            tool,
            &format!("{base},\"supplySource\":\"VDD\",\"supplyVolts\":0.9}}"),
        ));
        let responses = serve(&unconfigured, &requests);
        assert_eq!(responses.len(), requests.len());
        for (index, response) in responses[..responses.len() - 1].iter().enumerate() {
            assert_eq!(
                error_code(response),
                -32602,
                "{tool} case {}: {response:?}",
                bad_suffixes[index].0
            );
            let message = error_message(response);
            assert!(
                message.contains(bad_suffixes[index].1),
                "{tool} case {} should name {}: {message}",
                bad_suffixes[index].0,
                bad_suffixes[index].1
            );
        }
        assert!(error_message(&responses[0]).contains("must be given together"));
        assert!(error_message(&responses[1]).contains("must be given together"));
        assert_eq!(
            error_code(&responses[responses.len() - 1]),
            -32003,
            "{tool} valid pair reaches the active-project check"
        );
    }
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn supply_unknown_source_surfaces_named_errors_and_persists_nothing_on_every_arm() {
    let unknown = "\"supplySource\":\"NOPE\",\"supplyVolts\":0.9";

    // Monte Carlo: every sample fails in its own slot, nothing stored.
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.montecarlo",
                &format!(
                    "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                     \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
                     \"persist\":true,{unknown}}}"
                ),
            )],
        );
        let body = structured(&responses[0]);
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(2));
        assert_eq!(body.get("summary"), Some(&JsonValue::Null));
        for sample in body
            .get("samples")
            .and_then(JsonValue::as_array)
            .expect("samples")
        {
            let error = sample.get("error").and_then(JsonValue::as_str).unwrap();
            assert!(error.contains("unknown voltage source 'NOPE'"), "{error}");
            assert_eq!(sample.get("value"), Some(&JsonValue::Null));
        }
        assert_eq!(persisted_ids(body), vec![None, None]);
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // Yield: every draw is a failed measure, yield 0, nothing stored.
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.yield",
                &format!(
                    "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                     \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
                     \"spec\":{{\"low\":0,\"high\":1}},\"persist\":true,{unknown}}}"
                ),
            )],
        );
        let body = structured(&responses[0]);
        assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(0));
        assert_eq!(
            body.get("failedMeasures").and_then(JsonValue::as_i64),
            Some(2)
        );
        assert_eq!(body.get("yield").and_then(JsonValue::as_f64), Some(0.0));
        assert_eq!(persisted_ids(body), vec![None, None]);
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // Optimize: the objective errors before any accepted value, so the
    // structured result reports a null objective and stores nothing.
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"target\":0.3,\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     \"persist\":true,{unknown}}}"
                ),
            )],
        );
        let body = structured(&responses[0]);
        assert_eq!(body.get("objective"), Some(&JsonValue::Null), "{body:?}");
        assert_eq!(body.get("converged"), Some(&JsonValue::Bool(false)));
        assert_eq!(body.get("persistedRun"), Some(&JsonValue::Null));
        assert!(body.get("persistError").is_none(), "{body:?}");
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // Sensitivity: the nominal evaluation fails the whole call named,
    // surfacing the spice refusal; nothing is persisted.
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                     \"persist\":true,{unknown}}}"
                ),
            )],
        );
        assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
        let message = error_message(&responses[0]);
        assert!(message.contains("nominal evaluation failed"), "{message}");
        assert!(
            message.contains("unknown voltage source 'NOPE'"),
            "{message}"
        );
        assert!(!root.join(".icstudio/results").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn saved_supply_pair_persist_run_equals_the_direct_call_spot_checked_on_two_arms() {
    // Monte Carlo (saved).
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let variations = "[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":0}}]";
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.save",
                &format!(
                    "{{\"name\":\"mc-supply\",\"spec\":{{\"kind\":\"montecarlo\",\"spec\":\
                     {{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                     \"variations\":{variations},\"supplySource\":\"VDD\",\"supplyVolts\":0.9,\
                     \"persist\":true}}}}}}"
                ),
            )],
        );
        assert!(responses[0].get("result").is_some(), "{responses:?}");
        let responses = serve(
            &server,
            &[
                tool_call(2, "experiment.run", "{\"name\":\"mc-supply\"}"),
                tool_call(
                    3,
                    "experiment.montecarlo",
                    &format!(
                        "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                         \"variations\":{variations},\"persist\":true,{SUPPLY_PAIR}}}"
                    ),
                ),
            ],
        );
        assert_eq!(structured(&responses[0]), structured(&responses[1]));
        let samples = structured(&responses[0])
            .get("samples")
            .and_then(JsonValue::as_array)
            .expect("samples");
        for sample in samples {
            let value = sample.get("value").and_then(JsonValue::as_f64).unwrap();
            assert!((value - 0.45).abs() < 1e-6, "saved montecarlo {value}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // Sensitivity (saved).
    {
        let root = supply_divider_project();
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                1,
                "experiment.save",
                "{\"name\":\"sens-supply\",\"spec\":{\"kind\":\"sensitivity\",\"spec\":\
                 {\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                 \"supplySource\":\"VDD\",\"supplyVolts\":0.9,\"persist\":true}}}",
            )],
        );
        assert!(responses[0].get("result").is_some(), "{responses:?}");
        let responses = serve(
            &server,
            &[
                tool_call(2, "experiment.run", "{\"name\":\"sens-supply\"}"),
                tool_call(
                    3,
                    "experiment.sensitivity",
                    &format!(
                        "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                         \"persist\":true,{SUPPLY_PAIR}}}"
                    ),
                ),
            ],
        );
        assert_eq!(structured(&responses[0]), structured(&responses[1]));
        let nominal = structured(&responses[0])
            .get("nominal")
            .and_then(JsonValue::as_f64)
            .unwrap();
        assert!((nominal - 0.45).abs() < 1e-6, "saved sensitivity {nominal}");
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn saved_unpaired_supply_names_the_missing_partner_whichever_layer_refuses_it() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // At save: the shared validator (or, for a spec reaching synthesis
    // unvalidated, the synthesis) refuses naming the missing partner.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"mc-unpaired\",\"spec\":{\"kind\":\"montecarlo\",\"spec\":\
             {\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"supplySource\":\"VDD\"}}}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    assert!(error_message(&responses[0]).contains("supplyVolts"));
    assert!(error_message(&responses[0]).contains("must be given together"));

    // A hand-written stored file that reaches run time unvalidated is
    // refused at store open or synthesis, still naming the partner,
    // with nothing persisted either way.
    let dir = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("sens-unpaired.json"),
        "{\"kind\":\"sensitivity\",\"spec\":{\"schematic\":\"supplydivider\",\
         \"measure\":\"out\",\"parameters\":[\"rval\"],\"supplyVolts\":0.9}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.run",
            "{\"name\":\"sens-unpaired\"}",
        )],
    );
    let code = error_code(&responses[0]);
    assert!(
        code == -32001 || code == -32602,
        "code {code}: {responses:?}"
    );
    assert!(
        error_message(&responses[0]).contains("supplySource"),
        "{}",
        error_message(&responses[0])
    );
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn supply_pair_history_descriptor_appends_last_after_model_package_on_every_arm() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let with_temp_model_supply =
        format!("\"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\",{SUPPLY_PAIR}");
    let tail = format!(
        ",\"temperatureCelsius\":{},\"modelPackage\":\"open_demo_bsim4\",\
         \"supplySource\":\"VDD\",\"supplyVolts\":{}}}",
        icstudio_project::experiment_history_number(125.0),
        icstudio_project::experiment_history_number(0.9)
    );
    let extend = |legacy: String| {
        // Strip exactly the descriptor's closing brace (a yield legacy
        // descriptor also ends with its nested spec object's brace).
        let mut expected = legacy
            .strip_suffix('}')
            .expect("descriptor brace")
            .to_string();
        expected.push_str(&tail);
        icstudio_project::experiment_history_input_hash(&expected)
    };
    let normal = ExperimentHistoryVariation::Normal {
        parameter: "rval".to_string(),
        mean: 1000.0,
        stddev: 0.0,
    };

    let cases: Vec<(&str, String, String)> = vec![
        (
            "montecarlo",
            format!(
                "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
                 {with_temp_model_supply}}}"
            ),
            extend(icstudio_project::experiment_history_montecarlo_descriptor(
                "supplydivider",
                "out",
                42,
                2,
                std::slice::from_ref(&normal),
            )),
        ),
        (
            "yield",
            format!(
                "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":0}}}}],\
                 \"spec\":{{\"low\":0.4,\"high\":0.5}},{with_temp_model_supply}}}"
            ),
            extend(icstudio_project::experiment_history_yield_descriptor(
                "supplydivider",
                "out",
                42,
                2,
                std::slice::from_ref(&normal),
                0.4,
                0.5,
            )),
        ),
        (
            "optimize",
            format!(
                "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"target\":0.45,\
                 \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                 {with_temp_model_supply}}}"
            ),
            extend(icstudio_project::experiment_history_optimize_descriptor(
                "supplydivider",
                "out",
                0.45,
                &["rval=500:3000:1000".to_string()],
                1000,
                icstudio_experiment::OptimizeOptions::default().tolerance,
            )),
        ),
        (
            "sensitivity",
            format!(
                "{{\"schematic\":\"supplydivider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\
                 {with_temp_model_supply}}}"
            ),
            extend(icstudio_project::experiment_history_sensitivity_descriptor(
                "supplydivider",
                "out",
                &BTreeMap::from([("rval".to_string(), 1000.0)]),
                1.0,
            )),
        ),
    ];

    for (index, (kind, arguments, expected_hash)) in cases.iter().enumerate() {
        let tool = format!("experiment.{kind}");
        let responses = serve(
            &server,
            &[
                tool_call(10 + index as u64 * 2, &tool, arguments),
                tool_call(
                    11 + index as u64 * 2,
                    "experiment.history",
                    &format!("{{\"schematic\":\"supplydivider\",\"kind\":\"{kind}\"}}"),
                ),
            ],
        );
        assert!(
            responses[0].get("result").is_some(),
            "{tool}: {responses:?}"
        );
        let entries = structured(&responses[1])
            .get("entries")
            .and_then(JsonValue::as_array)
            .expect("history entries");
        assert_eq!(entries.len(), 1, "{tool}: {entries:?}");
        assert_eq!(
            entries[0].get("inputHash").and_then(JsonValue::as_str),
            Some(expected_hash.as_str()),
            "{tool} supply-extended descriptor"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tool_list_advertises_the_supply_pair_after_model_package_on_every_arm() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let raw = serve_raw(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let tools = response
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    for kind in ["montecarlo", "optimize", "sensitivity", "yield"] {
        let name = format!("experiment.{kind}");
        let tool = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name.as_str()))
            .unwrap_or_else(|| panic!("{name} tool"));
        let schema = tool.get("inputSchema").expect("inputSchema");
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(
            !required.contains(&"supplySource") && !required.contains(&"supplyVolts"),
            "{name} supply pair must be optional: {required:?}"
        );
        let properties = schema.get("properties").expect("properties");
        assert_eq!(
            properties
                .get("supplySource")
                .and_then(|source| source.get("type"))
                .and_then(JsonValue::as_str),
            Some("string"),
            "{name} supplySource type"
        );
        assert_eq!(
            properties
                .get("supplyVolts")
                .and_then(|volts| volts.get("type"))
                .and_then(JsonValue::as_str),
            Some("number"),
            "{name} supplyVolts type"
        );
        // The run tools append one history line per completed run, so
        // they are not read-only annotations.
        let annotations = tool.get("annotations").expect("annotations");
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
        // Placed after modelPackage (and before persist) in the schema text.
        let needle = format!("\"name\":\"{name}\"");
        let entry_start = raw.find(&needle).expect("tool entry");
        let entry_end = raw[entry_start..]
            .find("\"annotations\"")
            .expect("annotations")
            + entry_start;
        let entry = &raw[entry_start..entry_end];
        let model_package = entry.find("\"modelPackage\"").expect("modelPackage");
        let supply_source = entry.find("\"supplySource\"").expect("supplySource");
        let supply_volts = entry.find("\"supplyVolts\"").expect("supplyVolts");
        let persist = entry.find("\"persist\"").expect("persist");
        assert!(
            model_package < supply_source && supply_source < supply_volts && supply_volts < persist,
            "{name} supply pair must follow modelPackage and precede persist"
        );
    }
    // The experiment.save listing advertises the pair on the four kinds.
    let save_start = raw.find("\"experiment.save\"").expect("save entry");
    let listings_start = raw[save_start..]
        .find("Per-kind arguments:")
        .expect("per-kind listing")
        + save_start;
    let save_entry = &raw[listings_start..];
    for kind in ["montecarlo", "optimize", "sensitivity", "yield"] {
        let listing_start = save_entry.find(kind).expect("kind listing");
        let window = &save_entry[listing_start..listing_start + 260];
        assert!(
            window.contains("supplySource?") && window.contains("supplyVolts?"),
            "experiment.save {kind} listing should carry the pair: {window}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
