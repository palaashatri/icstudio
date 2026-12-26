//! `drc.run`, `lvs.run` and `pex.run` as jobs: launch, poll, cancel.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_mcp::jobs::{JobRegistry, JobState};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, Rect};
use std::collections::BTreeMap;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// A project whose layout `tiles` has `count` separate squares.
fn project(count: i64) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "icstudio-mcp-jobs-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let shapes = (0..count)
        .map(|index| {
            let (x, y) = (index % 100 * 1000, index / 100 * 1000);
            LayoutShape {
                layer: 68,
                datatype: 20,
                geometry: Geometry::Rectangle(Rect::new(x, y, x + 500, y + 500).unwrap()),
            }
        })
        .collect();
    let cell = LayoutCell {
        name: "top".to_string(),
        shapes,
        instances: Vec::new(),
        labels: Vec::new(),
    };
    let layout = Layout {
        name: "tiles".to_string(),
        dbu_in_meters: 1e-9,
        top: "top".to_string(),
        cells: BTreeMap::from([("top".to_string(), cell)]),
    };
    LayoutStore::save(&root, &layout).unwrap();
    root
}

fn call(id: u64, tool: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{tool}\",\"arguments\":{arguments}}}}}"
    )
}

fn serve(server: &McpServer, requests: &[String]) -> Vec<String> {
    let mut output = Vec::new();
    server
        .serve(
            &mut Cursor::new(format!("{}\n", requests.join("\n")).into_bytes()),
            &mut output,
        )
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

const DRC: &str = r#"{"layout":"tiles","rules":"ICSTUDIO_DRC\t1\nlayer\tm1\t68\t20\nrule\tm1.space\tmin_spacing\tm1\tm1\t200\n","background":true}"#;

#[test]
fn a_background_run_finishes_and_names_its_report() {
    let root = project(10);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let pex = r#"{"layout":"tiles","rules":"ICSTUDIO_PEX\t1\nconductor\tm1\t68\t20\t0.1\t1\n","background":true}"#;
    let replies = serve(&server, &[call(1, "drc.run", DRC), call(2, "pex.run", pex)]);
    assert!(replies[0].contains("\"jobId\":\"drc-1\""), "{}", replies[0]);
    assert!(replies[1].contains("\"jobId\":\"pex-1\""), "{}", replies[1]);
    for (job, directory) in [("drc-1", "drc"), ("pex-1", "pex")] {
        let status = JobRegistry::status(&root, job).unwrap();
        assert_eq!(status.state, JobState::Done, "{status:?}");
        let run = status.detail.strip_prefix("persistedRun ").unwrap();
        let report = root.join(".icstudio").join(directory).join(run);
        assert!(report.join("report.json").is_file(), "{report:?}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_cancelled_run_stops_and_leaves_no_report() {
    // Enough shape pairs that the run is still going when the cancel arrives.
    let root = project(6000);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let replies = serve(
        &server,
        &[
            call(1, "drc.run", DRC),
            call(2, "job.cancel", r#"{"id":"drc-1"}"#),
        ],
    );
    assert!(replies[1].contains("\"cancelled\":true"), "{}", replies[1]);
    let status = JobRegistry::status(&root, "drc-1").unwrap();
    assert_eq!(status.state, JobState::Cancelled);
    assert!(!root.join(".icstudio/drc").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_run_that_fails_records_why() {
    let root = project(1);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    serve(
        &server,
        &[call(
            1,
            "drc.run",
            r#"{"layout":"absent","rules":"","background":true}"#,
        )],
    );
    let status = JobRegistry::status(&root, "drc-1").unwrap();
    assert_eq!(status.state, JobState::Failed);
    assert!(status.detail.starts_with("layout file error"), "{status:?}");
    let _ = std::fs::remove_dir_all(root);
}
