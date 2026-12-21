//! Guarded agent recipes over MCP: the full `inverter_characterize` run with
//! per-step provenance, the stale-revision guard, unknown recipes and
//! schematics, and the recipe prompt.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_mcp::recipe::RecipeRun;
use icstudio_pdk::qualification::qualification_corpus;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::LayoutStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-recipe-{}-{}",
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

fn request(id: u64, method: &str, params: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}")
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

/// A CMOS inverter: VDD/VIN sources and a PMOS/NMOS pair driving `out`.
fn inverter() -> Schematic {
    Schematic::new("inverter")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
}

/// A project holding the inverter at revision 1 and the clean qualification
/// layout (`inverter_clean`).
fn inverter_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "recipe-demo",
        icstudio_project::ObjectId::new(0x1234_5678_9abc_def0, 0x0fed_cba9_8765_4321),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &inverter()).unwrap();
    assert_eq!(saved.revision(), 1);
    let corpus = qualification_corpus();
    let clean = corpus
        .iter()
        .find(|case| case.name == "inverter_clean")
        .expect("the corpus has a clean inverter");
    LayoutStore::save(&root, &clean.layout).unwrap();
    root
}

fn step_names(result: &JsonValue) -> Vec<&str> {
    result
        .get("steps")
        .expect("steps")
        .as_array()
        .expect("steps array")
        .iter()
        .map(|step| {
            step.get("step")
                .and_then(JsonValue::as_str)
                .expect("step name")
        })
        .collect()
}

#[test]
fn inverter_recipe_runs_the_guarded_sequence() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"recipe\":\"inverter_characterize\",\"schematic\":\"inverter\",\
\"layout\":\"inverter_clean\"}";
    let responses = serve(&server, &[tool_call(9, "agent.recipe", arguments)]);
    let result = structured(&responses[0]);

    // The guarded sequence completed.
    assert_eq!(
        result.get("recipe").and_then(JsonValue::as_str),
        Some("inverter_characterize")
    );
    assert_eq!(result.get("ok"), Some(&JsonValue::Bool(true)));

    // Exact step order.
    assert_eq!(
        step_names(result),
        ["inspect", "dry_run", "commit", "simulate", "drc"]
    );

    // The revision advanced exactly once: 1 -> 2, never again.
    assert_eq!(
        result.get("finalRevision").and_then(JsonValue::as_i64),
        Some(2)
    );
    let steps = result.get("steps").unwrap().as_array().unwrap();
    let revisions: Vec<Option<i64>> = steps
        .iter()
        .map(|step| step.get("revision").and_then(JsonValue::as_i64))
        .collect();
    assert_eq!(revisions, [Some(1), Some(1), Some(2), Some(2), Some(2)]);

    // A simulation run id and a DRC run id are present.
    let simulate = &steps[3];
    let run = simulate
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("simulation run id");
    assert!(run.starts_with("inverter-op-"), "{run}");
    let drc = &steps[4];
    assert_eq!(drc.get("violations").and_then(JsonValue::as_i64), Some(0));
    let drc_run = drc
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("DRC run id");
    assert!(drc_run.starts_with("inverter_clean-drc-"), "{drc_run}");

    // Provenance entries carry the nested request ids of this call.
    let request_ids: Vec<&str> = steps
        .iter()
        .map(|step| {
            step.get("requestId")
                .and_then(JsonValue::as_str)
                .expect("request id")
        })
        .collect();
    assert_eq!(request_ids, ["9.1", "9.2", "9.3", "9.4", "9.5"]);

    // The single mutation is on disk: revision 2 and the patched parameter.
    let stored = SchematicStore::open(&root, "inverter").unwrap();
    assert_eq!(stored.revision(), 2);
    assert_eq!(
        stored.instances()["MN"]
            .parameters()
            .get("w")
            .map(String::as_str),
        Some("2u")
    );
    // Both persisted artifacts exist.
    assert!(root.join(".icstudio/results").join(run).is_dir());
    assert!(
        root.join(".icstudio/drc")
            .join(drc_run)
            .join("report.json")
            .is_file()
    );
}

#[test]
fn stale_revision_aborts_before_the_commit_writes() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let mut run = RecipeRun::new("9", "inverter_characterize", "inverter", None).unwrap();
    assert!(run.advance(&server), "inspect");
    assert!(run.advance(&server), "dry run");

    // External writer bumps the stored schematic from revision 1 to 2.
    SchematicStore::save(&root, 1, &inverter().with_port("external").unwrap()).unwrap();
    assert_eq!(
        SchematicStore::open(&root, "inverter").unwrap().revision(),
        2
    );

    // The commit's expected revision is now stale: the guard aborts.
    assert!(!run.advance(&server), "commit must fail");
    assert!(!run.advance(&server), "the recipe is finished");

    let result = parse(&run.to_json()).unwrap();
    assert_eq!(result.get("ok"), Some(&JsonValue::Bool(false)));
    assert_eq!(
        result.get("finalRevision").and_then(JsonValue::as_i64),
        Some(2)
    );
    // Provenance stops at the failed commit.
    assert_eq!(step_names(&result), ["inspect", "dry_run", "commit"]);
    let steps = result.get("steps").unwrap().as_array().unwrap();
    let failed = &steps[2];
    assert!(
        failed
            .get("error")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .contains("revision conflict: expected 1, current 2"),
        "{:?}",
        failed.get("error").unwrap()
    );

    // No overwrite: the external revision survives and the recipe patch was
    // never applied.
    let stored = SchematicStore::open(&root, "inverter").unwrap();
    assert_eq!(stored.revision(), 2);
    assert!(stored.ports().contains(&"external".to_string()));
    assert_eq!(stored.instances()["MN"].parameters().get("w"), None);
}

#[test]
fn unknown_recipe_is_rejected() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "agent.recipe",
            "{\"recipe\":\"nope\",\"schematic\":\"inverter\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("unknown recipe 'nope'"));
}

#[test]
fn unknown_schematic_is_rejected() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "agent.recipe",
            "{\"recipe\":\"inverter_characterize\",\"schematic\":\"missing\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing"));
}

#[test]
fn inverter_recipe_prompt_is_listed_and_describes_the_guard() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[
            request(3, "prompts/list", "{}"),
            request(4, "prompts/get", "{\"name\":\"icstudio.recipe.inverter\"}"),
        ],
    );
    let prompts = responses[0]
        .get("result")
        .unwrap()
        .get("prompts")
        .unwrap()
        .as_array()
        .unwrap();
    let names: Vec<&str> = prompts
        .iter()
        .filter_map(|prompt| prompt.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        names,
        [
            "icstudio.m0.status",
            "icstudio.project.review",
            "icstudio.recipe.inverter"
        ]
    );
    let text = responses[1]
        .get("result")
        .unwrap()
        .get("messages")
        .unwrap()
        .as_array()
        .unwrap()[0]
        .get("content")
        .unwrap()
        .get("text")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(text.contains("agent.recipe"), "{text}");
    assert!(text.contains("dry-runs"), "{text}");
    assert!(text.contains("revision"), "{text}");
}
