//! Semantic project diffs, independent branches, and deterministic review
//! packages.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_project::{
    ObjectId, Project, ProjectBranch, ProjectDiff, ProjectSnapshot, ProjectStore, ReviewPackage,
    Revision,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

const ID: ObjectId = ObjectId::new(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-project-collaboration-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// Hierarchy spec: library -> cells -> view names.
type Spec<'a> = &'a [(&'a str, &'a [(&'a str, &'a [&'a str])])];

fn project(spec: Spec<'_>) -> Project {
    let mut project = Project::restore(ID, "demo", Revision(0), BTreeMap::new()).unwrap();
    for (library, cells) in spec {
        project = project.with_library_added(*library).unwrap();
        for (cell, views) in *cells {
            project = project.with_cell_added(library, *cell).unwrap();
            for view in *views {
                project = project
                    .with_view_added(library, cell, *view, *view)
                    .unwrap();
            }
        }
    }
    project
}

fn snapshot(revision: u64, spec: Spec<'_>) -> ProjectSnapshot {
    project(spec).with_revision(Revision(revision)).snapshot()
}

const BASE: Spec<'static> = &[
    ("analog", &[("inv", &["schematic", "layout"])]),
    ("legacy", &[("old", &["schematic"])]),
];

const CHANGED: Spec<'static> = &[
    (
        "analog",
        &[("inv", &["schematic"]), ("nand", &["schematic"])],
    ),
    ("digital", &[("dff", &["schematic"])]),
];

#[test]
fn diff_reports_added_and_removed_entries_deterministically() {
    let before = snapshot(3, BASE);
    let after = snapshot(9, CHANGED);
    let diff = ProjectDiff::between(&before, &after);

    assert_eq!(diff.libraries_added, ["digital"]);
    assert_eq!(diff.libraries_removed, ["legacy"]);
    assert_eq!(
        diff.cells_added,
        [
            ("analog".to_string(), "nand".to_string()),
            ("digital".to_string(), "dff".to_string())
        ]
    );
    assert_eq!(
        diff.cells_removed,
        [("legacy".to_string(), "old".to_string())]
    );
    assert_eq!(
        diff.views_added,
        [
            (
                "analog".to_string(),
                "nand".to_string(),
                "schematic".to_string()
            ),
            (
                "digital".to_string(),
                "dff".to_string(),
                "schematic".to_string()
            )
        ]
    );
    assert_eq!(
        diff.views_removed,
        [
            (
                "analog".to_string(),
                "inv".to_string(),
                "layout".to_string()
            ),
            (
                "legacy".to_string(),
                "old".to_string(),
                "schematic".to_string()
            )
        ]
    );
    assert!(!diff.is_empty());
    assert_eq!(diff.len(), 9);

    // Computing twice yields byte-identical canonical forms.
    let again = ProjectDiff::between(&before, &after);
    assert_eq!(diff, again);
    assert_eq!(diff.to_json(), again.to_json());
    assert_eq!(diff.to_text(), again.to_text());
    assert_eq!(
        diff.to_json(),
        "{\"librariesAdded\":[\"digital\"],\"librariesRemoved\":[\"legacy\"],\
\"cellsAdded\":[[\"analog\",\"nand\"],[\"digital\",\"dff\"]],\
\"cellsRemoved\":[[\"legacy\",\"old\"]],\
\"viewsAdded\":[[\"analog\",\"nand\",\"schematic\"],[\"digital\",\"dff\",\"schematic\"]],\
\"viewsRemoved\":[[\"analog\",\"inv\",\"layout\"],[\"legacy\",\"old\",\"schematic\"]]}"
    );
    assert_eq!(
        diff.to_text(),
        "library + digital\n\
library - legacy\n\
cell + analog/nand\n\
cell + digital/dff\n\
cell - legacy/old\n\
view + analog/nand/schematic\n\
view + digital/dff/schematic\n\
view - analog/inv/layout\n\
view - legacy/old/schematic"
    );

    // The reverse diff reports the mirrored entries.
    let reverse = ProjectDiff::between(&after, &before);
    assert_eq!(reverse.libraries_added, diff.libraries_removed);
    assert_eq!(reverse.libraries_removed, diff.libraries_added);
    assert_eq!(reverse.cells_added, diff.cells_removed);
    assert_eq!(reverse.views_added, diff.views_removed);
}

#[test]
fn diff_ignores_revision_only_changes_and_identical_hierarchies() {
    let first = snapshot(1, BASE);
    let second = snapshot(7, BASE);
    let diff = ProjectDiff::between(&first, &second);
    assert!(diff.is_empty());
    assert_eq!(diff.len(), 0);
    assert_eq!(
        diff.to_json(),
        "{\"librariesAdded\":[],\"librariesRemoved\":[],\"cellsAdded\":[],\"cellsRemoved\":[],\"viewsAdded\":[],\"viewsRemoved\":[]}"
    );
    assert_eq!(diff.to_text(), "");
    assert!(ProjectDiff::default().is_empty());
}

#[test]
fn branches_are_independent_copies_with_compare() {
    let root = unique_temp();
    let mut store = ProjectStore::create(&root, "demo", ID).unwrap();
    let main = project(BASE);
    store.save(main.clone()).unwrap();

    let branch = ProjectBranch::create(&root, "explore").unwrap();
    assert_eq!(branch.name(), "explore");
    assert_eq!(branch.snapshot(), &main.snapshot());
    assert_eq!(ProjectBranch::list(&root).unwrap(), ["explore"]);
    assert_eq!(ProjectBranch::open(&root, "explore").unwrap(), branch);

    // Advancing the main project does not move the branch.
    let advanced = main
        .with_library_added("digital")
        .unwrap()
        .with_revision(Revision(1));
    store.save(advanced.clone()).unwrap();
    assert_eq!(
        ProjectBranch::open(&root, "explore").unwrap().snapshot(),
        &main.snapshot()
    );
    let second = ProjectBranch::create(&root, "later").unwrap();
    assert_eq!(second.snapshot(), &advanced.snapshot());
    assert_eq!(ProjectBranch::list(&root).unwrap(), ["explore", "later"]);

    let diff = ProjectBranch::compare(&root, "explore", "later").unwrap();
    assert_eq!(diff.libraries_added, ["digital"]);
    assert!(diff.libraries_removed.is_empty());
    let reverse = ProjectBranch::compare(&root, "later", "explore").unwrap();
    assert_eq!(reverse.libraries_removed, ["digital"]);

    // Duplicate and unsafe names are rejected.
    assert!(ProjectBranch::create(&root, "explore").is_err());
    assert!(ProjectBranch::create(&root, "bad/name").is_err());
    assert!(ProjectBranch::create(&root, "..").is_err());
    assert!(ProjectBranch::open(&root, "missing").is_err());
    assert!(ProjectBranch::compare(&root, "explore", "missing").is_err());

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn review_package_is_deterministic_and_carries_the_manifest() {
    let root = unique_temp();
    let mut store = ProjectStore::create(&root, "demo", ID).unwrap();
    store.save(project(BASE)).unwrap();
    ProjectBranch::create(&root, "before").unwrap();
    store
        .save(project(CHANGED).with_revision(Revision(1)))
        .unwrap();
    ProjectBranch::create(&root, "after").unwrap();

    let manifest = ReviewPackage::create(&root, "r1", "before", "after", "please review").unwrap();
    assert_eq!(manifest.id(), "r1");
    assert_eq!(manifest.branch_a(), "before");
    assert_eq!(manifest.branch_b(), "after");
    assert_eq!(manifest.notes(), "please review");
    assert_eq!(
        manifest.diff(),
        &ProjectBranch::compare(&root, "before", "after").unwrap()
    );
    assert_eq!(manifest.content_hash().len(), 16);
    assert!(
        manifest
            .content_hash()
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    );
    // The hash is the FNV-1a-64 of the documented payload.
    assert_eq!(
        manifest.content_hash(),
        icstudio_project::content_hash(manifest.hash_payload().as_bytes())
    );

    let directory = ReviewPackage::directory(&root, "r1").unwrap();
    let manifest_text = std::fs::read_to_string(directory.join("manifest.json")).unwrap();
    assert_eq!(manifest_text, manifest.to_json());
    assert!(manifest_text.contains("\"branchA\":\"before\""));
    assert!(manifest_text.contains("\"branchB\":\"after\""));
    assert!(manifest_text.contains("\"notes\":\"please review\""));
    assert!(manifest_text.contains(&format!("\"contentHash\":\"{}\"", manifest.content_hash())));
    assert_eq!(
        std::fs::read_to_string(directory.join("project.diff.json")).unwrap(),
        manifest.diff().to_json()
    );
    let before_summary = ProjectBranch::open(&root, "before").unwrap().summary_json();
    assert_eq!(
        std::fs::read_to_string(directory.join("branch-a.json")).unwrap(),
        before_summary
    );

    // Recreating the same package after removal is byte-identical.
    let first_bytes: Vec<(String, Vec<u8>)> = [
        "manifest.json",
        "project.diff.json",
        "branch-a.json",
        "branch-b.json",
    ]
    .iter()
    .map(|name| {
        (
            name.to_string(),
            std::fs::read(directory.join(name)).unwrap(),
        )
    })
    .collect();
    std::fs::remove_dir_all(&directory).unwrap();
    let again = ReviewPackage::create(&root, "r1", "before", "after", "please review").unwrap();
    assert_eq!(again, manifest);
    for (name, bytes) in first_bytes {
        assert_eq!(std::fs::read(directory.join(name)).unwrap(), bytes);
    }

    // Existing ids, unknown branches, and unsafe ids are rejected.
    assert!(ReviewPackage::create(&root, "r1", "before", "after", "").is_err());
    assert!(ReviewPackage::create(&root, "r2", "before", "missing", "").is_err());
    assert!(ReviewPackage::create(&root, "bad/id", "before", "after", "").is_err());

    let _ = std::fs::remove_dir_all(root);
}
