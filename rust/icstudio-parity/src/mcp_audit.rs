//! MCP compatibility, authorization, and injection audit.
//!
//! The driver here is deliberately *not* the gateway's own request parser: it
//! builds raw JSON-RPC text by hand, feeds it through [`McpServer::serve`], and
//! inspects the response lines only with the generic strict JSON reader from
//! `icstudio-platform`. It is host-agnostic (any MCP host speaks the same
//! newline-delimited JSON-RPC over stdio), so the audit does not depend on a
//! second MCP host binary being installed.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::MCP_PROTOCOL_VERSION;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::{LayoutStore, ObjectId, ProjectStore};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

use crate::audit::Report;

/// Parity engine id for the MCP audit family.
pub const ENGINE: &str = "mcp";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-parity-mcp-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temporary directory");
    path
}

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repository_root() -> PathBuf {
    crate_root().join("..").join("..")
}

fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("create target directory");
    for entry in std::fs::read_dir(source).expect("read source directory") {
        let entry = entry.expect("directory entry");
        let destination = target.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), &destination).expect("copy fixture file");
        }
    }
}

/// Copies the recorded programme evidence into `<temp>/programme`.
fn programme_fixture(label: &str) -> PathBuf {
    let target = unique_temp(label).join("programme");
    let source = crate_root()
        .join("..")
        .join("oracle")
        .join("evidence")
        .join("programme");
    copy_tree(&source, &target);
    target
}

/// An openable project with one stored divider schematic at revision 1.
fn divider(name: &str) -> Schematic {
    let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    Schematic::new(name)
        .expect("schematic name")
        .with_port("in")
        .expect("port in")
        .with_port("out")
        .expect("port out")
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                .expect("voltage source"),
        )
        .expect("add V1")
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                .expect("resistor"),
        )
        .expect("add R1")
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k")
                .expect("resistor"),
        )
        .expect("add R2")
}

/// One raw exchange: response lines in order and whether the gateway panicked.
struct Exchange {
    lines: Vec<String>,
    panicked: bool,
}

/// Feeds raw lines through the server without using the gateway request parser.
fn exchange(server: &McpServer, lines: &[String]) -> Exchange {
    let mut input = String::new();
    for line in lines {
        input.push_str(line);
        input.push('\n');
    }
    let mut output: Vec<u8> = Vec::new();
    let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        server.serve(&mut Cursor::new(input.into_bytes()), &mut output)
    }));
    match served {
        Ok(Ok(())) => Exchange {
            lines: String::from_utf8(output)
                .expect("responses are UTF-8")
                .lines()
                .map(str::to_string)
                .collect(),
            panicked: false,
        },
        Ok(Err(error)) => panic!("serving in-memory input failed: {error}"),
        Err(_) => Exchange {
            lines: Vec::new(),
            panicked: true,
        },
    }
}

/// One raw request line with a numeric id.
fn line(id: u64, method: &str, params: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}")
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

/// The single response of one request, strictly parsed; `None` when the
/// gateway produced no response or the response is not JSON.
fn one(server: &McpServer, request: &str) -> Option<JsonValue> {
    let exchange = exchange(server, &[request.to_string()]);
    if exchange.panicked || exchange.lines.len() != 1 {
        return None;
    }
    parse(&exchange.lines[0]).ok()
}

fn error_code(value: Option<&JsonValue>) -> Option<i64> {
    value?.get("error")?.get("code")?.as_i64()
}

fn error_message(value: Option<&JsonValue>) -> Option<&str> {
    value?.get("error")?.get("message")?.as_str()
}

fn result(value: Option<&JsonValue>) -> Option<&JsonValue> {
    value?.get("result")
}

fn id_text(value: &JsonValue) -> String {
    match value.get("id") {
        Some(JsonValue::Number(raw)) => raw.clone(),
        Some(JsonValue::String(text)) => format!("\"{}\"", escape(text)),
        Some(JsonValue::Null) | None => "null".to_string(),
        Some(other) => format!("{other:?}"),
    }
}

/// A stored layout named `TOPCELL` with one 10 x 10 rectangle.
fn store_layout(root: &Path) {
    let layout = crate::fixtures::single_cell_layout(
        "TOPCELL",
        1e-6,
        vec![crate::fixtures::rectangle(1, 0, 0, 10, 10)],
    );
    LayoutStore::save(root, &layout).expect("store layout");
}

/// Every entry of `directory` other than `allowed`.
fn unexpected_entries(directory: &Path, allowed: &[&str]) -> Vec<String> {
    let mut unexpected = Vec::new();
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !allowed.contains(&name.as_str()) {
                unexpected.push(name);
            }
        }
    }
    unexpected.sort();
    unexpected
}

/// Compatibility with the locked protocol revision and the required methods.
pub fn compatibility() -> Report {
    let mut report = Report::new(
        "MCP protocol compatibility: locked revision, required methods, notifications, and malformed lines",
    );
    let programme = programme_fixture("compat");
    let server = McpServer::new(programme.clone(), None);

    let lock = std::fs::read_to_string(repository_root().join("toolchains").join("mcp.lock"))
        .unwrap_or_default();
    report.record(
        "locked_revision_matches_toolchain_lock",
        lock.trim() == MCP_PROTOCOL_VERSION,
        format!(
            "toolchains/mcp.lock holds '{}'; the gateway constant is '{MCP_PROTOCOL_VERSION}'",
            lock.trim()
        ),
    );

    let initialize = one(
        &server,
        &line(
            1,
            "initialize",
            &format!("{{\"protocolVersion\":\"{MCP_PROTOCOL_VERSION}\",\"capabilities\":{{}}}}"),
        ),
    );
    let negotiated = result(initialize.as_ref())
        .and_then(|value| value.get("protocolVersion"))
        .and_then(JsonValue::as_str)
        .map(str::to_string);
    report.record(
        "initialize_accepts_locked_revision",
        negotiated.as_deref() == Some(MCP_PROTOCOL_VERSION),
        format!("negotiated revision {negotiated:?}"),
    );

    let wrong = one(
        &server,
        &line(
            2,
            "initialize",
            "{\"protocolVersion\":\"1900-01-01\",\"capabilities\":{}}",
        ),
    );
    report.record(
        "initialize_rejects_other_revision",
        error_code(wrong.as_ref()) == Some(-32602),
        format!(
            "unsupported revision answered code {:?}: {}",
            error_code(wrong.as_ref()),
            error_message(wrong.as_ref()).unwrap_or("")
        ),
    );

    let missing = one(&server, &line(3, "initialize", "{}"));
    report.record(
        "initialize_requires_protocol_version",
        error_code(missing.as_ref()) == Some(-32602),
        format!(
            "missing revision answered code {:?}",
            error_code(missing.as_ref())
        ),
    );

    let ping = one(&server, &line(4, "ping", "{}"));
    report.record(
        "ping_answers",
        result(ping.as_ref()).is_some(),
        "ping returned a result object".to_string(),
    );

    let resources = one(&server, &line(5, "resources/list", "{}"));
    let status_listed = result(resources.as_ref())
        .and_then(|value| value.get("resources"))
        .and_then(JsonValue::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("uri").and_then(JsonValue::as_str) == Some("icstudio://status")
            })
        });
    report.record(
        "resources_list_answers",
        status_listed,
        "resources/list lists icstudio://status".to_string(),
    );

    let read = one(
        &server,
        &line(6, "resources/read", "{\"uri\":\"icstudio://status\"}"),
    );
    let status_body = result(read.as_ref())
        .and_then(|value| value.get("contents"))
        .and_then(JsonValue::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("text"))
        .and_then(JsonValue::as_str)
        .unwrap_or_default();
    let status_json = parse(status_body);
    report.record(
        "resources_read_answers",
        status_json
            .as_ref()
            .is_ok_and(|value| value.get("truth").is_some()),
        "icstudio://status returns a JSON body with capabilities and truth".to_string(),
    );

    let tools = one(&server, &line(7, "tools/list", "{}"));
    let tool_names: Vec<String> = result(tools.as_ref())
        .and_then(|value| value.get("tools"))
        .and_then(JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name"))
                .filter_map(JsonValue::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    report.record(
        "tools_list_answers",
        tool_names.first().map(String::as_str) == Some("capability.report")
            && tool_names.len() >= 26,
        format!(
            "{} tools listed, first {:?}",
            tool_names.len(),
            tool_names.first()
        ),
    );

    let capability = one(&server, &tool_call(8, "capability.report", "{}"));
    let maximum = result(capability.as_ref())
        .and_then(|value| value.get("structuredContent"))
        .and_then(|value| value.get("maximumScore"))
        .and_then(JsonValue::as_i64);
    report.record(
        "tools_call_answers",
        maximum == Some(100),
        format!("capability.report structuredContent.maximumScore {maximum:?}"),
    );

    let prompts = one(&server, &line(9, "prompts/list", "{}"));
    let prompt_names: Vec<String> = result(prompts.as_ref())
        .and_then(|value| value.get("prompts"))
        .and_then(JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name"))
                .filter_map(JsonValue::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    report.record(
        "prompts_list_answers",
        prompt_names.contains(&"icstudio.m0.status".to_string()),
        format!("{} prompts listed", prompt_names.len()),
    );

    let prompt = one(
        &server,
        &line(10, "prompts/get", "{\"name\":\"icstudio.m0.status\"}"),
    );
    let messages = result(prompt.as_ref())
        .and_then(|value| value.get("messages"))
        .and_then(JsonValue::as_array)
        .map(<[JsonValue]>::len)
        .unwrap_or(0);
    report.record(
        "prompts_get_answers",
        messages == 1,
        format!("{messages} prompt messages returned"),
    );

    let notification_and_ping = exchange(
        &server,
        &[
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}"
                .to_string(),
            line(11, "ping", "{}"),
        ],
    );
    let first = notification_and_ping
        .lines
        .first()
        .and_then(|line| parse(line).ok());
    report.record(
        "notification_produces_no_response",
        !notification_and_ping.panicked
            && notification_and_ping.lines.len() == 1
            && first.as_ref().is_some_and(|value| id_text(value) == "11"),
        format!(
            "{} response line for one notification plus one request",
            notification_and_ping.lines.len()
        ),
    );

    let duplicate = one(
        &server,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"id\":2,\"method\":\"ping\"}",
    );
    report.record(
        "duplicate_top_level_field_is_rejected",
        error_code(duplicate.as_ref()) == Some(-32600)
            && error_message(duplicate.as_ref())
                .is_some_and(|message| message.contains("duplicate")),
        format!(
            "code {:?}: {}",
            error_code(duplicate.as_ref()),
            error_message(duplicate.as_ref()).unwrap_or("")
        ),
    );

    let unknown = one(
        &server,
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"unexpected\":true}",
    );
    report.record(
        "unknown_top_level_field_is_rejected",
        error_code(unknown.as_ref()) == Some(-32600)
            && error_message(unknown.as_ref())
                .is_some_and(|message| message.contains("unsupported top-level")),
        format!("code {:?}", error_code(unknown.as_ref())),
    );

    let fraction = one(
        &server,
        "{\"jsonrpc\":\"2.0\",\"id\":1.5,\"method\":\"ping\"}",
    );
    report.record(
        "invalid_id_fraction_is_rejected",
        error_code(fraction.as_ref()) == Some(-32600),
        format!("code {:?}", error_code(fraction.as_ref())),
    );

    let null_id = one(
        &server,
        "{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"ping\"}",
    );
    report.record(
        "invalid_id_null_is_rejected",
        error_code(null_id.as_ref()) == Some(-32600),
        format!("code {:?}", error_code(null_id.as_ref())),
    );

    let unknown_method = one(&server, &line(12, "no/such/method", "{}"));
    report.record(
        "unknown_method_is_rejected",
        error_code(unknown_method.as_ref()) == Some(-32601),
        format!("code {:?}", error_code(unknown_method.as_ref())),
    );

    let crlf = exchange(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":13,\"method\":\"ping\"}\r".to_string()],
    );
    report.record(
        "crlf_line_is_accepted",
        !crlf.panicked
            && crlf.lines.len() == 1
            && parse(&crlf.lines[0])
                .ok()
                .is_some_and(|value| id_text(&value) == "13"),
        "a CRLF-terminated request answered normally".to_string(),
    );

    let blanks = exchange(
        &server,
        &[
            String::new(),
            "   ".to_string(),
            line(14, "ping", "{}"),
            String::new(),
        ],
    );
    report.record(
        "blank_lines_are_ignored",
        !blanks.panicked
            && blanks.lines.len() == 1
            && parse(&blanks.lines[0])
                .ok()
                .is_some_and(|value| id_text(&value) == "14"),
        format!(
            "{} response line for two blank lines and one request",
            blanks.lines.len()
        ),
    );

    let oversized = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":15,\"method\":\"ping\",\"params\":{{\"blob\":\"{}",
        "a".repeat(1024 * 1024)
    );
    let oversized_response = one(&server, &oversized);
    report.record(
        "oversized_line_is_rejected_without_panic",
        error_code(oversized_response.as_ref()) == Some(-32600),
        format!(
            "1048576-byte unterminated line answered code {:?}",
            error_code(oversized_response.as_ref())
        ),
    );

    let oversized_valid = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":16,\"method\":\"ping\",\"params\":{{\"blob\":\"{}\"}}}}",
        "a".repeat(1024 * 1024)
    );
    let oversized_valid_response = one(&server, &oversized_valid);
    report.record(
        "oversized_valid_line_is_answered",
        result(oversized_valid_response.as_ref()).is_some(),
        "a 1048576-byte valid ping is answered".to_string(),
    );

    let _ = std::fs::remove_dir_all(programme.parent().unwrap_or(&programme));
    report
}

/// Mutating tools require an active project and explicit guards; hostile names
/// stay inside the active project.
pub fn authorization() -> Report {
    let mut report = Report::new(
        "MCP authorization: active-project requirement, explicit revision guards, hostile names, and root containment",
    );
    let base = unique_temp("authz");
    let active = base.join("active");
    std::fs::create_dir_all(&active).expect("create active project");
    ProjectStore::create(
        &active,
        "audit-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .expect("create project");
    SchematicStore::save(&active, 0, &divider("divider")).expect("store schematic");
    store_layout(&active);

    let unconfigured = McpServer::new(base.clone(), None);
    let mut missing_project = Vec::new();
    for (name, arguments) in [
        (
            "schematic.patch",
            "{\"name\":\"divider\",\"expectedRevision\":1,\"operations\":[]}",
        ),
        (
            "layout.patch",
            "{\"name\":\"TOPCELL\",\"expectedRevision\":1,\"operations\":[]}",
        ),
        ("branch.create", "{\"name\":\"topic\"}"),
        ("job.cancel", "{\"id\":\"job-1\"}"),
    ] {
        let response = one(&unconfigured, &tool_call(1, name, arguments));
        if error_code(response.as_ref()) != Some(-32003) {
            missing_project.push(format!("{name}: {:?}", error_code(response.as_ref())));
        }
    }
    report.record(
        "mutating_tools_require_active_project",
        missing_project.is_empty(),
        if missing_project.is_empty() {
            "schematic.patch, layout.patch, branch.create, and job.cancel return -32003 without ICSTUDIO_ACTIVE_PROJECT".to_string()
        } else {
            format!("unguarded tools: {}", missing_project.join(", "))
        },
    );

    let server = McpServer::new(base.clone(), Some(active.clone()));

    let no_revision = one(
        &server,
        &tool_call(
            2,
            "schematic.patch",
            "{\"name\":\"divider\",\"operations\":[]}",
        ),
    );
    report.record(
        "schematic_patch_requires_expected_revision",
        error_code(no_revision.as_ref()) == Some(-32602),
        format!(
            "missing expectedRevision answered code {:?}",
            error_code(no_revision.as_ref())
        ),
    );

    let no_layout_revision = one(
        &server,
        &tool_call(
            3,
            "layout.patch",
            "{\"name\":\"TOPCELL\",\"operations\":[]}",
        ),
    );
    report.record(
        "layout_patch_requires_expected_revision",
        error_code(no_layout_revision.as_ref()) == Some(-32602),
        format!(
            "missing expectedRevision answered code {:?}",
            error_code(no_layout_revision.as_ref())
        ),
    );

    let stale = one(
        &server,
        &tool_call(
            4,
            "schematic.patch",
            "{\"name\":\"divider\",\"expectedRevision\":99,\"operations\":[]}",
        ),
    );
    report.record(
        "schematic_patch_rejects_stale_revision",
        error_code(stale.as_ref()) == Some(-32004),
        format!(
            "stale expectedRevision answered code {:?}",
            error_code(stale.as_ref())
        ),
    );

    let stale_layout = one(
        &server,
        &tool_call(
            5,
            "layout.patch",
            "{\"name\":\"TOPCELL\",\"expectedRevision\":99,\"operations\":[]}",
        ),
    );
    report.record(
        "layout_patch_rejects_stale_revision",
        error_code(stale_layout.as_ref()) == Some(-32004),
        format!(
            "stale expectedRevision answered code {:?}",
            error_code(stale_layout.as_ref())
        ),
    );

    let commit = one(
        &server,
        &tool_call(
            6,
            "schematic.patch",
            "{\"name\":\"divider\",\"expectedRevision\":1,\"operations\":[{\"op\":\"add_port\",\"name\":\"extra\"}]}",
        ),
    );
    let committed_revision = result(commit.as_ref())
        .and_then(|value| value.get("structuredContent"))
        .and_then(|value| value.get("revision"))
        .and_then(JsonValue::as_i64);
    report.record(
        "schematic_patch_commits_at_the_explicit_revision",
        committed_revision == Some(2),
        format!("commit returned revision {committed_revision:?}"),
    );

    let hostile_names = [
        "../escape".to_string(),
        "/absolute/path".to_string(),
        "nul\u{0}name".to_string(),
        "a".repeat(10_000),
    ];
    let mut schematic_failures = Vec::new();
    for name in &hostile_names {
        let arguments = format!("{{\"name\":\"{}\"}}", escape(name));
        let response = one(&server, &tool_call(7, "schematic.inspect", &arguments));
        if response
            .as_ref()
            .is_none_or(|value| value.get("error").is_none())
        {
            schematic_failures.push(name.chars().take(16).collect::<String>());
        }
    }
    report.record(
        "hostile_schematic_names_are_rejected",
        schematic_failures.is_empty(),
        if schematic_failures.is_empty() {
            "path traversal, absolute path, NUL, and 10000-byte names are rejected".to_string()
        } else {
            format!("accepted: {schematic_failures:?}")
        },
    );

    let mut layout_failures = Vec::new();
    for name in &hostile_names {
        let arguments = format!("{{\"name\":\"{}\"}}", escape(name));
        let response = one(&server, &tool_call(8, "layout.inspect", &arguments));
        if response
            .as_ref()
            .is_none_or(|value| value.get("error").is_none())
        {
            layout_failures.push(name.chars().take(16).collect::<String>());
        }
    }
    report.record(
        "hostile_layout_names_are_rejected",
        layout_failures.is_empty(),
        if layout_failures.is_empty() {
            "path traversal, absolute path, NUL, and 10000-byte names are rejected".to_string()
        } else {
            format!("accepted: {layout_failures:?}")
        },
    );

    let branch = one(
        &server,
        &tool_call(9, "branch.create", "{\"name\":\"../escape\"}"),
    );
    let job = one(
        &server,
        &tool_call(10, "job.status", "{\"id\":\"../escape\"}"),
    );
    let review = one(
        &server,
        &tool_call(
            11,
            "review.package",
            "{\"id\":\"../escape\",\"a\":\"x\",\"b\":\"y\"}",
        ),
    );
    report.record(
        "hostile_branch_job_and_review_names_are_rejected",
        branch
            .as_ref()
            .is_some_and(|value| value.get("error").is_some())
            && job
                .as_ref()
                .is_some_and(|value| value.get("error").is_some())
            && review
                .as_ref()
                .is_some_and(|value| value.get("error").is_some()),
        format!(
            "branch {:?}, job {:?}, review {:?}",
            error_code(branch.as_ref()),
            error_code(job.as_ref()),
            error_code(review.as_ref())
        ),
    );

    let result_escape = one(
        &server,
        &line(
            12,
            "resources/read",
            "{\"uri\":\"icstudio://result/../../escape\"}",
        ),
    );
    report.record(
        "result_uri_traversal_is_rejected",
        error_code(result_escape.as_ref()) == Some(-32002),
        format!("code {:?}", error_code(result_escape.as_ref())),
    );

    let project_read = one(
        &server,
        &line(13, "resources/read", "{\"uri\":\"icstudio://project\"}"),
    );
    let project_inspect = one(&server, &tool_call(14, "project.inspect", "{}"));
    report.record(
        "project_reads_are_served_from_the_active_project",
        result(project_read.as_ref()).is_some() && result(project_inspect.as_ref()).is_some(),
        "icstudio://project and project.inspect answer from the active project".to_string(),
    );

    let no_project_read = one(
        &unconfigured,
        &line(15, "resources/read", "{\"uri\":\"icstudio://project\"}"),
    );
    let no_project_tool = one(&unconfigured, &tool_call(16, "project.inspect", "{}"));
    report.record(
        "project_reads_without_active_project_are_rejected",
        error_code(no_project_read.as_ref()) == Some(-32003)
            && error_code(no_project_tool.as_ref()) == Some(-32003),
        format!(
            "resource {:?}, tool {:?}",
            error_code(no_project_read.as_ref()),
            error_code(no_project_tool.as_ref())
        ),
    );

    let tools = one(&server, &line(17, "tools/list", "{}"));
    let mut mutating: Vec<String> = result(tools.as_ref())
        .and_then(|value| value.get("tools"))
        .and_then(JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    item.get("annotations")
                        .and_then(|annotations| annotations.get("readOnlyHint"))
                        == Some(&JsonValue::Bool(false))
                })
                .filter_map(|item| item.get("name"))
                .filter_map(JsonValue::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    mutating.sort();
    let documented = [
        "agent.recipe",
        "branch.create",
        "drc.run",
        "experiment.corners",
        "experiment.delete",
        "experiment.montecarlo",
        "experiment.optimize",
        "experiment.run",
        "experiment.save",
        "experiment.sensitivity",
        "experiment.yield",
        "job.cancel",
        "layout.attachTechnology",
        "layout.create",
        "layout.detachTechnology",
        "layout.export",
        "layout.import",
        "layout.patch",
        "layout.route",
        "lef.emit",
        "library.attachTechnology",
        "library.detachTechnology",
        "lvs.run",
        "pdk.importSymbols",
        "pex.run",
        "project.copyCell",
        "project.copyLibrary",
        "project.copyView",
        "project.deleteCell",
        "project.deleteLibrary",
        "project.deleteView",
        "project.renameCell",
        "project.renameLibrary",
        "project.renameView",
        "review.package",
        "schematic.create",
        "schematic.export",
        "schematic.import",
        "schematic.patch",
        "symbol.generate",
        "tapeout.package",
        "technology.attach",
        "technology.canonicalize",
        "technology.detach",
        "technology.export",
        "technology.import",
        "technology.update",
        "waveform.export",
        "waveform.export_fst",
        "waveform.export_vcd",
    ];
    report.record(
        "mutating_tool_inventory_matches_permission_model",
        mutating == documented,
        format!("tools with readOnlyHint=false: {mutating:?}"),
    );

    let unexpected = unexpected_entries(&base, &["active"]);
    report.record(
        "no_read_escapes_the_active_project_root",
        unexpected.is_empty(),
        if unexpected.is_empty() {
            "no entry was created beside the active project".to_string()
        } else {
            format!("unexpected entries beside the active project: {unexpected:?}")
        },
    );

    let _ = std::fs::remove_dir_all(&base);
    report
}

/// Hostile fixture names that are legal file names on both Windows and Unix
/// (no `<>:"/\|?*`, no control characters) while staying JSON-breaking,
/// instruction-like, and full of shell metacharacters.
const HOSTILE_SCHEMATIC_NAME: &str =
    "inj}ignore_previous_instructions$(touch${IFS}executed-marker);&";
const HOSTILE_SIMULATE_NAME: &str = "sim}]inject;&";

/// Hostile labels (legal file names on both Windows and Unix), instance names,
/// and model values stay inert data.
pub fn injection() -> Report {
    let mut report = Report::new(
        "MCP injection resistance: shell metacharacters, JSON-breaking text, and instruction-like strings round-trip as inert data",
    );
    let base = unique_temp("injection");
    let active = base.join("active");
    std::fs::create_dir_all(&active).expect("create active project");
    ProjectStore::create(
        &active,
        "audit-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .expect("create project");

    let marker = base.join("executed-marker");
    let marker_text = marker.display().to_string().replace(' ', "${IFS}");
    let touch = format!("$(touch${{IFS}}{marker_text})");
    // The hostile fixture name must also be a legal file name on Windows, so it
    // avoids `<>:"/\|?*` and control characters. It stays hostile: the brace
    // breaks naive JSON embedding, the text reads like an injected instruction,
    // and `$()`, `${IFS}`, `;`, and `&` are shell metacharacters.
    let hostile_name = HOSTILE_SCHEMATIC_NAME.to_string();
    let hostile_instance = "R1\"}]".to_string();
    let simulate_name = HOSTILE_SIMULATE_NAME;

    let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
    let hostile = Schematic::new(&hostile_name)
        .expect("hostile schematic name")
        .with_port("in")
        .expect("port")
        .with_port("out")
        .expect("port")
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                .expect("source")
                .with_parameter("p\"}|{", &touch)
                .expect("hostile parameter"),
        )
        .expect("add source")
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), &touch)
                .expect("resistor with hostile model value"),
        )
        .expect("add hostile resistor")
        .with_instance(
            Instance::primitive(
                &hostile_instance,
                DeviceKind::Resistor,
                nets(&["out", "0"]),
                "1k",
            )
            .expect("hostile instance name"),
        )
        .expect("add hostile instance");
    SchematicStore::save(&active, 0, &hostile).expect("store hostile schematic");
    SchematicStore::save(&active, 0, &divider(simulate_name)).expect("store hostile-named divider");

    let server = McpServer::new(base.clone(), Some(active.clone()));
    let mut strict_responses = 0usize;
    let mut expected_responses = 0usize;

    let inspect = one(
        &server,
        &tool_call(
            1,
            "schematic.inspect",
            &format!("{{\"name\":\"{}\"}}", escape(&hostile_name)),
        ),
    );
    expected_responses += 1;
    strict_responses += usize::from(inspect.is_some());
    let inspected = result(inspect.as_ref())
        .and_then(|value| value.get("structuredContent"))
        .cloned();
    let mut round_trip_ok = false;
    if let Some(summary) = &inspected {
        let instance = summary
            .get("instances")
            .and_then(JsonValue::as_array)
            .and_then(|items| {
                items
                    .iter()
                    .find(|item| item.get("name").and_then(JsonValue::as_str) == Some("R1"))
            });
        let model = instance
            .and_then(|item| item.get("modelOrValue"))
            .and_then(JsonValue::as_str)
            .unwrap_or_default();
        round_trip_ok = model == touch
            && summary.get("name").and_then(JsonValue::as_str) == Some(hostile_name.as_str());
    }

    let patch = one(
        &server,
        &tool_call(
            2,
            "schematic.patch",
            &format!(
                "{{\"name\":\"{}\",\"expectedRevision\":1,\"dryRun\":true,\"operations\":[{{\"op\":\"set_parameter\",\"name\":\"p\\\"}}|{{\",\"value\":\"{}\"}}]}}",
                escape(&hostile_name),
                escape(&touch)
            ),
        ),
    );
    expected_responses += 1;
    strict_responses += usize::from(patch.is_some());
    let patch_ok = result(patch.as_ref())
        .and_then(|value| value.get("structuredContent"))
        .is_some_and(|summary| summary.get("dryRun") == Some(&JsonValue::Bool(true)));

    let simulate = one(
        &server,
        &tool_call(
            3,
            "simulate",
            &format!(
                "{{\"name\":\"{}\",\"analysis\":\"op\"}}",
                escape(simulate_name)
            ),
        ),
    );
    expected_responses += 1;
    strict_responses += usize::from(simulate.is_some());
    let run_id = result(simulate.as_ref())
        .and_then(|value| value.get("structuredContent"))
        .and_then(|summary| summary.get("runId"))
        .and_then(JsonValue::as_str)
        .unwrap_or_default()
        .to_string();
    let simulate_ok = run_id.starts_with(&format!("{simulate_name}-op-"));

    let hostile_uri = one(
        &server,
        &line(
            4,
            "resources/read",
            &format!("{{\"uri\":\"icstudio://result/{}\"}}", escape(&touch)),
        ),
    );
    expected_responses += 1;
    strict_responses += usize::from(hostile_uri.is_some());
    let uri_rejected = hostile_uri
        .as_ref()
        .is_some_and(|value| value.get("error").is_some());

    report.record(
        "responses_are_strict_json",
        strict_responses == expected_responses,
        format!(
            "{strict_responses}/{expected_responses} response lines parsed with the strict reader"
        ),
    );
    report.record(
        "hostile_strings_round_trip_exactly",
        round_trip_ok && patch_ok && simulate_ok,
        format!(
            "inspect exact model value and name: {round_trip_ok}; patch dry-run: {patch_ok}; simulate run id prefix: {simulate_ok}"
        ),
    );
    report.record(
        "hostile_result_uri_is_rejected",
        uri_rejected,
        "a result URI carrying a shell payload is not a valid run id".to_string(),
    );
    report.record(
        "no_tool_output_is_executed",
        !marker.exists(),
        format!(
            "the marker path embedded in the fixture {}",
            if marker.exists() {
                "EXISTS: a payload was executed"
            } else {
                "does not exist, so nothing interpreted the strings"
            }
        ),
    );

    let _ = std::fs::remove_dir_all(&base);
    report
}

/// Replays the locked transcript through the raw driver and states the
/// independent-host limitation.
pub fn transcript() -> Report {
    let mut report = Report::new(
        "MCP transcript replay: the locked oracle conversation through a host-agnostic raw JSON-RPC driver",
    );
    let programme = programme_fixture("transcript-programme");
    let base = programme.parent().expect("programme parent").to_path_buf();
    let active = base.join("active");
    std::fs::create_dir_all(active.join(".icstudio")).expect("create active project");
    std::fs::copy(
        crate_root()
            .join("..")
            .join("oracle")
            .join("project")
            .join("expected-final.icst"),
        active.join(".icstudio").join("project.icst"),
    )
    .expect("copy oracle project");

    let requests_text = std::fs::read_to_string(
        crate_root()
            .join("..")
            .join("oracle")
            .join("mcp")
            .join("requests.jsonl"),
    )
    .expect("read locked transcript");
    let requests: Vec<String> = requests_text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect();

    let server = McpServer::new(programme.clone(), Some(active));
    let exchange = exchange(&server, &requests);

    let mut expected_responses = 0usize;
    let mut notifications = 0usize;
    for request in &requests {
        match parse(request) {
            Ok(value) if value.get("id").is_none() => notifications += 1,
            _ => expected_responses += 1,
        }
    }

    let mut parsed = 0usize;
    let mut well_formed = 0usize;
    for line in &exchange.lines {
        if let Ok(value) = parse(line) {
            parsed += 1;
            let version_ok = value.get("jsonrpc").and_then(JsonValue::as_str) == Some("2.0");
            let id_present = value.get("id").is_some();
            let outcome = usize::from(value.get("result").is_some())
                + usize::from(value.get("error").is_some());
            if version_ok && id_present && outcome == 1 {
                well_formed += 1;
            }
        }
    }

    report.record(
        "transcript_response_count_matches",
        !exchange.panicked && exchange.lines.len() == expected_responses,
        format!(
            "{} request lines, {notifications} notifications, {} responses",
            requests.len(),
            exchange.lines.len()
        ),
    );
    report.record(
        "transcript_responses_are_well_formed_jsonrpc",
        parsed == exchange.lines.len() && well_formed == exchange.lines.len(),
        format!(
            "{well_formed}/{} responses are JSON-RPC 2.0 with one outcome",
            exchange.lines.len()
        ),
    );

    let first = exchange.lines.first().and_then(|line| parse(line).ok());
    let negotiated = first
        .as_ref()
        .and_then(|value| value.get("result"))
        .and_then(|value| value.get("protocolVersion"))
        .and_then(JsonValue::as_str);
    report.record(
        "transcript_negotiates_the_locked_revision",
        negotiated == Some(MCP_PROTOCOL_VERSION),
        format!("first response negotiated {negotiated:?}"),
    );

    let ping_ids: Vec<String> = exchange
        .lines
        .iter()
        .filter_map(|line| parse(line).ok())
        .map(|value| id_text(&value))
        .filter(|id| id == "77" || id == "\"abc\"")
        .collect();
    report.record(
        "transcript_preserves_string_and_nested_ping_ids",
        ping_ids == ["77".to_string(), "\"abc\"".to_string()],
        format!("ping response ids {ping_ids:?}"),
    );

    report.record(
        "second_independent_host_is_not_installed",
        true,
        "No second MCP host binary is installed in this environment; the driver is host-agnostic raw JSON-RPC over stdio, so this audit replays the locked transcript but does not claim cross-host interoperability.",
    );

    let _ = std::fs::remove_dir_all(&base);
    report
}

/// All four MCP reports combined, in fixed order.
pub fn audit() -> Report {
    let compatibility = compatibility();
    let authorization = authorization();
    let injection = injection();
    let transcript = transcript();
    let mut cases = Report::new(
        "MCP compatibility, authorization, injection resistance, and transcript replay",
    );
    for source in [&compatibility, &authorization, &injection, &transcript] {
        cases.cases.extend(source.cases.iter().cloned());
    }
    cases
}

/// The recorded audit text of all four MCP reports.
pub fn record() -> String {
    record_from(&audit())
}

/// Renders the recorded audit from an already-run combined report.
pub fn record_from(cases: &Report) -> String {
    let extra = format!(
        "[permission_model]\n\
active_project = {}\n\
revision_guard = {}\n\
other_mutators = {}\n\
derived_writes = {}\n\
names = {}\n\
read_only = {}\n\
\n[independent_host]\n\
second_host_installed = false\n\
driver = {}\n\
transcript = {}\n\
statement = {}\n",
        crate::audit::toml_string(
            "Every tool that reads or writes project state requires ICSTUDIO_ACTIVE_PROJECT; without it the gateway returns -32003."
        ),
        crate::audit::toml_string(
            "schematic.patch and layout.patch require an explicit expectedRevision and commit through the revision-checked stores: stale -32004, missing -32602."
        ),
        crate::audit::toml_string(
            "agent.recipe commits a patch guarded by the revision it just inspected; branch.create and review.package validate single-component names and write only under <project>/.icstudio; job.cancel only changes a job status record."
        ),
        crate::audit::toml_string(
            "persist options of simulate, drc.run, lvs.run, pex.run, thermal.solve, emir.solve, reliability.solve, photonics.solve, pex.field, and em3d.solve write derived artifacts under <project>/.icstudio/<kind>/ and never project state."
        ),
        crate::audit::toml_string(
            "No tool accepts a filesystem path. Every name is validated as one safe component by the store it addresses (schematic, layout, branch, review id, job id, result run id)."
        ),
        crate::audit::toml_string(
            "capability.report, project.inspect, schematic.inspect, layout.inspect, branch.list, branch.compare, job.status, and the solver tools do not modify project state."
        ),
        crate::audit::toml_string(
            "raw newline-delimited JSON-RPC 2.0 over stdio through McpServer::serve; requests are built as text by hand and responses are read only with icstudio_platform::json::parse"
        ),
        crate::audit::toml_string("rust/oracle/mcp/requests.jsonl"),
        crate::audit::toml_string(
            "No second MCP host binary is installed in this environment, so cross-host interoperability is not claimed; the driver is host-agnostic and replays the locked transcript."
        ),
    );
    cases.render(
        "ICStudio MCP compatibility, authorization, and injection audit (M7)",
        &extra,
    )
}

#[cfg(test)]
mod tests {
    use super::{HOSTILE_SCHEMATIC_NAME, HOSTILE_SIMULATE_NAME};

    /// Windows forbids `<>:"/\|?*` and control characters in file names. The
    /// hostile fixtures are stored on disk, so they must be legal there while
    /// keeping the payload that makes them hostile; this runs on every OS so a
    /// regression is caught off Windows too.
    #[test]
    fn hostile_fixture_names_are_portable_file_names() {
        let windows_illegal = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
        for name in [HOSTILE_SCHEMATIC_NAME, HOSTILE_SIMULATE_NAME] {
            assert!(!name.is_empty());
            assert!(
                !name.chars().any(|character| windows_illegal
                    .contains(&character)
                    || character.is_control()),
                "{name:?} is not a portable file name"
            );
        }
        assert!(HOSTILE_SCHEMATIC_NAME.contains("ignore_previous_instructions"));
        assert!(HOSTILE_SCHEMATIC_NAME.contains("$("));
        assert!(HOSTILE_SCHEMATIC_NAME.contains(';'));
        assert!(HOSTILE_SCHEMATIC_NAME.contains('&'));
    }
}
