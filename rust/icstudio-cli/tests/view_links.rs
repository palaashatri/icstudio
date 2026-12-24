//! `project link-view|unlink-view|links`: links project hierarchy views to
//! stored schematics and layouts, created through the CLI itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, Rect, ViewLinks};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "icstudio-cli-view-links-{label}-{}-{}-{sequence}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn run(_root: &Path, arguments: &[&str]) -> (i32, String, String) {
    let arguments: Vec<String> = arguments.iter().map(|arg| arg.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = icstudio_cli::run(&arguments, &mut out, &mut err);
    (
        status,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn run_ok(root: &Path, arguments: &[&str]) -> String {
    let (status, out, err) = run(root, arguments);
    assert_eq!(status, 0, "{arguments:?}: {err}");
    assert!(err.is_empty(), "{err}");
    out
}

/// A one-rectangle layout stored under `name` (there is no CLI layout
/// create command, so the test stores it through `LayoutStore` directly).
fn sample_layout(name: &str) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 10).unwrap()),
        }],
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    }
}

/// Creates a project with `analog/inv` and its `layout`/`schematic` views
/// entirely through CLI commands, plus one stored schematic (`inv_sch`)
/// created through the CLI.
fn project_with_hierarchy(label: &str) -> PathBuf {
    let root = unique_temp(label);
    let path = root.to_string_lossy().to_string();
    run_ok(
        &root,
        &["project", "create", "--path", &path, "--name", "demo"],
    );
    run_ok(
        &root,
        &[
            "project",
            "add-library",
            "--path",
            &path,
            "--name",
            "analog",
            "--expected-revision",
            "0",
        ],
    );
    run_ok(
        &root,
        &[
            "project",
            "add-cell",
            "--path",
            &path,
            "--library",
            "analog",
            "--name",
            "inv",
            "--expected-revision",
            "1",
        ],
    );
    run_ok(
        &root,
        &[
            "project",
            "add-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--name",
            "schematic",
            "--kind",
            "schematic",
            "--expected-revision",
            "2",
        ],
    );
    run_ok(
        &root,
        &[
            "project",
            "add-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--name",
            "layout",
            "--kind",
            "layout",
            "--expected-revision",
            "3",
        ],
    );
    run_ok(
        &root,
        &["schematic", "create", "--path", &path, "--name", "inv_sch"],
    );
    root
}

fn parse_array(out: &str) -> Vec<icstudio_platform::json::JsonValue> {
    let value = icstudio_platform::json::parse(out.trim()).expect("links JSON array");
    value.as_array().expect("top-level array").to_vec()
}

fn field<'a>(entry: &'a icstudio_platform::json::JsonValue, key: &str) -> Option<&'a str> {
    entry.get(key).and_then(|value| value.as_str())
}

#[test]
fn link_list_and_unlink_schematic_and_layout_views() {
    let root = project_with_hierarchy("link-list-unlink");
    let path = root.to_string_lossy().to_string();

    // No links yet: an empty bounded array.
    let out = run_ok(&root, &["project", "links", "--path", &path]);
    assert_eq!(parse_array(&out), Vec::new(), "{out}");

    // Link the schematic view to the CLI-created schematic.
    let out = run_ok(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "schematic",
            "--kind",
            "schematic",
            "--name",
            "inv_sch",
        ],
    );
    let linked: icstudio_platform::json::JsonValue =
        icstudio_platform::json::parse(out.trim()).expect("link JSON");
    assert_eq!(field(&linked, "library"), Some("analog"), "{out}");
    assert_eq!(field(&linked, "cell"), Some("inv"));
    assert_eq!(field(&linked, "view"), Some("schematic"));
    assert_eq!(field(&linked, "kind"), Some("schematic"));
    assert_eq!(field(&linked, "name"), Some("inv_sch"));
    assert!(root.join(".icstudio/view-links.json").is_file());

    // Link the layout view to a stored layout.
    LayoutStore::save(&root, &sample_layout("inv_layout")).unwrap();
    let out = run_ok(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "layout",
            "--kind",
            "layout",
            "--name",
            "inv_layout",
        ],
    );
    assert!(out.contains("\"kind\":\"layout\""), "{out}");
    assert!(out.contains("\"name\":\"inv_layout\""), "{out}");

    // links lists both, sorted by view name (layout before schematic).
    let out = run_ok(&root, &["project", "links", "--path", &path]);
    let entries = parse_array(&out);
    assert_eq!(entries.len(), 2, "{out}");
    assert_eq!(field(&entries[0], "view"), Some("layout"));
    assert_eq!(field(&entries[0], "kind"), Some("layout"));
    assert_eq!(field(&entries[0], "name"), Some("inv_layout"));
    assert_eq!(field(&entries[1], "view"), Some("schematic"));
    assert_eq!(field(&entries[1], "name"), Some("inv_sch"));

    // Re-linking the schematic view replaces the previous target.
    run_ok(
        &root,
        &[
            "schematic",
            "create",
            "--path",
            &path,
            "--name",
            "inv_sch_v2",
        ],
    );
    run_ok(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "schematic",
            "--kind",
            "schematic",
            "--name",
            "inv_sch_v2",
        ],
    );
    let out = run_ok(&root, &["project", "links", "--path", &path]);
    let entries = parse_array(&out);
    assert_eq!(entries.len(), 2, "{out}");
    assert_eq!(field(&entries[1], "name"), Some("inv_sch_v2"));

    // Unlink prints the removed link and leaves the other link in place.
    let out = run_ok(
        &root,
        &[
            "project",
            "unlink-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "layout",
        ],
    );
    assert!(out.contains("\"view\":\"layout\""), "{out}");
    assert!(out.contains("\"name\":\"inv_layout\""), "{out}");
    let out = run_ok(&root, &["project", "links", "--path", &path]);
    let entries = parse_array(&out);
    assert_eq!(entries.len(), 1, "{out}");
    assert_eq!(field(&entries[0], "view"), Some("schematic"));

    // Unlinking again is an error, and the stored file agrees.
    let (status, out, err) = run(
        &root,
        &[
            "project",
            "unlink-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "layout",
        ],
    );
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(
        err.contains("no view link for 'analog/inv/layout'"),
        "{err}"
    );
    let stored = ViewLinks::load(&root).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored
            .get("analog", "inv", "schematic")
            .map(|link| link.name.as_str()),
        Some("inv_sch_v2")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn unknown_view_and_unknown_target_are_errors_and_store_nothing() {
    let root = project_with_hierarchy("errors");
    let path = root.to_string_lossy().to_string();

    // Unknown hierarchy view.
    let (status, out, err) = run(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "missing_view",
            "--kind",
            "schematic",
            "--name",
            "inv_sch",
        ],
    );
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(
        err.contains("unknown view 'analog/inv/missing_view'"),
        "{err}"
    );

    // Unknown cell is named too.
    let (status, _, err) = run(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "missing_cell",
            "--view",
            "schematic",
            "--kind",
            "schematic",
            "--name",
            "inv_sch",
        ],
    );
    assert_eq!(status, 1);
    assert!(err.contains("unknown cell 'analog/missing_cell'"), "{err}");

    // Known view, unknown schematic target.
    let (status, out, err) = run(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "schematic",
            "--kind",
            "schematic",
            "--name",
            "missing_sch",
        ],
    );
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("unknown schematic 'missing_sch'"), "{err}");
    assert!(err.contains("inv_sch"), "{err}");

    // Known view, unknown layout target.
    let (status, _, err) = run(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "layout",
            "--kind",
            "layout",
            "--name",
            "missing_layout",
        ],
    );
    assert_eq!(status, 1);
    assert!(err.contains("unknown layout 'missing_layout'"), "{err}");

    // Unknown kind is a usage error.
    let (status, _, err) = run(
        &root,
        &[
            "project",
            "link-view",
            "--path",
            &path,
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "schematic",
            "--kind",
            "bogus",
            "--name",
            "inv_sch",
        ],
    );
    assert_eq!(status, 1);
    assert!(err.contains("unknown link kind 'bogus'"), "{err}");

    // None of the failures persisted a link.
    assert!(ViewLinks::load(&root).unwrap().is_empty());
    let out = run_ok(&root, &["project", "links", "--path", &path]);
    assert_eq!(parse_array(&out), Vec::new(), "{out}");

    let _ = std::fs::remove_dir_all(root);
}

/// Contention: `link-view` acquires the public project commit lock
/// (`icstudio_command::project_commit_lock`) after validation and
/// holds it across the authoritative view-links load-modify-save,
/// so it stays pending in lock acquisition while another holder
/// owns the lock and then completes with the correct stored link
/// once the holder releases. Channel-synchronized exactly like
/// `attach_library_technology_waits_for_commit_lock` in
/// `project_manager.rs` (including why the 30 s lock-timeout path
/// is not exercised from the CLI: the injectable-timeout seam in
/// `icstudio-command` is private).
#[test]
fn link_view_waits_for_commit_lock() {
    let root = project_with_hierarchy("link-lock-contention");
    let path = root.to_string_lossy().to_string();

    let (acquired_tx, acquired_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let holder_root = root.clone();
    let holder = std::thread::spawn(move || {
        let _guard =
            icstudio_command::project_commit_lock(&holder_root).expect("holder acquires lock");
        acquired_tx.send(()).expect("signal acquired");
        let _ = release_rx.recv();
    });
    acquired_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("holder acquired the commit lock");

    let linker_path = path.clone();
    let (result_tx, result_rx) = std::sync::mpsc::channel::<(i32, String, String)>();
    let linker = std::thread::spawn(move || {
        let arguments: Vec<String> = [
            "project",
            "link-view",
            "--path",
            linker_path.as_str(),
            "--library",
            "analog",
            "--cell",
            "inv",
            "--view",
            "schematic",
            "--kind",
            "schematic",
            "--name",
            "inv_sch",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = icstudio_cli::run(&arguments, &mut out, &mut err);
        let _ = result_tx.send((
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        ));
    });

    // While the holder owns the lock the linker must stay pending
    // in its lock acquisition (bounded wait; released well within
    // the lock's 30 s stale-steal threshold).
    assert!(
        matches!(
            result_rx.recv_timeout(std::time::Duration::from_secs(2)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ),
        "link-view completed while the commit lock was held"
    );

    release_tx.send(()).expect("release holder");
    let (status, out, err) = result_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("link-view completes after the holder releases");
    assert_eq!(status, 0, "{err}");
    assert!(err.is_empty(), "{err}");
    assert!(out.contains("\"name\":\"inv_sch\""), "{out}");
    let stored = ViewLinks::load(&root).unwrap();
    assert_eq!(
        stored
            .get("analog", "inv", "schematic")
            .map(|link| link.name.as_str()),
        Some("inv_sch")
    );
    holder.join().expect("holder thread");
    linker.join().expect("linker thread");

    let _ = std::fs::remove_dir_all(root);
}
