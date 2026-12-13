//! M1 surface-equivalence proof.
//!
//! The CLI, the gpui workbench, and the MCP gateway are three surfaces over the
//! same authoritative project services. For one on-disk project they must
//! expose the same summary and the same revision.

use std::io::Cursor;
use std::path::PathBuf;

use icstudio_mcp::McpServer;
use icstudio_ui::Workbench;

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("oracle")
}

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

/// A fresh temporary directory whose name contains only digits.
fn digit_temporary() -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("{}{nanos}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// A temporary project root holding the recorded M1 final snapshot.
fn project_root() -> PathBuf {
    let root = digit_temporary();
    let state = root.join(".icstudio");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::copy(
        oracle_root().join("project/expected-final.icst"),
        state.join("project.icst"),
    )
    .unwrap();
    root
}

/// The digits after the first `"revision":` field of a summary-bearing string.
fn revision_of(text: &str) -> &str {
    let marker = "\"revision\":";
    let start = text.find(marker).expect("text contains a revision") + marker.len();
    let rest = &text[start..];
    let end = rest
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn cli_ui_and_mcp_expose_the_same_project_summary() {
    let root = project_root();
    let root_text = root.to_str().unwrap();

    // CLI: `icstudio project show --path <root>`.
    let arguments = [
        "project".to_string(),
        "show".to_string(),
        "--path".to_string(),
        root_text.to_string(),
    ];
    let mut cli_stdout: Vec<u8> = Vec::new();
    let mut cli_stderr: Vec<u8> = Vec::new();
    let status = icstudio_cli::run(&arguments, &mut cli_stdout, &mut cli_stderr);
    assert_eq!(
        status,
        0,
        "CLI failed: {}",
        String::from_utf8_lossy(&cli_stderr)
    );
    let cli_stdout = String::from_utf8(cli_stdout).unwrap();
    let cli_summary = cli_stdout.lines().next().expect("CLI printed a summary");

    // UI: the headless workbench summary.
    let ui_summary = Workbench::open(&root).unwrap().headless_summary();

    // MCP: one `tools/call` of `project.inspect` (id 1) over stdio.
    let server = McpServer::new(repository_root(), Some(root.clone()));
    let request = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\
\"params\":{\"name\":\"project.inspect\",\"arguments\":{}}}\n";
    let mut mcp_output: Vec<u8> = Vec::new();
    server
        .serve(&mut Cursor::new(request.as_bytes()), &mut mcp_output)
        .unwrap();
    let mcp_response = String::from_utf8(mcp_output).unwrap();

    assert_eq!(
        cli_summary, ui_summary,
        "CLI and UI disagree:\n  CLI: {cli_summary}\n  UI:  {ui_summary}"
    );
    assert!(
        mcp_response.contains(&format!("\"structuredContent\":{ui_summary}")),
        "MCP structuredContent does not carry the UI summary:\n  UI:  {ui_summary}\n  MCP: {mcp_response}"
    );
    assert_eq!(
        revision_of(cli_summary),
        revision_of(&ui_summary),
        "CLI and UI revisions disagree:\n  CLI: {cli_summary}\n  UI:  {ui_summary}"
    );
    assert_eq!(
        revision_of(&ui_summary),
        revision_of(&mcp_response),
        "UI and MCP revisions disagree:\n  UI:  {ui_summary}\n  MCP: {mcp_response}"
    );
    assert!(cli_summary.contains("\"revision\":8"), "CLI: {cli_summary}");
    assert!(ui_summary.contains("\"revision\":8"), "UI: {ui_summary}");
    assert!(
        mcp_response.contains("\"revision\":8"),
        "MCP: {mcp_response}"
    );

    let _ = std::fs::remove_dir_all(root);
}
