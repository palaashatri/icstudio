//! Replays the recorded JSON-RPC transcript and compares every response line
//! with the M1 gateway. The scoped architecture claim and the `initialize`
//! instructions are deliberate differences (normalized below), exactly as in
//! the M1 conformance suite. The M2 write surface
//! appends tool definitions to `tools/list` and result resources to
//! `resources/list`; those responses are compared as the recorded prefix plus
//! a validated, documented extension.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use icstudio_mcp::{CLAIM, INSTRUCTIONS, McpServer};
use icstudio_platform::json::escape;

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("oracle")
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(oracle_root().join(relative)).expect("read oracle fixture")
}

fn unique_temp(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("icstudio-mcp-oracle-{label}-{nanos}"));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn copy_tree(source: &Path, target: &Path) {
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&destination).unwrap();
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), &destination).unwrap();
        }
    }
}

fn project_copy(snapshot: &str, target: &Path) -> PathBuf {
    let state = target.join(".icstudio");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::copy(oracle_root().join(snapshot), state.join("project.icst")).unwrap();
    target.to_path_buf()
}

/// The architecture claim recorded in the M1 transcript.
const RECORDED_CLAIM: &str =
    "Java 25 Swing migration in progress; Rust M1 retained as conformance oracle";

/// The `initialize` instructions recorded in the M1 transcript.
const RECORDED_INSTRUCTIONS: &str =
    "M1 read-only project gateway. Project mutations and solver execution are not exposed.";

/// The recorded `tools/list` response the M2 surface deliberately extends.
const RECORDED_TOOLS_LIST_PREFIX: &str = "{\"jsonrpc\":\"2.0\",\"id\":13,";

/// The recorded `resources/list` response the M2 surface deliberately extends.
const RECORDED_RESOURCES_LIST_PREFIX: &str = "{\"jsonrpc\":\"2.0\",\"id\":6,";

/// The recorded `prompts/list` response the M4 recipe prompt extends.
const RECORDED_PROMPTS_LIST_PREFIX: &str = "{\"jsonrpc\":\"2.0\",\"id\":18,";

/// Compares the recorded M1 `tools/list` response as a byte-exact prefix.
///
/// The deliberate M2/M4/M5/M6 extension is the appended tool definitions
/// (`schematic.create`, `schematic.inspect`, `schematic.patch`, `simulate`, `drc.run`, `lvs.run`,
/// `pex.run`, `layout.create`, `layout.inspect`, `layout.patch`, `agent.recipe`, `rf.sparams`,
/// `fastspice.report`, `digital.simulate`, `em.extract`, `branch.create`,
/// `branch.list`, `branch.compare`, `review.package`, `job.status`,
/// `job.cancel`, `thermal.solve`, `emir.solve`, `reliability.solve`,
/// `photonics.solve`, `pex.field`, `em3d.solve`, `waveform.import_vcd`,
/// `waveform.import_fst`, `waveform.export_vcd`, `waveform.export_fst`,
/// `waveform.export`, `waveform.stats`,
/// `layout.export`, `layout.import`, `layout.route`,
/// `layout.attachTechnology`, `layout.detachTechnology`,
/// `schematic.import`, `schematic.export`, `symbol.generate`, `lef.inspect`, `lef.emit`,
/// `lef.technology`, `technology.list`, `technology.show`,
/// `technology.import`, `technology.export`, `technology.update`,
/// `technology.attached`, `technology.attach`, `technology.detach`,
/// `pdk.importSymbols`,
/// `experiment.corners`, `experiment.montecarlo`, `experiment.optimize`,
/// `experiment.sensitivity`, `experiment.yield`, `experiment.list`,
/// `experiment.show`, `experiment.save`, `experiment.delete`,
/// `experiment.run`, `experiment.history`, `experiment.check`,
/// `project.copyLibrary`, `project.renameLibrary`, `project.deleteLibrary`,
/// `project.copyCell`, `project.renameCell`, `project.deleteCell`,
/// `project.copyView`, `project.renameView`, `project.deleteView`,
/// `library.attachTechnology`, `library.detachTechnology`,
/// `library.attachedTechnology`).
/// They are validated as JSON
/// here; nothing else in the recorded response may change.
fn assert_m2_tools_extension(recorded: &str, actual: &str) {
    let prefix = recorded
        .strip_suffix("]}}")
        .expect("recorded tools/list result ends with the tools array");
    assert!(
        actual.starts_with(prefix),
        "recorded M1 tool definitions must stay byte-identical"
    );
    let extension = actual[prefix.len()..]
        .strip_prefix(',')
        .and_then(|rest| rest.strip_suffix("]}}"))
        .expect("M2 tools are appended before the closing tools array");
    let parsed = icstudio_platform::json::parse(&format!("[{extension}]"))
        .expect("appended M2 tool definitions are valid JSON");
    let names: Vec<&str> = parsed
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool.get("name"))
        .filter_map(|name| name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "schematic.create",
            "schematic.inspect",
            "schematic.patch",
            "simulate",
            "drc.run",
            "lvs.run",
            "pex.run",
            "layout.create",
            "layout.inspect",
            "layout.patch",
            "agent.recipe",
            "rf.sparams",
            "fastspice.report",
            "digital.simulate",
            "em.extract",
            "branch.create",
            "branch.list",
            "branch.compare",
            "review.package",
            "job.status",
            "job.cancel",
            "thermal.solve",
            "emir.solve",
            "reliability.solve",
            "photonics.solve",
            "pex.field",
            "em3d.solve",
            "tapeout.package",
            "tapeout.verify",
            "waveform.import_vcd",
            "waveform.import_fst",
            "waveform.export_vcd",
            "waveform.export_fst",
            "waveform.export",
            "waveform.stats",
            "layout.export",
            "layout.import",
            "layout.route",
            "layout.attachTechnology",
            "layout.detachTechnology",
            "schematic.import",
            "schematic.export",
            "symbol.generate",
            "lef.inspect",
            "lef.emit",
            "lef.technology",
            "technology.list",
            "technology.show",
            "technology.import",
            "technology.export",
            "technology.update",
            "technology.attached",
            "technology.attach",
            "technology.detach",
            "technology.canonicalize",
            "pdk.importSymbols",
            "experiment.corners",
            "experiment.montecarlo",
            "experiment.optimize",
            "experiment.sensitivity",
            "experiment.yield",
            "experiment.list",
            "experiment.show",
            "experiment.save",
            "experiment.delete",
            "experiment.run",
            "experiment.history",
            "experiment.check",
            "project.copyLibrary",
            "project.renameLibrary",
            "project.deleteLibrary",
            "project.copyCell",
            "project.renameCell",
            "project.deleteCell",
            "project.copyView",
            "project.renameView",
            "project.deleteView",
            "library.attachTechnology",
            "library.detachTechnology",
            "library.attachedTechnology"
        ]
    );
}

/// Compares the recorded M1 `resources/list` response as a byte-exact prefix.
///
/// The deliberate M2 extension is the appended `icstudio://results`,
/// `icstudio://drc`, `icstudio://lvs`, and `icstudio://pex` entries plus one
/// `icstudio://result/{runId}`, `icstudio://drc/{runId}`,
/// `icstudio://lvs/{runId}`, or `icstudio://pex/{runId}` entry per persisted
/// run. Every appended entry is validated as JSON here; nothing else in the
/// recorded response may change. The oracle project has no persisted runs, so
/// only the four index entries are appended during replay.
fn assert_m2_resources_extension(recorded: &str, actual: &str) {
    let prefix = recorded
        .strip_suffix("]}}")
        .expect("recorded resources/list result ends with the resources array");
    assert!(
        actual.starts_with(prefix),
        "recorded M1 resources must stay byte-identical"
    );
    let extension = actual[prefix.len()..]
        .strip_prefix(',')
        .and_then(|rest| rest.strip_suffix("]}}"))
        .expect("M2 resources are appended before the closing resources array");
    let parsed = icstudio_platform::json::parse(&format!("[{extension}]"))
        .expect("appended M2 resource entries are valid JSON");
    for entry in parsed.as_array().expect("appended resources array") {
        let uri = entry
            .get("uri")
            .and_then(|uri| uri.as_str())
            .expect("appended resource has a uri");
        assert!(
            uri == "icstudio://results"
                || uri == "icstudio://drc"
                || uri == "icstudio://lvs"
                || uri == "icstudio://pex"
                || uri == "icstudio://branches"
                || uri == "icstudio://jobs"
                || uri.starts_with("icstudio://result/")
                || uri.starts_with("icstudio://drc/")
                || uri.starts_with("icstudio://lvs/")
                || uri.starts_with("icstudio://pex/"),
            "unexpected appended resource '{uri}'"
        );
        assert_eq!(
            entry.get("mimeType").and_then(|mime| mime.as_str()),
            Some("application/json")
        );
    }
}

/// Compares the recorded M1 `prompts/list` response as a byte-exact prefix.
///
/// The deliberate M4 extension is the appended `icstudio.recipe.inverter`
/// prompt. It is validated as JSON here; nothing else in the recorded response
/// may change.
fn assert_prompts_extension(recorded: &str, actual: &str) {
    let prefix = recorded
        .strip_suffix("]}}")
        .expect("recorded prompts/list result ends with the prompts array");
    assert!(
        actual.starts_with(prefix),
        "recorded M1 prompts must stay byte-identical"
    );
    let extension = actual[prefix.len()..]
        .strip_prefix(',')
        .and_then(|rest| rest.strip_suffix("]}}"))
        .expect("M4 prompts are appended before the closing prompts array");
    let parsed = icstudio_platform::json::parse(&format!("[{extension}]"))
        .expect("appended M4 prompt definitions are valid JSON");
    let names: Vec<&str> = parsed
        .as_array()
        .expect("prompts array")
        .iter()
        .filter_map(|prompt| prompt.get("name"))
        .filter_map(|name| name.as_str())
        .collect();
    assert_eq!(names, ["icstudio.recipe.inverter"]);
}

#[test]
fn transcript_matches_the_m1_gateway_line_for_line() {
    let temporary = unique_temp("replay");
    let programme = temporary.join("programme");
    std::fs::create_dir_all(&programme).unwrap();
    copy_tree(&oracle_root().join("evidence/programme"), &programme);
    let active = project_copy("project/expected-final.icst", &temporary.join("active"));

    let server = McpServer::new(programme, Some(active));
    let requests = read("mcp/requests.jsonl");
    let mut responses: Vec<u8> = Vec::new();
    server
        .serve(&mut Cursor::new(requests.into_bytes()), &mut responses)
        .unwrap();

    let actual = String::from_utf8(responses).unwrap();
    let actual: Vec<&str> = actual.lines().collect();
    let expected_text = read("mcp/responses.jsonl");
    let expected: Vec<&str> = expected_text.lines().collect();

    assert_eq!(expected.len(), actual.len(), "response count");
    for (index, (expected, actual)) in expected.iter().zip(actual.iter()).enumerate() {
        if expected.starts_with(RECORDED_TOOLS_LIST_PREFIX) {
            assert_m2_tools_extension(expected, actual);
            continue;
        }
        if expected.starts_with(RECORDED_RESOURCES_LIST_PREFIX) {
            assert_m2_resources_extension(expected, actual);
            continue;
        }
        if expected.starts_with(RECORDED_PROMPTS_LIST_PREFIX) {
            assert_prompts_extension(expected, actual);
            continue;
        }
        let normalized = actual
            .replace(&escape(CLAIM), &escape(RECORDED_CLAIM))
            .replace(&escape(INSTRUCTIONS), &escape(RECORDED_INSTRUCTIONS));
        assert_eq!(*expected, normalized, "response {index}");
    }
    let _ = std::fs::remove_dir_all(temporary);
}
