//! MCP `simulate` netlist mode with level-1 `.model` cards: the
//! deck-declared `NMOS` card binds by name, its `KF`/`AF` flicker
//! overrides reach the bound MOSFET (persisted output density at
//! 1 Hz separates from the no-KF deck in the analytically predicted
//! direction, and the bound-model fold separates the run ids), and a
//! card colliding with a built-in package model -- or a duplicate
//! card name -- is a named `-32001` invalid-netlist refusal with
//! nothing persisted. Mirrors the CLI netlist level-1 tests and the
//! diode-card precedent in `mcp_simulate_diode.rs`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Saturated common-source deck on a deck-declared level-1 card:
/// `M1` (`nch`, `w=100u l=1u`) biased by `VG` at 1 V against
/// `VTO=0.4 KP=2e-3` (`beta = 0.2`, `Vov = 0.6`, so
/// `Id = 0.5 * beta * Vov^2 = 36 mA`, saturated across the 10-ohm
/// `RD`), output at `out`. The model line is the only difference
/// between the KF and no-KF decks.
fn level1_deck(model_line: &str) -> String {
    format!(
        "level-1 flicker deck\n\
         {model_line}\n\
         .subckt top out 0\n\
         VDD vdd 0 3.3\n\
         VG in 0 1\n\
         RD vdd out 10\n\
         M1 out in 0 0 nch w=100u l=1u\n\
         .ends top\n"
    )
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-simulate-level1-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn level1_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-level1-demo",
        icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
    )
    .unwrap();
    root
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

/// Runs the noise sweep on `deck` (persisted) and returns the run id
/// plus the persisted output density at 1 Hz.
fn noise_density_at_1hz(root: &Path, server: &McpServer, deck: &str, id: u64) -> (String, f64) {
    let arguments = format!(
        "{{\"netlist\":\"{deck}\",\"analysis\":\"noise\",\"startFrequency\":1,\
         \"stopFrequency\":10,\"points\":2,\"outputNode\":\"out\",\
         \"inputSource\":\"VG\",\"persist\":true}}"
    );
    let responses = serve(server, &[tool_call(id, "simulate", &arguments)]);
    let summary = structured(&responses[0]);
    let run_id = summary
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("run id")
        .to_string();
    let stored = icstudio_results::ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .expect("persisted noise manifest");
    let density = stored
        .signals()
        .get("outputDensity")
        .expect("persisted outputDensity signal");
    assert_eq!(density.axis, [1.0, 10.0]);
    (run_id, density.values[0])
}

/// The deck-declared `KF=4e-25 AF=2` card reaches the bound MOSFET:
/// at 1 Hz flicker dominates the white terms, and the flicker
/// numerator `KF * |Id|^AF` is `4e-25 * 0.036^2` on the KF deck
/// versus the global-default `1e-25 * 0.036` on the no-KF deck (card
/// fields absent stay `None` and fall back to the globals), a ratio
/// of `4 * 0.036 = 0.144` -- so the KF deck's density must land well
/// below the no-KF deck's, and the bound-model/flicker-card folds
/// must separate the run ids.
#[test]
fn netlist_simulate_level1_model_flicker_density_and_run_id_differ_from_no_kf_deck() {
    let root = level1_project();
    std::fs::write(
        root.join("level1_kf.spice"),
        level1_deck(".model nch NMOS (VTO=0.4 KP=2e-3 KF=4e-25 AF=2)"),
    )
    .unwrap();
    std::fs::write(
        root.join("level1_plain.spice"),
        level1_deck(".model nch NMOS (VTO=0.4 KP=2e-3)"),
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let (kf_run, kf_density) = noise_density_at_1hz(&root, &server, "level1_kf.spice", 1);
    let (plain_run, plain_density) = noise_density_at_1hz(&root, &server, "level1_plain.spice", 2);
    println!(
        "level-1 flicker density at 1 Hz: KF deck={kf_density:e} run={kf_run}; \
         no-KF deck={plain_density:e} run={plain_run}; ratio={:e}",
        kf_density / plain_density
    );
    assert!(
        kf_density.is_finite() && plain_density.is_finite() && plain_density > 0.0,
        "densities must be finite positives: KF {kf_density:e}, plain {plain_density:e}"
    );
    assert!(
        kf_density < 0.5 * plain_density,
        "KF deck density {kf_density:e} must sit well below the no-KF deck \
         {plain_density:e} (predicted flicker ratio ~0.144 at Id = 36 mA)"
    );
    assert!(
        kf_density > 0.01 * plain_density,
        "KF deck density {kf_density:e} must stay in the predicted band \
         above 1% of the no-KF deck {plain_density:e}"
    );
    assert_ne!(
        kf_run, plain_run,
        "the KF/AF-only card difference must fold into the run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// A level-1 card colliding with a built-in package model and a
/// duplicate card name are named `-32001` invalid-netlist refusals
/// (the diode collision/duplicate wordings with the level-1 family
/// name) before any simulation, with nothing persisted.
#[test]
fn netlist_simulate_level1_model_collision_and_duplicate_are_named_and_persist_nothing() {
    let root = level1_project();
    std::fs::write(
        root.join("level1_collision.spice"),
        level1_deck(".model nmos NMOS (VTO=0.4 KP=2e-3)"),
    )
    .unwrap();
    std::fs::write(
        root.join("level1_duplicate.spice"),
        "duplicate card\n\
         .model nch NMOS (VTO=0.4 KP=2e-3)\n\
         .model nch NMOS (VTO=0.5 KP=2e-3)\n\
         .subckt top out 0\n\
         VDD vdd 0 3.3\n\
         VG in 0 1\n\
         RD vdd out 10\n\
         M1 out in 0 0 nch w=100u l=1u\n\
         .ends top\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases = [
        (
            "{\"netlist\":\"level1_collision.spice\",\"analysis\":\"op\",\"persist\":true}",
            "invalid netlist 'level1_collision.spice': level-1 model 'nmos' collides \
             with an existing model in model package 'open_demo_level1'",
        ),
        (
            "{\"netlist\":\"level1_duplicate.spice\",\"analysis\":\"op\",\"persist\":true}",
            "invalid netlist 'level1_duplicate.spice': duplicate level-1 model 'nch'",
        ),
    ];
    for (index, (arguments, expected)) in cases.iter().enumerate() {
        let responses = serve(
            &server,
            &[tool_call(index as u64 + 1, "simulate", arguments)],
        );
        assert_eq!(error_code(&responses[0]), -32001, "{arguments}");
        assert!(
            error_message(&responses[0]).contains(expected),
            "{}",
            error_message(&responses[0])
        );
        assert!(
            !root.join(".icstudio/results").exists(),
            "failed level-1 run persisted a result set ({arguments})"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
