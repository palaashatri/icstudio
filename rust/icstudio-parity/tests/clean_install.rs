//! M8 release gate: a clean installation reproduces the qualified end-to-end
//! design through the desktop, CLI, SDK, and MCP entry points with equivalent
//! manifests.
//!
//! The package under test is the macOS `ICStudio.app` installer tar.gz; the
//! install commands, installed file list, observed outputs, and assertions are
//! recorded in `.project/validation/clean-install-equivalence.toml`. Only the
//! installed binaries are executed for the CLI, MCP, and UI entry points; the
//! SDK entry point is the shared [`icstudio_spice::run_simulation`] function,
//! in process, exactly as the workbench calls it.
//!
//! The test is skipped when `ICSTUDIO_INSTALL_PREFIX` is not set: building and
//! installing the package is a release step, not part of a workspace test.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_parity::checks::e2e::{DESIGN, run_flow};
use icstudio_platform::json::{JsonValue, parse};
use icstudio_spice::SimulationRequest;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// A fresh temporary directory (the demo project root).
fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-clean-install-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temporary directory");
    path
}

/// The repository root (three levels above this test crate's manifest).
fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("repository root")
}

/// The installed binary directory: `PREFIX/bin` from a plain install, or the
/// macOS app bundle's `Contents/MacOS` when the prefix is an extracted app.
/// `None` means the caller did not configure an installation.
fn installed_binary_dir() -> Option<PathBuf> {
    let prefix = PathBuf::from(std::env::var_os("ICSTUDIO_INSTALL_PREFIX")?);
    for candidate in [
        prefix.join("bin"),
        prefix.join("ICStudio.app").join("Contents").join("MacOS"),
    ] {
        if candidate.join("icstudio-cli").is_file() {
            return Some(candidate);
        }
    }
    panic!(
        "ICSTUDIO_INSTALL_PREFIX={} has no icstudio-cli in bin/ or ICStudio.app/Contents/MacOS",
        prefix.display()
    );
}

/// One captured process outcome.
struct Captured {
    status: i32,
    stdout: String,
    stderr: String,
}

/// Runs an installed binary with `arguments` in `cwd`.
fn run(binary: &Path, arguments: &[&str], cwd: &Path) -> Captured {
    let output = Command::new(binary)
        .args(arguments)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|error| panic!("run {}: {error}", binary.display()));
    Captured {
        status: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8(output.stdout)
            .expect("utf-8 stdout")
            .trim_end()
            .to_string(),
        stderr: String::from_utf8(output.stderr)
            .expect("utf-8 stderr")
            .trim_end()
            .to_string(),
    }
}

impl Captured {
    /// The trimmed stdout, requiring a zero exit status.
    fn succeed(&self, what: &str) -> &str {
        assert_eq!(self.status, 0, "{what} failed: {}", self.stderr);
        &self.stdout
    }
}

/// Serves `requests` through the installed MCP gateway over stdio and returns
/// the parsed JSON-RPC responses, one per request.
fn mcp_session(
    binary: &Path,
    repository: &Path,
    project: &Path,
    requests: &[String],
) -> Vec<JsonValue> {
    let mut child = Command::new(binary)
        .env("ICSTUDIO_PROJECT_ROOT", repository)
        .env("ICSTUDIO_ACTIVE_PROJECT", project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("spawn {}: {error}", binary.display()));
    {
        let stdin = child.stdin.as_mut().expect("child stdin");
        for request in requests {
            writeln!(stdin, "{request}").expect("write MCP request");
        }
        stdin.flush().expect("flush MCP requests");
    }
    let output = child.wait_with_output().expect("MCP gateway exits");
    assert!(
        output.status.success(),
        "MCP gateway failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf-8 MCP stdout")
        .lines()
        .map(|line| {
            parse(line).unwrap_or_else(|error| panic!("MCP response is not JSON: {line}: {error}"))
        })
        .collect()
}

/// The `result` member of a successful JSON-RPC response.
fn result<'a>(response: &'a JsonValue, what: &str) -> &'a JsonValue {
    assert!(
        response.get("error").is_none(),
        "{what} returned an error: {response:?}"
    );
    response
        .get("result")
        .unwrap_or_else(|| panic!("{what} has no result: {response:?}"))
}

/// The text content of one MCP tool result.
fn tool_text<'a>(response: &'a JsonValue, what: &str) -> &'a str {
    result(response, what)
        .get("content")
        .and_then(JsonValue::as_array)
        .and_then(|content| content.first())
        .and_then(|entry| entry.get("text"))
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("{what} has no text content: {response:?}"))
}

/// The `revision` field of a project summary JSON text.
fn revision(summary: &str) -> i64 {
    parse(summary)
        .unwrap_or_else(|error| panic!("summary is not JSON: {summary}: {error}"))
        .get("revision")
        .and_then(JsonValue::as_i64)
        .unwrap_or_else(|| panic!("summary has no revision: {summary}"))
}

/// The `runId` field of a simulation summary JSON text.
fn run_id(summary: &str) -> String {
    parse(summary)
        .unwrap_or_else(|error| panic!("simulation summary is not JSON: {summary}: {error}"))
        .get("runId")
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("simulation summary has no runId: {summary}"))
        .to_string()
}

#[test]
fn installed_entry_points_reproduce_the_end_to_end_design() {
    let Some(binaries) = installed_binary_dir() else {
        eprintln!("clean-install equivalence not exercised: ICSTUDIO_INSTALL_PREFIX is not set");
        return;
    };
    let repository = repository_root();
    let project = unique_temp();
    let project_text = project.to_str().expect("utf-8 project path").to_string();

    // The demo project: the qualified end-to-end flow (inverter schematic and
    // layout, simulation, signoff, tapeout) from the M8 reproducibility gate.
    let flow = run_flow(&project).expect("the end-to-end flow passes");

    // CLI: project show.
    let cli = run(
        &binaries.join("icstudio-cli"),
        &["project", "show", "--path", &project_text],
        &repository,
    );
    let cli_summary = cli.succeed("icstudio-cli project show").to_string();

    // CLI: truth score of the repository programme state.
    let truth = run(&binaries.join("icstudio-cli"), &["truth"], &repository);
    let truth_text = truth.succeed("icstudio-cli truth");
    assert!(
        truth_text.starts_with("ICStudio truth score: ") && truth_text.contains("/100"),
        "unexpected truth output: {truth_text}"
    );

    // MCP: initialize, project.inspect, simulate (stdio JSON-RPC).
    let requests = vec![
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":\
             {{\"protocolVersion\":\"{}\",\"capabilities\":{{}},\
             \"clientInfo\":{{\"name\":\"clean-install-test\",\"version\":\"0\"}}}}}}",
            icstudio_platform::MCP_PROTOCOL_VERSION
        ),
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\
         \"params\":{\"name\":\"project.inspect\",\"arguments\":{}}}"
            .to_string(),
        format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\
             \"params\":{{\"name\":\"simulate\",\"arguments\":\
             {{\"name\":\"{DESIGN}\",\"analysis\":\"op\"}}}}}}"
        ),
    ];
    let responses = mcp_session(
        &binaries.join("icstudio-mcp"),
        &repository,
        &project,
        &requests,
    );
    assert_eq!(responses.len(), requests.len(), "{responses:?}");

    let initialize = result(&responses[0], "initialize");
    assert_eq!(
        initialize
            .get("serverInfo")
            .and_then(|info| info.get("name"))
            .and_then(JsonValue::as_str),
        Some("icstudio-mcp")
    );
    assert_eq!(
        initialize
            .get("protocolVersion")
            .and_then(JsonValue::as_str),
        Some(icstudio_platform::MCP_PROTOCOL_VERSION)
    );

    let inspect = result(&responses[1], "project.inspect");
    let mcp_summary = tool_text(&responses[1], "project.inspect").to_string();
    assert_eq!(
        inspect.get("structuredContent"),
        Some(&parse(&cli_summary).expect("CLI summary is JSON")),
        "MCP structuredContent is not the CLI summary"
    );

    // UI: headless workbench summary.
    let ui = run(
        &binaries.join("icstudio-ui"),
        &["--headless", "--project", &project_text],
        &repository,
    );
    let ui_summary = ui.succeed("icstudio-ui --headless").to_string();

    // The three surfaces report the same summary JSON and the same revision.
    assert_eq!(ui_summary, cli_summary, "UI and CLI summaries differ");
    assert_eq!(mcp_summary, cli_summary, "MCP and CLI summaries differ");
    assert_eq!(
        revision(&ui_summary),
        revision(&cli_summary),
        "UI and CLI revisions differ"
    );
    assert_eq!(
        revision(&mcp_summary),
        revision(&cli_summary),
        "MCP and CLI revisions differ"
    );
    assert!(
        cli_summary.contains(&format!("\"projectId\":\"{}\"", flow.project_id)),
        "CLI summary does not name the flow project: {cli_summary}"
    );

    // SDK: the shared simulation function the workbench calls, directly on
    // the same project and schematic.
    let sdk = icstudio_spice::run_simulation(&project, &SimulationRequest::op(DESIGN))
        .expect("SDK operating-point run");
    let sdk_summary = sdk.to_json();

    // CLI and MCP: the same request through the installed binaries.
    let cli_simulation = run(
        &binaries.join("icstudio-cli"),
        &[
            "simulate",
            "--path",
            &project_text,
            "--schematic",
            DESIGN,
            "--analysis",
            "op",
        ],
        &repository,
    );
    let cli_simulation = cli_simulation.succeed("icstudio-cli simulate").to_string();
    let mcp_simulation = tool_text(&responses[2], "simulate").to_string();

    // One run manifest: the same run id and the same summary JSON.
    assert_eq!(cli_simulation, sdk_summary, "CLI and SDK summaries differ");
    assert_eq!(mcp_simulation, sdk_summary, "MCP and SDK summaries differ");
    assert_eq!(run_id(&cli_simulation), sdk.run_id(), "CLI and SDK run ids");
    assert_eq!(run_id(&mcp_simulation), sdk.run_id(), "MCP and SDK run ids");
    assert_eq!(
        sdk.run_id(),
        flow.simulation_run,
        "the install reproduced a different run than the end-to-end flow"
    );

    // The evidence quoted by `.project/validation/clean-install-equivalence.toml`
    // (captured by cargo; read with `-- --nocapture`).
    println!("clean-install: cli project show: {cli_summary}");
    println!("clean-install: cli truth: {truth_text}");
    println!("clean-install: mcp project.inspect: {mcp_summary}");
    println!("clean-install: ui headless: {ui_summary}");
    println!("clean-install: sdk op summary: {sdk_summary}");
    println!("clean-install: cli op summary: {cli_simulation}");
    println!("clean-install: mcp op summary: {mcp_simulation}");

    let _ = std::fs::remove_dir_all(project);
}
