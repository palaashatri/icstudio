//! `project copy-library|rename-library|delete-library|copy-cell|
//! rename-cell|delete-cell|rename-view|delete-view|copy-view` and `project
//! attach-library-technology|detach-library-technology|
//! library-technology`: manager operations and per-library technology
//! assignments, created and asserted through the CLI itself (plus the
//! landed `LibraryTechnologies` registry reads).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_platform::json::JsonValue;
use icstudio_project::{LibraryTechnologies, ProjectStore, TechnologyStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "icstudio-cli-project-manager-{label}-{}-{}-{sequence}",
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

fn run(arguments: &[&str]) -> (i32, String, String) {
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

fn run_ok(arguments: &[&str]) -> String {
    let (status, out, err) = run(arguments);
    assert_eq!(status, 0, "{arguments:?}: {err}");
    assert!(err.is_empty(), "{err}");
    out
}

fn parse(out: &str) -> JsonValue {
    icstudio_platform::json::parse(out.trim()).expect("JSON output")
}

/// The revision printed by a successful project mutation summary.
fn revision_of(out: &str) -> u64 {
    u64::try_from(
        parse(out)
            .get("revision")
            .and_then(JsonValue::as_i64)
            .expect("summary revision"),
    )
    .expect("non-negative revision")
}

const MINIMAL_LEF: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
END via1
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
  END
END INVX1
END LIBRARY
"#;

/// Stores `name` as a technology through `TechnologyStore` directly
/// (there is no lighter CLI spelling in this fixture's path, and the
/// store write is the same one `technology import` performs).
fn store_technology(root: &Path, name: &str) {
    let library = icstudio_project::parse_lef(MINIMAL_LEF).expect("parse LEF fixture");
    TechnologyStore::save_new(root, name, &library).expect("store technology fixture");
}

/// Creates a project with `analog/inv` and its `schematic`/`layout`
/// views entirely through CLI commands, plus one stored schematic
/// (`inv_sch`) created through the CLI. Returns the root and the
/// current revision (4: create, add-library, add-cell, two add-views).
fn project_with_hierarchy(label: &str) -> (PathBuf, u64) {
    let root = unique_temp(label);
    let path = root.to_string_lossy().to_string();
    run_ok(&["project", "create", "--path", &path, "--name", "demo"]);
    let mut revision = 0u64;
    for step in [
        vec![
            "project",
            "add-library",
            "--path",
            &path,
            "--name",
            "analog",
        ],
        vec![
            "project",
            "add-cell",
            "--path",
            &path,
            "--library",
            "analog",
            "--name",
            "inv",
        ],
        vec![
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
        ],
        vec![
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
        ],
    ] {
        let expected = revision.to_string();
        let mut arguments = step;
        arguments.push("--expected-revision");
        arguments.push(&expected);
        let out = run_ok(&arguments);
        revision = revision_of(&out);
    }
    run_ok(&["schematic", "create", "--path", &path, "--name", "inv_sch"]);
    (root, revision)
}

fn link_schematic_view(root: &Path) {
    let path = root.to_string_lossy().to_string();
    run_ok(&[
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
    ]);
}

fn links(root: &Path) -> Vec<JsonValue> {
    let path = root.to_string_lossy().to_string();
    let out = run_ok(&["project", "links", "--path", &path]);
    parse(&out).as_array().expect("links array").to_vec()
}

fn field<'a>(entry: &'a JsonValue, key: &str) -> Option<&'a str> {
    entry.get(key).and_then(JsonValue::as_str)
}

fn is_true(entry: &JsonValue, key: &str) -> bool {
    matches!(entry.get(key), Some(JsonValue::Bool(true)))
}

fn is_false(entry: &JsonValue, key: &str) -> bool {
    matches!(entry.get(key), Some(JsonValue::Bool(false)))
}

fn is_null(entry: &JsonValue, key: &str) -> bool {
    matches!(entry.get(key), Some(JsonValue::Null))
}

/// Bytes of the three persisted files a manager operation may touch
/// (`None` when absent), for byte-compare "nothing written" asserts.
fn persisted_bytes(root: &Path) -> [Option<Vec<u8>>; 3] {
    let read = |name: &str| std::fs::read(root.join(".icstudio").join(name)).ok();
    [
        read("project.icst"),
        read("view-links.json"),
        read("library-technology.json"),
    ]
}

#[test]
fn rename_library_rekeys_links_and_technology_registry() {
    let (root, revision) = project_with_hierarchy("rename-library");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);

    let out = run_ok(&[
        "project",
        "rename-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--new-name",
        "analog2",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"libraries\":1"), "{out}");

    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    assert!(snapshot.libraries.contains_key("analog2"), "{snapshot:?}");
    assert!(!snapshot.libraries.contains_key("analog"), "{snapshot:?}");
    assert!(snapshot.libraries["analog2"].cells.contains_key("inv"));

    let entries = links(&root);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(field(&entries[0], "library"), Some("analog2"));
    assert_eq!(field(&entries[0], "cell"), Some("inv"));
    assert_eq!(field(&entries[0], "view"), Some("schematic"));
    assert_eq!(field(&entries[0], "kind"), Some("schematic"));
    assert_eq!(field(&entries[0], "name"), Some("inv_sch"));

    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog2"), Some("tech1"));
    assert_eq!(registry.get("analog"), None);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copy_library_duplicates_links_and_technology_registry() {
    let (root, revision) = project_with_hierarchy("copy-library");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);

    let out = run_ok(&[
        "project",
        "copy-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--new-name",
        "analog_copy",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"libraries\":2"), "{out}");
    assert!(out.contains("\"cells\":2"), "{out}");
    assert!(out.contains("\"views\":4"), "{out}");

    // Both libraries carry the same link to the same stored target.
    let entries = links(&root);
    assert_eq!(entries.len(), 2, "{entries:?}");
    let libraries: Vec<Option<&str>> = entries.iter().map(|e| field(e, "library")).collect();
    assert_eq!(libraries, [Some("analog"), Some("analog_copy")]);
    for entry in &entries {
        assert_eq!(field(entry, "cell"), Some("inv"));
        assert_eq!(field(entry, "name"), Some("inv_sch"));
    }

    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), Some("tech1"));
    assert_eq!(registry.get("analog_copy"), Some("tech1"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn delete_library_refuses_non_empty_and_cascade_removes_links_and_registry() {
    let (root, revision) = project_with_hierarchy("delete-library");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);
    let before = persisted_bytes(&root);

    // Without --cascade the non-empty library is refused by name and
    // count, and nothing is written.
    let (status, out, err) = run(&[
        "project",
        "delete-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("cannot delete library 'analog'"), "{err}");
    assert!(err.contains("1 cells"), "{err}");
    assert_eq!(persisted_bytes(&root), before);

    // With --cascade the library, its links, and its registry entry go.
    let out = run_ok(&[
        "project",
        "delete-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--cascade",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"libraries\":0"), "{out}");
    assert!(links(&root).is_empty());
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        None
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn rename_cell_rekeys_links() {
    let (root, revision) = project_with_hierarchy("rename-cell");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);

    let out = run_ok(&[
        "project",
        "rename-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--new-name",
        "inv2",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");

    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    assert!(snapshot.libraries["analog"].cells.contains_key("inv2"));
    assert!(!snapshot.libraries["analog"].cells.contains_key("inv"));

    let entries = links(&root);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(field(&entries[0], "library"), Some("analog"));
    assert_eq!(field(&entries[0], "cell"), Some("inv2"));
    assert_eq!(field(&entries[0], "name"), Some("inv_sch"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn delete_cell_refuses_views_and_cascade_removes_links() {
    let (root, revision) = project_with_hierarchy("delete-cell");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    let before = persisted_bytes(&root);

    // The fixture cell has two views (schematic, layout).
    let (status, out, err) = run(&[
        "project",
        "delete-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("cannot delete cell 'analog/inv'"), "{err}");
    assert!(err.contains("2 views"), "{err}");
    assert_eq!(persisted_bytes(&root), before);
    assert_eq!(links(&root).len(), 1);

    let out = run_ok(&[
        "project",
        "delete-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--cascade",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"cells\":0"), "{out}");
    assert!(out.contains("\"views\":0"), "{out}");
    assert!(links(&root).is_empty());
    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    assert!(snapshot.libraries["analog"].cells.is_empty());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copy_cell_within_and_across_libraries_duplicates_links() {
    let (root, revision) = project_with_hierarchy("copy-cell");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);

    // Within the source library (destination defaults to it).
    let out = run_ok(&[
        "project",
        "copy-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--new-name",
        "inv_copy",
        "--expected-revision",
        &revision.to_string(),
    ]);
    let revision = revision_of(&out);
    assert_eq!(revision, 5, "{out}"); // fixture revision 4, +1

    // Across libraries via --new-library.
    let out = run_ok(&[
        "project",
        "add-library",
        "--path",
        &path,
        "--name",
        "digital",
        "--expected-revision",
        &revision.to_string(),
    ]);
    let revision = revision_of(&out);
    let out = run_ok(&[
        "project",
        "copy-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--new-name",
        "inv",
        "--new-library",
        "digital",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"cells\":3"), "{out}");

    // Every copy carries the same link to the same stored target.
    let entries = links(&root);
    assert_eq!(entries.len(), 3, "{entries:?}");
    let keys: Vec<(Option<&str>, Option<&str>)> = entries
        .iter()
        .map(|e| (field(e, "library"), field(e, "cell")))
        .collect();
    assert_eq!(
        keys,
        [
            (Some("analog"), Some("inv")),
            (Some("analog"), Some("inv_copy")),
            (Some("digital"), Some("inv")),
        ]
    );
    for entry in &entries {
        assert_eq!(field(entry, "name"), Some("inv_sch"));
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stale_revision_manager_operation_conflicts_and_writes_nothing() {
    let (root, revision) = project_with_hierarchy("stale-manager");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);
    let before = persisted_bytes(&root);

    let (status, out, err) = run(&[
        "project",
        "rename-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--new-name",
        "analog2",
        "--expected-revision",
        "0",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    // The same conflict wording the other project mutations surface.
    assert_eq!(
        err,
        format!("icstudio: revision conflict: expected 0, current {revision}\n")
    );
    assert_eq!(persisted_bytes(&root), before, "nothing was written");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn manager_operation_without_expected_revision_is_a_usage_error() {
    let (root, _revision) = project_with_hierarchy("manager-usage");
    let path = root.to_string_lossy().to_string();

    let (status, out, err) = run(&[
        "project",
        "copy-library",
        "--path",
        &path,
        "--name",
        "analog",
        "--new-name",
        "analog_copy",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(
        err.contains("mutating project command requires --expected-revision"),
        "{err}"
    );

    let (status, _, err) = run(&[
        "project",
        "rename-cell",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "inv",
        "--expected-revision",
        "4",
    ]);
    assert_eq!(status, 1);
    assert!(
        err.contains("project rename-cell requires --new-name"),
        "{err}"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn attach_library_technology_round_trip_and_unknowns_leave_registry_untouched() {
    let (root, _revision) = project_with_hierarchy("attach-tech");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    let registry_file = root.join(".icstudio/library-technology.json");
    assert!(!registry_file.exists());

    // Unknown library: named error, registry still absent.
    let (status, out, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "missing",
        "--name",
        "tech1",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("library 'missing' does not exist"), "{err}");
    assert!(!registry_file.exists());

    // Unknown technology: named error, registry still absent.
    let (status, out, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "missingtech",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("unknown technology 'missingtech'"), "{err}");
    assert!(!registry_file.exists());

    // Round trip.
    let out = run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);
    let attached = parse(&out);
    assert_eq!(field(&attached, "library"), Some("analog"), "{out}");
    // Additive `cell` field: `null` for the library rung.
    assert!(is_null(&attached, "cell"), "{out}");
    assert_eq!(field(&attached, "technology"), Some("tech1"));
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        Some("tech1")
    );

    // A later unknown-technology failure leaves the stored bytes alone.
    let before = std::fs::read(&registry_file).unwrap();
    let (status, _, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "missingtech",
    ]);
    assert_eq!(status, 1);
    assert!(err.contains("unknown technology 'missingtech'"), "{err}");
    assert_eq!(std::fs::read(&registry_file).unwrap(), before);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn detach_library_technology_is_idempotent() {
    let (root, _revision) = project_with_hierarchy("detach-tech");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);

    let out = run_ok(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let detached = parse(&out);
    assert_eq!(field(&detached, "library"), Some("analog"), "{out}");
    // Additive `cell` field: `null` for the library rung.
    assert!(is_null(&detached, "cell"), "{out}");
    assert!(is_null(&detached, "technology"), "{out}");
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        None
    );

    // Detaching again succeeds identically and does not rewrite the file.
    let registry_file = root.join(".icstudio/library-technology.json");
    let before = std::fs::read(&registry_file).unwrap();
    let out = run_ok(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    assert!(is_null(&parse(&out), "cell"), "{out}");
    assert!(is_null(&parse(&out), "technology"), "{out}");
    assert_eq!(std::fs::read(&registry_file).unwrap(), before);

    // Unknown library is still a named error.
    let (status, out, err) = run(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "missing",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("library 'missing' does not exist"), "{err}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn library_technology_show_attached_unattached_missing_and_all() {
    let (root, revision) = project_with_hierarchy("show-tech");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    store_technology(&root, "tech2");

    // Unattached known library: technology null, exists false.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "library"), Some("analog"), "{out}");
    // Additive `cell` field: `null` for the library rung.
    assert!(is_null(&shown, "cell"), "{out}");
    assert!(is_null(&shown, "technology"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");

    // All-entries listing of an empty registry.
    let out = run_ok(&["project", "library-technology", "--path", &path]);
    let listed = parse(&out);
    assert_eq!(
        listed
            .get("libraries")
            .and_then(JsonValue::as_array)
            .unwrap()
            .len(),
        0,
        "{out}"
    );

    // Attach `analog` -> tech1, add `digital`, attach it -> tech2.
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);
    let out = run_ok(&[
        "project",
        "add-library",
        "--path",
        &path,
        "--name",
        "digital",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "digital",
        "--name",
        "tech2",
    ]);

    // Attached single: technology name, exists true.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let shown = parse(&out);
    assert!(is_null(&shown, "cell"), "{out}");
    assert_eq!(field(&shown, "technology"), Some("tech1"), "{out}");
    assert!(is_true(&shown, "exists"), "{out}");

    // All entries, sorted by library, each in the single-entry shape.
    let out = run_ok(&["project", "library-technology", "--path", &path]);
    let listed = parse(&out);
    let entries = listed
        .get("libraries")
        .and_then(JsonValue::as_array)
        .expect("libraries array");
    assert_eq!(entries.len(), 2, "{out}");
    assert_eq!(field(&entries[0], "library"), Some("analog"));
    assert!(is_null(&entries[0], "cell"), "{out}");
    assert_eq!(field(&entries[0], "technology"), Some("tech1"));
    assert!(is_true(&entries[0], "exists"));
    assert_eq!(field(&entries[1], "library"), Some("digital"));
    assert!(is_null(&entries[1], "cell"), "{out}");
    assert_eq!(field(&entries[1], "technology"), Some("tech2"));
    assert!(is_true(&entries[1], "exists"));

    // Missing-tech: remove the stored tech1 LEF; the assignment still
    // reports its name, with exists false (single and list alike).
    let tech1_path = TechnologyStore::path(&root, "tech1").unwrap();
    std::fs::remove_file(&tech1_path).unwrap();
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "technology"), Some("tech1"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");
    let out = run_ok(&["project", "library-technology", "--path", &path]);
    let listed = parse(&out);
    let entries = listed
        .get("libraries")
        .and_then(JsonValue::as_array)
        .expect("libraries array");
    assert!(is_false(&entries[0], "exists"), "{out}");
    assert!(is_true(&entries[1], "exists"), "{out}");

    // Unknown library single show: unattached shape, no error.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "missing",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "library"), Some("missing"), "{out}");
    assert!(is_null(&shown, "cell"), "{out}");
    assert!(is_null(&shown, "technology"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn attach_cell_technology_round_trip_and_show() {
    let (root, _revision) = project_with_hierarchy("attach-cell-tech");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    store_technology(&root, "tech2");
    let registry_file = root.join(".icstudio/library-technology.json");

    // Attach the per-cell rung for `analog/inv`.
    let out = run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "tech1",
    ]);
    let attached = parse(&out);
    assert_eq!(field(&attached, "library"), Some("analog"), "{out}");
    assert_eq!(field(&attached, "cell"), Some("inv"), "{out}");
    assert_eq!(field(&attached, "technology"), Some("tech1"), "{out}");

    // The persisted registry file is v2 and carries the cell entry.
    let text = std::fs::read_to_string(&registry_file).unwrap();
    assert!(text.contains("\"schemaVersion\": 2"), "{text}");
    assert!(text.contains("\"cell\": \"inv\""), "{text}");
    assert!(text.contains("\"library\": \"analog\""), "{text}");
    assert!(text.contains("\"technology\": \"tech1\""), "{text}");

    // The cell rung is set; the library rung stays unassigned.
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get_cell("analog", "inv"), Some("tech1"));
    assert_eq!(registry.get("analog"), None);

    // Show with --cell reads back the cell rung entry shape.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "library"), Some("analog"), "{out}");
    assert_eq!(field(&shown, "cell"), Some("inv"), "{out}");
    assert_eq!(field(&shown, "technology"), Some("tech1"), "{out}");
    assert!(is_true(&shown, "exists"), "{out}");

    // Single show without --cell is the (unassigned) library rung.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let shown = parse(&out);
    assert!(is_null(&shown, "cell"), "{out}");
    assert!(is_null(&shown, "technology"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");

    // List shows the one cell entry.
    let out = run_ok(&["project", "library-technology", "--path", &path]);
    let entries = parse(&out)
        .get("libraries")
        .and_then(JsonValue::as_array)
        .expect("libraries array")
        .to_vec();
    assert_eq!(entries.len(), 1, "{out}");
    assert_eq!(field(&entries[0], "cell"), Some("inv"), "{out}");
    assert_eq!(field(&entries[0], "technology"), Some("tech1"), "{out}");
    assert!(is_true(&entries[0], "exists"), "{out}");

    // Attaching the library rung afterwards leaves the cell rung
    // intact; the list orders the library rung (`cell: null`) first.
    let out = run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech2",
    ]);
    assert!(is_null(&parse(&out), "cell"), "{out}");
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), Some("tech2"));
    assert_eq!(registry.get_cell("analog", "inv"), Some("tech1"));
    let out = run_ok(&["project", "library-technology", "--path", &path]);
    let entries = parse(&out)
        .get("libraries")
        .and_then(JsonValue::as_array)
        .expect("libraries array")
        .to_vec();
    assert_eq!(entries.len(), 2, "{out}");
    assert!(is_null(&entries[0], "cell"), "{out}");
    assert_eq!(field(&entries[0], "technology"), Some("tech2"), "{out}");
    assert_eq!(field(&entries[1], "cell"), Some("inv"), "{out}");
    assert_eq!(field(&entries[1], "technology"), Some("tech1"), "{out}");

    // Show is read-only: an unknown cell shows the unattached shape.
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "missing",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "cell"), Some("missing"), "{out}");
    assert!(is_null(&shown, "technology"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");

    // `--cell` without `--library` is a usage error.
    let (status, out, err) = run(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--cell",
        "inv",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(err.contains("--cell requires --library"), "{err}");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn detach_cell_technology_clears_only_the_cell_rung() {
    let (root, _revision) = project_with_hierarchy("detach-cell-tech");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    store_technology(&root, "tech2");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--name",
        "tech1",
    ]);
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "tech2",
    ]);

    let out = run_ok(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
    ]);
    let detached = parse(&out);
    assert_eq!(field(&detached, "library"), Some("analog"), "{out}");
    assert_eq!(field(&detached, "cell"), Some("inv"), "{out}");
    assert!(is_null(&detached, "technology"), "{out}");

    // Only the cell rung is cleared; the library entry is intact.
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), Some("tech1"));
    assert_eq!(registry.get_cell("analog", "inv"), None);
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "cell"), Some("inv"), "{out}");
    assert!(is_null(&shown, "technology"), "{out}");
    assert!(is_false(&shown, "exists"), "{out}");
    let out = run_ok(&[
        "project",
        "library-technology",
        "--path",
        &path,
        "--library",
        "analog",
    ]);
    let shown = parse(&out);
    assert_eq!(field(&shown, "technology"), Some("tech1"), "{out}");
    assert!(is_true(&shown, "exists"), "{out}");

    // Detaching the cell again is idempotent and rewrites nothing.
    let registry_file = root.join(".icstudio/library-technology.json");
    let before = std::fs::read(&registry_file).unwrap();
    let out = run_ok(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
    ]);
    assert_eq!(field(&parse(&out), "cell"), Some("inv"), "{out}");
    assert_eq!(std::fs::read(&registry_file).unwrap(), before);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cell_attach_and_detach_unknowns_leave_registry_untouched() {
    let (root, _revision) = project_with_hierarchy("cell-tech-unknowns");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");
    run_ok(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "tech1",
    ]);
    let registry_file = root.join(".icstudio/library-technology.json");
    let before = std::fs::read(&registry_file).unwrap();
    let assert_untouched = |status: i32, out: &str, err: &str| {
        assert_eq!(status, 1, "{err}");
        assert!(out.is_empty(), "{out}");
        assert_eq!(
            std::fs::read(&registry_file).unwrap(),
            before,
            "registry bytes unchanged after: {err}"
        );
    };

    // Unknown cell on attach.
    let (status, out, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "missing",
        "--name",
        "tech1",
    ]);
    assert!(
        err.contains("cell 'analog/missing' does not exist"),
        "{err}"
    );
    assert_untouched(status, &out, &err);

    // Unknown library on attach (with a cell).
    let (status, out, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "missing",
        "--cell",
        "inv",
        "--name",
        "tech1",
    ]);
    assert!(err.contains("library 'missing' does not exist"), "{err}");
    assert_untouched(status, &out, &err);

    // Unknown technology on a cell attach.
    let (status, out, err) = run(&[
        "project",
        "attach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "missingtech",
    ]);
    assert!(err.contains("unknown technology 'missingtech'"), "{err}");
    assert_untouched(status, &out, &err);

    // Unknown cell on detach.
    let (status, out, err) = run(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "missing",
    ]);
    assert!(
        err.contains("cell 'analog/missing' does not exist"),
        "{err}"
    );
    assert_untouched(status, &out, &err);

    // Unknown library on detach (with a cell).
    let (status, out, err) = run(&[
        "project",
        "detach-library-technology",
        "--path",
        &path,
        "--library",
        "missing",
        "--cell",
        "inv",
    ]);
    assert!(err.contains("library 'missing' does not exist"), "{err}");
    assert_untouched(status, &out, &err);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn rename_view_rekeys_links() {
    let (root, revision) = project_with_hierarchy("rename-view");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);

    let out = run_ok(&[
        "project",
        "rename-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "sch",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"views\":2"), "{out}");

    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    let views = &snapshot.libraries["analog"].cells["inv"].views;
    assert!(views.contains_key("sch"), "{views:?}");
    assert!(!views.contains_key("schematic"), "{views:?}");
    assert_eq!(views["sch"].kind, "schematic");
    assert!(views.contains_key("layout"), "{views:?}");

    let entries = links(&root);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(field(&entries[0], "library"), Some("analog"));
    assert_eq!(field(&entries[0], "cell"), Some("inv"));
    assert_eq!(field(&entries[0], "view"), Some("sch"));
    assert_eq!(field(&entries[0], "kind"), Some("schematic"));
    assert_eq!(field(&entries[0], "name"), Some("inv_sch"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn delete_view_drops_link() {
    let (root, revision) = project_with_hierarchy("delete-view");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);

    let out = run_ok(&[
        "project",
        "delete-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"views\":1"), "{out}");

    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    let views = &snapshot.libraries["analog"].cells["inv"].views;
    assert!(!views.contains_key("schematic"), "{views:?}");
    assert!(views.contains_key("layout"), "{views:?}");
    assert!(links(&root).is_empty());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn copy_view_same_cell_and_cross_library_duplicates_links() {
    let (root, revision) = project_with_hierarchy("copy-view");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);

    // Same cell (destination defaults to the source library and cell).
    let out = run_ok(&[
        "project",
        "copy-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "schematic_copy",
        "--expected-revision",
        &revision.to_string(),
    ]);
    let revision = revision_of(&out);
    assert_eq!(revision, 5, "{out}"); // fixture revision 4, +1
    assert!(out.contains("\"views\":3"), "{out}");

    // Destination library and cell, so the copy lands across libraries.
    let out = run_ok(&[
        "project",
        "add-library",
        "--path",
        &path,
        "--name",
        "digital",
        "--expected-revision",
        &revision.to_string(),
    ]);
    let revision = revision_of(&out);
    let out = run_ok(&[
        "project",
        "add-cell",
        "--path",
        &path,
        "--library",
        "digital",
        "--name",
        "inv",
        "--expected-revision",
        &revision.to_string(),
    ]);
    let revision = revision_of(&out);
    let out = run_ok(&[
        "project",
        "copy-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "schematic",
        "--dest-library",
        "digital",
        "--dest-cell",
        "inv",
        "--expected-revision",
        &revision.to_string(),
    ]);
    assert_eq!(revision_of(&out), revision + 1, "{out}");
    assert!(out.contains("\"libraries\":2"), "{out}");
    assert!(out.contains("\"views\":4"), "{out}");

    let snapshot = ProjectStore::open_snapshot(&root).unwrap();
    let dest_views = &snapshot.libraries["digital"].cells["inv"].views;
    assert!(dest_views.contains_key("schematic"), "{dest_views:?}");
    assert_eq!(dest_views["schematic"].kind, "schematic");

    // Every copy carries the same link to the same stored target.
    let entries = links(&root);
    assert_eq!(entries.len(), 3, "{entries:?}");
    let keys: Vec<(Option<&str>, Option<&str>, Option<&str>)> = entries
        .iter()
        .map(|e| (field(e, "library"), field(e, "cell"), field(e, "view")))
        .collect();
    assert_eq!(
        keys,
        [
            (Some("analog"), Some("inv"), Some("schematic")),
            (Some("analog"), Some("inv"), Some("schematic_copy")),
            (Some("digital"), Some("inv"), Some("schematic")),
        ]
    );
    for entry in &entries {
        assert_eq!(field(entry, "name"), Some("inv_sch"));
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stale_revision_view_operation_conflicts_and_writes_nothing() {
    let (root, revision) = project_with_hierarchy("stale-view");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    let before = persisted_bytes(&root);

    let (status, out, err) = run(&[
        "project",
        "rename-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "sch",
        "--expected-revision",
        "0",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert_eq!(
        err,
        format!("icstudio: revision conflict: expected 0, current {revision}\n")
    );
    // Snapshot and view-links (and the technology registry) are
    // byte-identical: nothing was written.
    assert_eq!(persisted_bytes(&root), before, "nothing was written");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn view_operations_unknown_names_are_named_and_write_nothing() {
    let (root, revision) = project_with_hierarchy("view-unknowns");
    let path = root.to_string_lossy().to_string();
    link_schematic_view(&root);
    let before = persisted_bytes(&root);
    let expected = revision.to_string();

    // Missing --new-name on rename-view is a usage error.
    let (status, out, err) = run(&[
        "project",
        "rename-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--expected-revision",
        &expected,
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty());
    assert!(
        err.contains("project rename-view requires --new-name"),
        "{err}"
    );

    // Unknown library / cell / view on rename-view.
    for (library, cell, view, named) in [
        (
            "missing",
            "inv",
            "schematic",
            "library 'missing' does not exist",
        ),
        (
            "analog",
            "missing",
            "schematic",
            "cell 'analog/missing' does not exist",
        ),
        (
            "analog",
            "inv",
            "missing",
            "view 'analog/inv/missing' does not exist",
        ),
    ] {
        let (status, out, err) = run(&[
            "project",
            "rename-view",
            "--path",
            &path,
            "--library",
            library,
            "--cell",
            cell,
            "--name",
            view,
            "--new-name",
            "sch",
            "--expected-revision",
            &expected,
        ]);
        assert_eq!(status, 1, "{err}");
        assert!(out.is_empty(), "{out}");
        assert!(err.contains(named), "{err}");
    }

    // Unknown view on delete-view and copy-view.
    let (status, out, err) = run(&[
        "project",
        "delete-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "missing",
        "--expected-revision",
        &expected,
    ]);
    assert_eq!(status, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("view 'analog/inv/missing' does not exist"),
        "{err}"
    );

    let (status, out, err) = run(&[
        "project",
        "copy-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "missing",
        "--new-name",
        "schematic_copy",
        "--expected-revision",
        &expected,
    ]);
    assert_eq!(status, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("view 'analog/inv/missing' does not exist"),
        "{err}"
    );

    // Unknown destination library / cell on copy-view.
    let (status, out, err) = run(&[
        "project",
        "copy-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "schematic",
        "--dest-library",
        "missing",
        "--dest-cell",
        "inv",
        "--expected-revision",
        &expected,
    ]);
    assert_eq!(status, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("library 'missing' does not exist"), "{err}");

    let (status, out, err) = run(&[
        "project",
        "copy-view",
        "--path",
        &path,
        "--library",
        "analog",
        "--cell",
        "inv",
        "--name",
        "schematic",
        "--new-name",
        "schematic_copy",
        "--dest-library",
        "analog",
        "--dest-cell",
        "missing",
        "--expected-revision",
        &expected,
    ]);
    assert_eq!(status, 1, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains("cell 'analog/missing' does not exist"),
        "{err}"
    );

    assert_eq!(persisted_bytes(&root), before, "nothing was written");

    let _ = std::fs::remove_dir_all(root);
}

/// Contention: `attach-library-technology` acquires the public
/// project commit lock (`icstudio_command::project_commit_lock`)
/// after validation and holds it across its registry
/// load-modify-save, so it stays pending in lock acquisition while
/// another holder owns the lock and then completes with the correct
/// registry once the holder releases. Synchronization is
/// channel-based (the holder signals acquisition; the attacher's
/// result is awaited with a timeout asserting it remains pending
/// while held), so the only timing assumption is that a
/// lock-respecting attacher cannot finish within the pending
/// window; the holder is released well within the lock's 30 s
/// stale-steal threshold.
///
/// The lock-timeout path is deliberately not tested here: the
/// public helper's 30 s poll timeout is a production constant and
/// the injectable-timeout seam (`commit_lock_with_timeouts` in
/// `icstudio-command`) is private, so exercising the timeout from
/// the CLI would require waiting out the full 30 s (or faking a
/// lock file). The timeout error itself is covered by the
/// `icstudio-command` crate's own seam tests.
#[test]
fn attach_library_technology_waits_for_commit_lock() {
    let (root, _revision) = project_with_hierarchy("attach-lock-contention");
    let path = root.to_string_lossy().to_string();
    store_technology(&root, "tech1");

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

    let attacher_path = path.clone();
    let (result_tx, result_rx) = std::sync::mpsc::channel::<(i32, String, String)>();
    let attacher = std::thread::spawn(move || {
        let arguments: Vec<String> = [
            "project",
            "attach-library-technology",
            "--path",
            attacher_path.as_str(),
            "--library",
            "analog",
            "--name",
            "tech1",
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

    // While the holder owns the lock the attacher must stay pending
    // in its lock acquisition (bounded wait).
    assert!(
        matches!(
            result_rx.recv_timeout(std::time::Duration::from_secs(2)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ),
        "attach-library-technology completed while the commit lock was held"
    );

    release_tx.send(()).expect("release holder");
    let (status, out, err) = result_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("attach completes after the holder releases");
    assert_eq!(status, 0, "{err}");
    assert!(err.is_empty(), "{err}");
    assert_eq!(field(&parse(&out), "technology"), Some("tech1"), "{out}");
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        Some("tech1")
    );
    holder.join().expect("holder thread");
    attacher.join().expect("attacher thread");

    let _ = std::fs::remove_dir_all(root);
}
