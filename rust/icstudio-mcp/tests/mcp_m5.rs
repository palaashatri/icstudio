//! M5 MCP collaboration surface: branches, review packages, and job
//! monitoring, including the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_mcp::jobs::{JobRegistry, JobState};
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ObjectId, Project, ProjectBranch, ProjectStore, Revision};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

const ID: ObjectId = ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-m5-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// An active project at revision zero with one library.
fn project_root() -> PathBuf {
    let root = unique_temp();
    let mut store = ProjectStore::create(&root, "demo", ID).unwrap();
    let project = Project::restore(ID, "demo", Revision(0), BTreeMap::new())
        .unwrap()
        .with_library_added("analog")
        .unwrap();
    store.save(project).unwrap();
    root
}

/// Advances the main project to revision one by adding `digital`.
fn advance(root: &Path) {
    let mut store = ProjectStore::open(root).unwrap();
    let next = store
        .project()
        .clone()
        .with_library_added("digital")
        .unwrap()
        .with_revision(Revision(1));
    store.save(next).unwrap();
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

#[test]
fn branch_tools_create_list_compare_and_resource() {
    let root = project_root();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(1, "branch.create", "{\"name\":\"before\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("name").and_then(JsonValue::as_str),
        Some("before")
    );
    assert_eq!(summary.get("revision").and_then(JsonValue::as_i64), Some(0));

    advance(&root);

    let responses = serve(
        &server,
        &[
            tool_call(2, "branch.create", "{\"name\":\"after\"}"),
            tool_call(3, "branch.list", "{}"),
            tool_call(4, "branch.compare", "{\"a\":\"before\",\"b\":\"after\"}"),
            resources_list(5),
            resource_read(6, "icstudio://branches"),
        ],
    );
    let created = structured(&responses[0]);
    assert_eq!(created.get("revision").and_then(JsonValue::as_i64), Some(1));

    let list = structured(&responses[1]);
    let branches = list.get("branches").unwrap().as_array().unwrap();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].get("name").unwrap().as_str(), Some("after"));
    assert_eq!(branches[0].get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(branches[1].get("name").unwrap().as_str(), Some("before"));
    assert_eq!(branches[1].get("revision").unwrap().as_i64(), Some(0));

    let comparison = structured(&responses[2]);
    assert_eq!(
        comparison.get("a").and_then(JsonValue::as_str),
        Some("before")
    );
    assert_eq!(
        comparison.get("b").and_then(JsonValue::as_str),
        Some("after")
    );
    let diff = comparison.get("diff").unwrap();
    assert_eq!(
        diff.get("librariesAdded")
            .unwrap()
            .as_array()
            .unwrap()
            .to_vec(),
        vec![JsonValue::String("digital".to_string())]
    );

    // resources/list appends the M5 entries after the recorded ones.
    let uris: Vec<&str> = responses[3]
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
    assert!(uris.contains(&"icstudio://branches"));
    assert!(uris.contains(&"icstudio://jobs"));

    // The branches resource exposes the same bounded list.
    let resource = parse(&resource_text(&responses[4])).unwrap();
    assert_eq!(&resource, list);
}

#[test]
fn branch_errors_map_to_documented_codes() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(1, "branch.create", "{\"name\":\"x\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);

    let root = project_root();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(2, "branch.compare", "{\"a\":\"missing\",\"b\":\"missing\"}"),
            tool_call(3, "branch.create", "{\"name\":\"bad/name\"}"),
            tool_call(4, "branch.create", "{}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
}

#[test]
fn review_package_tool_writes_a_deterministic_manifest() {
    let root = project_root();
    ProjectBranch::create(&root, "before").unwrap();
    advance(&root);
    ProjectBranch::create(&root, "after").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "review.package",
            "{\"id\":\"r1\",\"a\":\"before\",\"b\":\"after\",\"notes\":\"look\"}",
        )],
    );
    let manifest = structured(&responses[0]);
    assert_eq!(manifest.get("id").and_then(JsonValue::as_str), Some("r1"));
    assert_eq!(
        manifest.get("branchA").and_then(JsonValue::as_str),
        Some("before")
    );
    assert_eq!(
        manifest.get("branchB").and_then(JsonValue::as_str),
        Some("after")
    );
    assert_eq!(
        manifest.get("notes").and_then(JsonValue::as_str),
        Some("look")
    );
    let hash = manifest
        .get("contentHash")
        .and_then(JsonValue::as_str)
        .expect("content hash");
    assert_eq!(hash.len(), 16);
    assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(
        manifest
            .get("diff")
            .unwrap()
            .get("librariesAdded")
            .unwrap()
            .as_array()
            .unwrap()
            .contains(&JsonValue::String("digital".to_string()))
    );

    let directory = root.join(".icstudio/reviews/r1");
    assert!(directory.join("manifest.json").is_file());
    assert!(directory.join("project.diff.json").is_file());
    assert!(directory.join("branch-a.json").is_file());
    assert!(directory.join("branch-b.json").is_file());

    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "review.package",
                "{\"id\":\"r1\",\"a\":\"before\",\"b\":\"after\"}",
            ),
            tool_call(
                3,
                "review.package",
                "{\"id\":\"r2\",\"a\":\"before\",\"b\":\"missing\"}",
            ),
            tool_call(
                4,
                "review.package",
                "{\"id\":\"bad/id\",\"a\":\"before\",\"b\":\"after\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);
    assert_eq!(error_code(&responses[2]), -32602);
}

#[test]
fn job_tools_and_resource_round_trip() {
    let root = project_root();
    JobRegistry::create(&root, "j1", "drc", "queued run", 1).unwrap();
    JobRegistry::create(&root, "j2", "lvs", "running", 2).unwrap();
    JobRegistry::set_state(&root, "j2", JobState::Running, "comparing").unwrap();
    JobRegistry::create(&root, "j3", "pex", "finished", 3).unwrap();
    JobRegistry::set_state(&root, "j3", JobState::Done, "complete").unwrap();

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "job.status", "{\"id\":\"j1\"}"),
            tool_call(2, "job.cancel", "{\"id\":\"j2\"}"),
            tool_call(3, "job.cancel", "{\"id\":\"j3\"}"),
            resource_read(4, "icstudio://jobs"),
        ],
    );

    let status = structured(&responses[0]);
    assert_eq!(status.get("id").and_then(JsonValue::as_str), Some("j1"));
    assert_eq!(
        status.get("state").and_then(JsonValue::as_str),
        Some("queued")
    );
    assert_eq!(
        status.get("detail").and_then(JsonValue::as_str),
        Some("queued run")
    );

    let cancelled = structured(&responses[1]);
    assert_eq!(
        cancelled.get("state").and_then(JsonValue::as_str),
        Some("cancelled")
    );
    assert_eq!(cancelled.get("cancelled"), Some(&JsonValue::Bool(true)));

    // A done job is never cancelled.
    let done = structured(&responses[2]);
    assert_eq!(done.get("state").and_then(JsonValue::as_str), Some("done"));
    assert_eq!(done.get("cancelled"), Some(&JsonValue::Bool(false)));

    let body = parse(&resource_text(&responses[3])).unwrap();
    let jobs = body.get("jobs").unwrap().as_array().unwrap();
    assert_eq!(jobs.len(), 3);
    assert_eq!(jobs[0].get("id").unwrap().as_str(), Some("j1"));
    assert_eq!(jobs[1].get("state").unwrap().as_str(), Some("cancelled"));
    assert_eq!(jobs[2].get("state").unwrap().as_str(), Some("done"));
}

#[test]
fn jobs_resource_is_bounded_to_32() {
    let root = project_root();
    for index in 0..40u64 {
        JobRegistry::create(&root, &format!("j{index:02}"), "drc", "queued", index).unwrap();
    }
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(&server, &[resource_read(1, "icstudio://jobs")]);
    let body = parse(&resource_text(&responses[0])).unwrap();
    let jobs = body.get("jobs").unwrap().as_array().unwrap();
    assert_eq!(jobs.len(), 32);
    assert_eq!(jobs[0].get("id").unwrap().as_str(), Some("j00"));
    assert_eq!(jobs[31].get("id").unwrap().as_str(), Some("j31"));
}

#[test]
fn job_errors_map_to_documented_codes() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(&server, &[tool_call(1, "job.status", "{\"id\":\"x\"}")]);
    assert_eq!(error_code(&responses[0]), -32003);

    let root = project_root();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(2, "job.status", "{\"id\":\"missing\"}"),
            tool_call(3, "job.cancel", "{\"id\":\"missing\"}"),
            tool_call(4, "job.status", "{}"),
            tool_call(5, "job.status", "{\"id\":\"../escape\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(error_code(&responses[3]), -32602);
}
