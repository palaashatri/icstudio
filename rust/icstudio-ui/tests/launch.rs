//! Launch smoke test: the real binary opens every stored design flag
//! headlessly and reports what it opened.
//!
//! The GUI window itself needs a display, which CI provides under Xvfb; this
//! test covers the non-display half of the launch path on every platform.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_ui::project::{Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, Rect};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Unique temp project root, removed on drop.
struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "icstudio-ui-launch-{}-{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("create temp project root");
        TempRoot(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn oracle_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("oracle")
}

/// A temp project root holding the recorded M1 final snapshot.
fn project_root() -> TempRoot {
    let root = TempRoot::new();
    let state = root.path().join(".icstudio");
    std::fs::create_dir_all(&state).expect("create state directory");
    std::fs::copy(
        oracle_root().join("project/expected-final.icst"),
        state.join("project.icst"),
    )
    .expect("copy project snapshot");
    root
}

fn save_schematic(root: &Path) {
    let m1 = Instance::primitive(
        "M1",
        DeviceKind::Mosfet,
        vec!["d".into(), "g".into(), "s".into(), "b".into()],
        "nmos",
    )
    .expect("M1");
    let r1 = Instance::primitive(
        "R1",
        DeviceKind::Resistor,
        vec!["out".into(), "gnd".into()],
        "10k",
    )
    .expect("R1");
    let schematic = Schematic::new("amp")
        .expect("schematic")
        .with_instance(m1)
        .expect("add M1")
        .with_instance(r1)
        .expect("add R1");
    SchematicStore::save(root, 0, &schematic).expect("save schematic");
}

fn save_layout(root: &Path) {
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 10).expect("rectangle")),
        }],
        instances: Vec::new(),
    };
    let layout = Layout {
        name: "chip".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), top)]),
    };
    LayoutStore::save_at(root, 0, &layout).expect("save layout");
}

fn save_results(root: &Path) {
    let manifest = RunManifest {
        run_id: "run1".to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 8,
        analysis: "op".to_string(),
        input_hash: "launch-smoke".to_string(),
        solver: "icstudio-reference".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let results = ResultSet::new(
        manifest,
        [Signal {
            name: "v(out)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0],
            values: vec![1.0],
        }],
    )
    .expect("result set");
    ResultStore::save(&root.join(".icstudio/results").join("run1"), &results)
        .expect("save results");
}

fn save_drc(root: &Path) {
    let directory = root.join(".icstudio/drc/run1");
    std::fs::create_dir_all(&directory).expect("create DRC run directory");
    std::fs::write(
        directory.join("report.json"),
        "{\"layout\":\"chip\",\"violations\":[],\"checkedRules\":1,\"checkedShapes\":1}",
    )
    .expect("write DRC report");
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_icstudio-ui"))
        .args(args)
        .output()
        .expect("run icstudio-ui")
}

#[test]
fn headless_binary_opens_each_design_flag() {
    let root = project_root();
    save_schematic(root.path());
    save_layout(root.path());
    save_results(root.path());
    save_drc(root.path());
    let root_text = root.path().to_str().expect("UTF-8 root");

    let cases: [(&[&str], &str); 4] = [
        (&["--schematic", "amp"], "schematic amp: 2 instance(s)"),
        (&["--layout", "chip"], "layout TOP: 1 shape(s)"),
        (&["--results", "run1"], "results run1: 1 signal(s)"),
        (&["--drc-run", "run1"], "drc run1: 0 marker(s)"),
    ];
    for (flags, expected) in cases {
        let mut args = vec!["--headless", "--project", root_text];
        args.extend_from_slice(flags);
        let output = run(&args);
        assert!(
            output.status.success(),
            "{flags:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(expected),
            "{flags:?}: expected {expected:?} in {stdout}"
        );
    }
}

#[test]
fn headless_binary_rejects_a_missing_design() {
    let root = project_root();
    let root_text = root.path().to_str().expect("UTF-8 root");
    let output = run(&[
        "--headless",
        "--project",
        root_text,
        "--schematic",
        "missing",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cannot open schematic 'missing'"),
        "{stderr}"
    );
}

#[test]
fn design_flags_require_a_project() {
    let output = run(&["--headless", "--schematic", "amp"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("require --project"), "{stderr}");
}
