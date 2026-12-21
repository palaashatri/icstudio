//! Library/cell/view manager operations: `ManagerOperation` apply +
//! `ProjectCommand` bus path, and
//! `TransactionalProjectService::commit_manager_operation`
//! (snapshot commit + view-links / library-technology fix-ups under
//! the commit lock).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_command::{
    AddCell, AddLibrary, AddView, CommandError, CommitFailpoint, ManagerOperation, ProjectCommand,
    TransactionalProjectService,
};
use icstudio_project::{
    LibraryTechnologies, LibraryTechnologiesError, LinkKind, ObjectId, ProjectIds, ProjectStore,
    Revision, ViewLink, ViewLinks, ViewLinksError,
};

const ID: ObjectId = ObjectId::new(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn tmpdir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "icstudio-manager-{tag}-{}-{unique}-{sequence}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn boxed(command: impl ProjectCommand + 'static) -> Box<dyn ProjectCommand> {
    Box::new(command)
}

fn schematic_link(name: &str) -> ViewLink {
    ViewLink {
        kind: LinkKind::Schematic,
        name: name.to_string(),
    }
}

/// Project at revision 3: `analog/{inv{s/schematic,layout},amp{schematic}}`
/// plus `digital/nand{schematic}`, with seeded registries:
/// view-links for every view, technologies `analog -> tech_a`,
/// `digital -> tech_d`.
fn setup(tag: &str) -> (PathBuf, TransactionalProjectService) {
    let root = tmpdir(tag);
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    svc.commit(
        Revision(0),
        "setup-1",
        "agent",
        &[
            boxed(AddLibrary {
                name: "analog".into(),
            }),
            boxed(AddLibrary {
                name: "digital".into(),
            }),
        ],
        CommitFailpoint::None,
    )
    .unwrap();
    svc.commit(
        Revision(1),
        "setup-2",
        "agent",
        &[
            boxed(AddCell {
                library: "analog".into(),
                name: "inv".into(),
            }),
            boxed(AddCell {
                library: "analog".into(),
                name: "amp".into(),
            }),
            boxed(AddCell {
                library: "digital".into(),
                name: "nand".into(),
            }),
        ],
        CommitFailpoint::None,
    )
    .unwrap();
    svc.commit(
        Revision(2),
        "setup-3",
        "agent",
        &[
            boxed(AddView {
                library: "analog".into(),
                cell: "inv".into(),
                name: "schematic".into(),
                kind: "schematic".into(),
            }),
            boxed(AddView {
                library: "analog".into(),
                cell: "inv".into(),
                name: "layout".into(),
                kind: "layout".into(),
            }),
            boxed(AddView {
                library: "analog".into(),
                cell: "amp".into(),
                name: "schematic".into(),
                kind: "schematic".into(),
            }),
            boxed(AddView {
                library: "digital".into(),
                cell: "nand".into(),
                name: "schematic".into(),
                kind: "schematic".into(),
            }),
        ],
        CommitFailpoint::None,
    )
    .unwrap();
    assert_eq!(svc.snapshot().revision, Revision(3));

    let snapshot = svc.snapshot();
    let mut links = ViewLinks::load(&root).unwrap();
    links
        .link(
            &snapshot,
            "analog",
            "inv",
            "schematic",
            schematic_link("inv_sch"),
        )
        .unwrap();
    links
        .link(
            &snapshot,
            "analog",
            "inv",
            "layout",
            ViewLink {
                kind: LinkKind::Layout,
                name: "inv_layout".into(),
            },
        )
        .unwrap();
    links
        .link(
            &snapshot,
            "analog",
            "amp",
            "schematic",
            schematic_link("amp_sch"),
        )
        .unwrap();
    links
        .link(
            &snapshot,
            "digital",
            "nand",
            "schematic",
            schematic_link("nand_sch"),
        )
        .unwrap();
    links.save_to(&root).unwrap();

    let mut technologies = LibraryTechnologies::load(&root).unwrap();
    technologies.set("analog", "tech_a").unwrap();
    technologies.set("digital", "tech_d").unwrap();
    technologies.save_to(&root).unwrap();

    (root, svc)
}

fn snapshot_bytes(root: &Path) -> Vec<u8> {
    std::fs::read(root.join(".icstudio/project.icst")).unwrap()
}

fn view_links_bytes(root: &Path) -> Vec<u8> {
    std::fs::read(ViewLinks::file_path(root)).unwrap()
}

fn technologies_bytes(root: &Path) -> Vec<u8> {
    std::fs::read(LibraryTechnologies::file_path(root)).unwrap()
}

fn load_links(root: &Path) -> ViewLinks {
    ViewLinks::load(root).unwrap()
}

fn load_technologies(root: &Path) -> LibraryTechnologies {
    LibraryTechnologies::load(root).unwrap()
}

#[test]
fn rename_library_happy_path_keeps_ids_and_rekeys_registries() {
    let (root, mut svc) = setup("rename-library");
    let library_id = svc.snapshot().libraries["analog"].id;
    let cell_id = svc.snapshot().libraries["analog"].cells["inv"].id;
    let view_id = svc.snapshot().libraries["analog"].cells["inv"].views["schematic"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-rename-lib",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4), "exactly one revision increment");
    let snapshot = svc.snapshot();
    assert_eq!(snapshot.revision, Revision(4));
    assert!(!snapshot.libraries.contains_key("analog"));
    let library = &snapshot.libraries["analog2"];
    assert_eq!(library.id, library_id, "rename keeps the library id");
    assert_eq!(library.cells["inv"].id, cell_id, "rename keeps cell ids");
    assert_eq!(
        library.cells["inv"].views["schematic"].id, view_id,
        "rename keeps view ids"
    );

    // View-links fix-up: rekeyed to analog2, same targets, digital untouched.
    let links = load_links(&root);
    assert_eq!(
        links
            .get("analog2", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(
        links
            .get("analog2", "amp", "schematic")
            .map(|l| l.name.as_str()),
        Some("amp_sch")
    );
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert_eq!(
        links
            .get("digital", "nand", "schematic")
            .map(|l| l.name.as_str()),
        Some("nand_sch")
    );

    // Library-technology fix-up: assignment moved, digital untouched.
    let technologies = load_technologies(&root);
    assert_eq!(technologies.get("analog"), None);
    assert_eq!(technologies.get("analog2"), Some("tech_a"));
    assert_eq!(technologies.get("digital"), Some("tech_d"));

    // Durable across reopen.
    let reopened = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(reopened.snapshot().revision, Revision(4));
    assert!(reopened.snapshot().libraries.contains_key("analog2"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_library_happy_path_rederives_ids_and_duplicates_fixups() {
    let (root, mut svc) = setup("copy-library");
    let project_id = svc.snapshot().project_id;
    let source_library_id = svc.snapshot().libraries["analog"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-copy-lib",
            "agent",
            &ManagerOperation::CopyLibrary {
                source: "analog".into(),
                new_name: "analog_copy".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    let expected_library_id = ProjectIds::derive(project_id, "library/analog_copy");
    let copied = &snapshot.libraries["analog_copy"];
    assert_eq!(copied.id, expected_library_id, "copy re-derives library id");
    assert_ne!(copied.id, source_library_id);
    let expected_cell_id = ProjectIds::derive(expected_library_id, "cell/inv");
    assert_eq!(copied.cells["inv"].id, expected_cell_id);
    assert_ne!(
        copied.cells["inv"].id,
        snapshot.libraries["analog"].cells["inv"].id
    );
    assert_eq!(
        copied.cells["inv"].views["schematic"].id,
        ProjectIds::derive(expected_cell_id, "view/schematic/schematic")
    );
    assert!(snapshot.libraries.contains_key("analog"), "source intact");

    // View-links fix-up: duplicates point at the SAME stored artifacts.
    let links = load_links(&root);
    assert_eq!(
        links.get("analog_copy", "inv", "schematic"),
        links.get("analog", "inv", "schematic")
    );
    assert_eq!(
        links
            .get("analog_copy", "amp", "schematic")
            .map(|l| l.name.as_str()),
        Some("amp_sch")
    );
    assert_eq!(links.len(), 7, "4 seeded links + 3 duplicated analog links");

    // Library-technology fix-up: copied, source assignment kept.
    let technologies = load_technologies(&root);
    assert_eq!(technologies.get("analog_copy"), Some("tech_a"));
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn delete_library_refuses_without_cascade_then_cascades_and_drops() {
    let (root, mut svc) = setup("delete-library");
    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );

    let refused = svc
        .commit_manager_operation(
            Revision(3),
            "req-del-lib-no-cascade",
            "agent",
            &ManagerOperation::DeleteLibrary {
                name: "analog".into(),
                cascade: false,
            },
        )
        .unwrap_err();
    match &refused {
        CommandError::Project(error) => {
            assert_eq!(
                error.to_string(),
                "cannot delete library 'analog': 2 cells (use cascade)"
            );
        }
        other => panic!("expected project error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0);
    assert_eq!(view_links_bytes(&root), before.1);
    assert_eq!(technologies_bytes(&root), before.2);

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-del-lib",
            "agent",
            &ManagerOperation::DeleteLibrary {
                name: "analog".into(),
                cascade: true,
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    assert!(!snapshot.libraries.contains_key("analog"));
    assert!(snapshot.libraries.contains_key("digital"));

    let links = load_links(&root);
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert_eq!(links.len(), 1, "only the digital link remains");
    assert_eq!(
        links
            .get("digital", "nand", "schematic")
            .map(|l| l.name.as_str()),
        Some("nand_sch")
    );

    let technologies = load_technologies(&root);
    assert_eq!(technologies.get("analog"), None);
    assert_eq!(technologies.get("digital"), Some("tech_d"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_cell_happy_path_rederives_and_duplicates_viewlinks_only() {
    let (root, mut svc) = setup("copy-cell");
    let technologies_before = technologies_bytes(&root);
    let dest_library_id = svc.snapshot().libraries["digital"].id;
    let source_cell_id = svc.snapshot().libraries["analog"].cells["inv"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-copy-cell",
            "agent",
            &ManagerOperation::CopyCell {
                source_library: "analog".into(),
                source_cell: "inv".into(),
                dest_library: "digital".into(),
                dest_cell: "inv_copy".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    let copied = &snapshot.libraries["digital"].cells["inv_copy"];
    let expected_cell_id = ProjectIds::derive(dest_library_id, "cell/inv_copy");
    assert_eq!(copied.id, expected_cell_id, "copy re-derives cell id");
    assert_ne!(copied.id, source_cell_id);
    assert_eq!(
        copied.views["layout"].id,
        ProjectIds::derive(expected_cell_id, "view/layout/layout")
    );
    assert_eq!(copied.views.len(), 2);
    assert!(snapshot.libraries["analog"].cells.contains_key("inv"));

    // View-links fix-up: duplicated with the same targets.
    let links = load_links(&root);
    assert_eq!(
        links.get("digital", "inv_copy", "schematic"),
        links.get("analog", "inv", "schematic")
    );
    assert_eq!(
        links
            .get("digital", "inv_copy", "layout")
            .map(|l| l.name.as_str()),
        Some("inv_layout")
    );

    // Library-technology registry is keyed by library only: unchanged,
    // and not even re-saved.
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rename_cell_happy_path_keeps_ids_and_rekeys_viewlinks() {
    let (root, mut svc) = setup("rename-cell");
    let technologies_before = technologies_bytes(&root);
    let cell_id = svc.snapshot().libraries["analog"].cells["inv"].id;
    let view_id = svc.snapshot().libraries["analog"].cells["inv"].views["layout"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-rename-cell",
            "agent",
            &ManagerOperation::RenameCell {
                library: "analog".into(),
                old_name: "inv".into(),
                new_name: "inverter".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    let cell = &snapshot.libraries["analog"].cells["inverter"];
    assert_eq!(cell.id, cell_id, "rename keeps the cell id");
    assert_eq!(cell.views["layout"].id, view_id, "rename keeps view ids");
    assert!(!snapshot.libraries["analog"].cells.contains_key("inv"));

    let links = load_links(&root);
    assert_eq!(
        links
            .get("analog", "inverter", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn delete_cell_refuses_without_cascade_then_cascades_and_drops() {
    let (root, mut svc) = setup("delete-cell");
    let technologies_before = technologies_bytes(&root);

    let refused = svc
        .commit_manager_operation(
            Revision(3),
            "req-del-cell-no-cascade",
            "agent",
            &ManagerOperation::DeleteCell {
                library: "analog".into(),
                cell_name: "inv".into(),
                cascade: false,
            },
        )
        .unwrap_err();
    match &refused {
        CommandError::Project(error) => {
            assert_eq!(
                error.to_string(),
                "cannot delete cell 'analog/inv': 2 views (use cascade)"
            );
        }
        other => panic!("expected project error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-del-cell",
            "agent",
            &ManagerOperation::DeleteCell {
                library: "analog".into(),
                cell_name: "inv".into(),
                cascade: true,
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    assert!(!snapshot.libraries["analog"].cells.contains_key("inv"));
    assert!(snapshot.libraries["analog"].cells.contains_key("amp"));

    let links = load_links(&root);
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert_eq!(links.get("analog", "inv", "layout"), None);
    assert_eq!(
        links
            .get("analog", "amp", "schematic")
            .map(|l| l.name.as_str()),
        Some("amp_sch")
    );
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stale_revision_conflicts_and_leaves_all_files_byte_identical() {
    let (root, mut svc) = setup("stale");
    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );

    let error = svc
        .commit_manager_operation(
            Revision(2),
            "req-stale",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::RevisionConflict {
            expected, current, ..
        } => {
            assert_eq!(expected, "2");
            assert_eq!(current, "3");
        }
        other => panic!("expected revision conflict, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0, "snapshot byte-identical");
    assert_eq!(
        view_links_bytes(&root),
        before.1,
        "view-links byte-identical"
    );
    assert_eq!(
        technologies_bytes(&root),
        before.2,
        "library-technology byte-identical"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn blank_request_id_and_actor_are_rejected_before_any_write() {
    let (root, mut svc) = setup("blank-manager");
    let before = snapshot_bytes(&root);
    let operation = ManagerOperation::RenameLibrary {
        old_name: "analog".into(),
        new_name: "analog2".into(),
    };
    assert!(matches!(
        svc.commit_manager_operation(Revision(3), "  ", "agent", &operation),
        Err(CommandError::Invalid(_))
    ));
    assert!(matches!(
        svc.commit_manager_operation(Revision(3), "req", "", &operation),
        Err(CommandError::Invalid(_))
    ));
    assert_eq!(snapshot_bytes(&root), before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn malformed_view_links_is_named_error_before_any_write() {
    let (root, mut svc) = setup("malformed-view-links");
    std::fs::write(ViewLinks::file_path(&root), "not json").unwrap();
    let malformed = view_links_bytes(&root);
    let snapshot_before = snapshot_bytes(&root);
    let technologies_before = technologies_bytes(&root);

    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-malformed-vl",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::ViewLinks(ViewLinksError::Invalid(message)) => {
            assert!(message.contains("invalid view-links JSON"), "{message}");
        }
        other => panic!("expected named view-links error, got {other}"),
    }
    assert!(error.to_string().contains("invalid view-links JSON"));
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), snapshot_before, "snapshot untouched");
    assert_eq!(
        view_links_bytes(&root),
        malformed,
        "malformed file untouched"
    );
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn malformed_library_technology_is_named_error_before_any_write() {
    let (root, mut svc) = setup("malformed-technology");
    std::fs::write(LibraryTechnologies::file_path(&root), "not json").unwrap();
    let snapshot_before = snapshot_bytes(&root);
    let view_links_before = view_links_bytes(&root);

    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-malformed-lt",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::LibraryTechnologies(LibraryTechnologiesError::Invalid(message)) => {
            assert!(
                message.contains("invalid library-technology JSON"),
                "{message}"
            );
        }
        other => panic!("expected named library-technology error, got {other}"),
    }
    assert_eq!(snapshot_bytes(&root), snapshot_before);
    assert_eq!(view_links_bytes(&root), view_links_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn view_link_destination_collision_aborts_in_dry_run_before_any_write() {
    let (root, mut svc) = setup("vl-collision");
    // Stale view link already sitting at the copy destination with a
    // DIFFERENT target. The snapshot op itself would succeed (there is
    // no `analog_copy` library), so only the pre-commit fix-up dry-run
    // on the cloned registry can catch this. The seeded links cannot
    // be extended via `link()` (it validates against the snapshot,
    // which has no `analog_copy`), so the file is rewritten wholesale.
    let with_stale = ViewLinks::from_json(
        "{\"schemaVersion\":1,\"links\":[\
         {\"library\":\"analog\",\"cell\":\"amp\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"amp_sch\"},\
         {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"layout\",\"kind\":\"layout\",\"name\":\"inv_layout\"},\
         {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"inv_sch\"},\
         {\"library\":\"analog_copy\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"other_sch\"},\
         {\"library\":\"digital\",\"cell\":\"nand\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"nand_sch\"}]}",
    )
    .unwrap();
    with_stale.save_to(&root).unwrap();

    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-vl-collision",
            "agent",
            &ManagerOperation::CopyLibrary {
                source: "analog".into(),
                new_name: "analog_copy".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::ViewLinks(ViewLinksError::DestinationExists(message)) => {
            assert!(
                message.contains("view link destination 'analog_copy/inv/schematic'"),
                "{message}"
            );
        }
        other => panic!("expected view-link destination error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0, "no snapshot write");
    assert_eq!(view_links_bytes(&root), before.1, "no registry write");
    assert_eq!(technologies_bytes(&root), before.2, "no registry write");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn library_technology_destination_collision_aborts_before_any_write() {
    let (root, mut svc) = setup("lt-collision");
    // Stale technology assignment at the destination, different from
    // the source's. View-links have no `analog_copy` entries, so the
    // library-technology dry-run is the one that must abort.
    let mut technologies = load_technologies(&root);
    technologies.set("analog_copy", "tech_other").unwrap();
    technologies.save_to(&root).unwrap();

    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-lt-collision",
            "agent",
            &ManagerOperation::CopyLibrary {
                source: "analog".into(),
                new_name: "analog_copy".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::LibraryTechnologies(LibraryTechnologiesError::DestinationExists(m)) => {
            assert!(
                m.contains("library technology destination library 'analog_copy'"),
                "{m}"
            );
        }
        other => panic!("expected library-technology destination error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0);
    assert_eq!(view_links_bytes(&root), before.1);
    assert_eq!(technologies_bytes(&root), before.2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn two_services_same_base_revision_second_conflicts_with_diff() {
    let (root, mut winner) = setup("two-services");
    let mut loser = TransactionalProjectService::open(&root).unwrap();

    let revision = winner
        .commit_manager_operation(
            Revision(3),
            "req-winner",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let after_winner = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );

    let error = loser
        .commit_manager_operation(
            Revision(3),
            "req-loser",
            "agent",
            &ManagerOperation::CopyLibrary {
                source: "analog".into(),
                new_name: "analog_copy".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::RevisionConflict {
            expected,
            current,
            diff,
        } => {
            assert_eq!(expected, "3");
            assert_eq!(current, "4");
            assert_eq!(diff.libraries_added, ["analog2"]);
            assert_eq!(diff.libraries_removed, ["analog"]);
            assert!(diff.cells_added.contains(&("analog2".into(), "inv".into())));
            assert!(!diff.is_empty());
        }
        other => panic!("expected revision conflict, got {other}"),
    }
    assert_eq!(snapshot_bytes(&root), after_winner.0);
    assert_eq!(view_links_bytes(&root), after_winner.1);
    assert_eq!(technologies_bytes(&root), after_winner.2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn manager_operation_apply_and_plain_commit_bus_path() {
    let (root, mut svc) = setup("bus-path");
    let project = ProjectStore::open(&root).unwrap().project().clone();

    // Inherent apply: same revision (commit paths bump exactly once),
    // rename keeps ids.
    let inv_id = project.libraries["analog"].cells["inv"].id;
    let renamed = ManagerOperation::RenameCell {
        library: "analog".into(),
        old_name: "inv".into(),
        new_name: "inverter".into(),
    }
    .apply(&project)
    .unwrap();
    assert_eq!(renamed.revision, project.revision);
    assert_eq!(renamed.libraries["analog"].cells["inverter"].id, inv_id);

    // Trait apply through a boxed dyn command agrees.
    let operation = ManagerOperation::CopyCell {
        source_library: "analog".into(),
        source_cell: "inv".into(),
        dest_library: "digital".into(),
        dest_cell: "inv_copy".into(),
    };
    let command: Box<dyn ProjectCommand> = Box::new(operation.clone());
    let copied = command.apply(&project).unwrap();
    assert!(copied.libraries["digital"].cells.contains_key("inv_copy"));

    // Plain commit() with the boxed operation: snapshot-only (one
    // revision increment), registries deliberately untouched. This is
    // the path the crash-window simulation below abuses.
    let revision = svc
        .commit(
            Revision(3),
            "req-bus",
            "agent",
            &[Box::new(operation) as Box<dyn ProjectCommand>],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    assert!(
        svc.snapshot().libraries["digital"]
            .cells
            .contains_key("inv_copy")
    );
    assert_eq!(
        load_links(&root).get("digital", "inv_copy", "schematic"),
        None
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Crash-window simulation, documented honestly:
///
/// 1. "Manually apply snapshot-only": commit a `CopyLibrary` through
///    the plain bus (`commit` with a boxed `ManagerOperation`). That
///    performs journal + snapshot save + journal retire but none of
///    step 4's registry saves — exactly the durable state a crash
///    between snapshot save and registry saves leaves behind (the
///    journal difference is immaterial: the snapshot already holds
///    revision 4).
/// 2. Assert the divergence: snapshot has `analog_copy`, registries
///    do not.
/// 3. "Rerun the fix-up path": replay step 4 with the original
///    operation's arguments on the loaded registries (the S0
///    idempotent verbs), then save. Copies skip identical
///    destinations, so the replay converges instead of duplicating.
/// 4. A second manager operation touching the replayed keys
///    (`analog_copy -> analog_moved`) then operates cleanly on the
///    converged state.
#[test]
fn crash_window_snapshot_only_then_fixup_rerun_and_next_op_converge() {
    let (root, mut svc) = setup("crash-window");

    // (1) Snapshot-only copy via the plain bus.
    svc.commit(
        Revision(3),
        "req-crash",
        "agent",
        &[boxed(ManagerOperation::CopyLibrary {
            source: "analog".into(),
            new_name: "analog_copy".into(),
        })],
        CommitFailpoint::None,
    )
    .unwrap();

    // (2) Divergence: snapshot committed, registries stale.
    assert_eq!(svc.snapshot().revision, Revision(4));
    assert!(svc.snapshot().libraries.contains_key("analog_copy"));
    assert_eq!(
        load_links(&root).get("analog_copy", "inv", "schematic"),
        None
    );
    assert_eq!(load_technologies(&root).get("analog_copy"), None);

    // (3) Replay the fix-up path with the original arguments.
    let mut links = load_links(&root);
    assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 3);
    links.save_to(&root).unwrap();
    let mut technologies = load_technologies(&root);
    assert_eq!(
        technologies.copy_library("analog", "analog_copy").unwrap(),
        1
    );
    technologies.save_to(&root).unwrap();
    // Idempotent: a second replay inserts nothing.
    let mut links = load_links(&root);
    assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 0);
    assert_eq!(
        links
            .get("analog_copy", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(load_technologies(&root).get("analog_copy"), Some("tech_a"));

    // (4) Second manager op touching the converged keys.
    let revision = svc
        .commit_manager_operation(
            Revision(4),
            "req-after-crash",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog_copy".into(),
                new_name: "analog_moved".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(5));
    let links = load_links(&root);
    assert_eq!(links.get("analog_copy", "inv", "schematic"), None);
    assert_eq!(
        links
            .get("analog_moved", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(
        links
            .get("analog", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch"),
        "original library untouched by the replay"
    );
    let technologies = load_technologies(&root);
    assert_eq!(technologies.get("analog_moved"), Some("tech_a"));
    assert_eq!(technologies.get("analog_copy"), None);
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Post-commit fix-up save failure: the view-links temp path is
/// obstructed with a directory so the atomic save fails after the
/// snapshot has committed. Expect the named post-commit error, the
/// committed snapshot in memory and on disk, the other registry
/// still saved, the journal record left for recovery to clean, and
/// convergence after clearing the obstruction and recovering (a
/// manual fix-up replay through the gated direct save refuses
/// named while the intent is still pending; recovery is the
/// supported convergence path now).
#[test]
fn fixup_save_failure_after_snapshot_commit_is_named_post_commit_error() {
    let (root, mut svc) = setup("post-commit-failure");
    let obstruction = ViewLinks::temp_path(&root);
    std::fs::create_dir_all(&obstruction).unwrap();
    let view_links_before = view_links_bytes(&root);

    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-post-commit",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::ManagerOperationCommittedButFixupsFailed { revision, message } => {
            assert_eq!(*revision, Revision(4));
            assert!(message.contains("view-links"), "{message}");
        }
        other => panic!("expected post-commit fix-up error, got {other}"),
    }
    let text = error.to_string();
    assert!(text.contains("committed at revision 4"), "{text}");
    assert!(text.contains("fix-ups failed"), "{text}");

    // Snapshot committed (memory + disk), despite the error.
    assert_eq!(svc.snapshot().revision, Revision(4));
    assert!(svc.snapshot().libraries.contains_key("analog2"));
    let reopened = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(reopened.snapshot().revision, Revision(4));
    assert!(reopened.snapshot().libraries.contains_key("analog2"));

    // The other registry was still saved; view-links stayed stale.
    assert_eq!(load_technologies(&root).get("analog2"), Some("tech_a"));
    assert_eq!(view_links_bytes(&root), view_links_before);
    assert_eq!(load_links(&root).get("analog2", "inv", "schematic"), None);

    // Journal record for revision 4 was left behind and recovery
    // (the reopen above) removed it without changing the snapshot.
    let journal = root.join(".icstudio/journal");
    let ready_left = std::fs::read_dir(&journal)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|x| x == "ready"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        ready_left, 0,
        "recovery cleaned the leftover journal record"
    );

    // Clear the obstruction. A manual fix-up replay through the
    // gated direct save now refuses named while the deferred
    // intent is still pending (its roll-forward would overwrite
    // the replay); recovery is the convergence path.
    std::fs::remove_dir_all(&obstruction).unwrap();
    let mut links = load_links(&root);
    assert_eq!(links.rename_library("analog", "analog2").unwrap(), 3);
    let error = links.save_to(&root).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("manager journal recovery pending"),
        "{error}"
    );
    assert_eq!(view_links_bytes(&root), view_links_before);

    // Recovery completes the roll-forward; the manual replay is
    // now an idempotent no-op (0 rekeyed) on the converged links.
    icstudio_command::Journal::recover(&root).unwrap();
    let mut links = load_links(&root);
    assert_eq!(links.rename_library("analog", "analog2").unwrap(), 0);
    assert_eq!(
        links
            .get("analog2", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// Seeds one per-cell technology assignment on top of the library-rung
/// assignments from `setup`.
fn seed_cell_technology(root: &Path, library: &str, cell: &str, technology: &str) {
    let mut technologies = load_technologies(root);
    technologies.set_cell(library, cell, technology).unwrap();
    technologies.save_to(root).unwrap();
}

#[test]
fn rename_cell_rekeys_per_cell_technology_entry() {
    let (root, mut svc) = setup("rename-cell-technology");
    seed_cell_technology(&root, "analog", "inv", "tech_cell");
    let cell_id = svc.snapshot().libraries["analog"].cells["inv"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-rename-cell-tech",
            "agent",
            &ManagerOperation::RenameCell {
                library: "analog".into(),
                old_name: "inv".into(),
                new_name: "inverter".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    assert_eq!(
        snapshot.libraries["analog"].cells["inverter"].id, cell_id,
        "rename keeps the cell id"
    );
    assert!(!snapshot.libraries["analog"].cells.contains_key("inv"));

    // Per-cell fix-up: the cell entry is rekeyed; the library-rung
    // entry for `analog` is a separate entry and stays intact.
    let technologies = load_technologies(&root);
    assert_eq!(
        technologies.get_cell("analog", "inverter"),
        Some("tech_cell")
    );
    assert_eq!(technologies.get_cell("analog", "inv"), None);
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    assert_eq!(technologies.get("digital"), Some("tech_d"));

    // Exact persisted bytes (sorted by (library, cell), library rung first).
    let expected = r#"{
  "schemaVersion": 2,
  "libraries": [
    {
      "library": "analog",
      "cell": null,
      "technology": "tech_a"
    },
    {
      "library": "analog",
      "cell": "inverter",
      "technology": "tech_cell"
    },
    {
      "library": "digital",
      "cell": null,
      "technology": "tech_d"
    }
  ]
}
"#;
    assert_eq!(
        technologies_bytes(&root).as_slice(),
        expected.as_bytes(),
        "library-technology file bytes"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn delete_cell_cascade_drops_per_cell_technology_entry() {
    let (root, mut svc) = setup("delete-cell-technology");
    seed_cell_technology(&root, "analog", "inv", "tech_cell");
    seed_cell_technology(&root, "analog", "amp", "tech_amp");

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-delete-cell-tech",
            "agent",
            &ManagerOperation::DeleteCell {
                library: "analog".into(),
                cell_name: "inv".into(),
                cascade: true,
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    let snapshot = svc.snapshot();
    assert!(!snapshot.libraries["analog"].cells.contains_key("inv"));
    assert!(snapshot.libraries["analog"].cells.contains_key("amp"));

    // Per-cell fix-up: only the `analog/inv` entry is dropped; the
    // library-rung entry and the sibling cell entry stay intact.
    let technologies = load_technologies(&root);
    assert_eq!(technologies.get_cell("analog", "inv"), None);
    assert_eq!(technologies.get_cell("analog", "amp"), Some("tech_amp"));
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    assert_eq!(technologies.get("digital"), Some("tech_d"));

    let expected = r#"{
  "schemaVersion": 2,
  "libraries": [
    {
      "library": "analog",
      "cell": null,
      "technology": "tech_a"
    },
    {
      "library": "analog",
      "cell": "amp",
      "technology": "tech_amp"
    },
    {
      "library": "digital",
      "cell": null,
      "technology": "tech_d"
    }
  ]
}
"#;
    assert_eq!(
        technologies_bytes(&root).as_slice(),
        expected.as_bytes(),
        "library-technology file bytes"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_cell_duplicates_per_cell_technology_and_rerun_skips_identical() {
    let (root, mut svc) = setup("copy-cell-technology");
    seed_cell_technology(&root, "analog", "inv", "tech_cell");

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-copy-cell-tech",
            "agent",
            &ManagerOperation::CopyCell {
                source_library: "analog".into(),
                source_cell: "inv".into(),
                dest_library: "digital".into(),
                dest_cell: "inv_copy".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    assert!(
        svc.snapshot().libraries["digital"]
            .cells
            .contains_key("inv_copy")
    );

    // Per-cell fix-up: the destination cell duplicates the source
    // assignment; source cell and both library-rung entries intact.
    let technologies = load_technologies(&root);
    assert_eq!(technologies.get_cell("analog", "inv"), Some("tech_cell"));
    assert_eq!(
        technologies.get_cell("digital", "inv_copy"),
        Some("tech_cell")
    );
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    assert_eq!(technologies.get("digital"), Some("tech_d"));
    assert_eq!(technologies.len(), 4);

    let expected = r#"{
  "schemaVersion": 2,
  "libraries": [
    {
      "library": "analog",
      "cell": null,
      "technology": "tech_a"
    },
    {
      "library": "analog",
      "cell": "inv",
      "technology": "tech_cell"
    },
    {
      "library": "digital",
      "cell": null,
      "technology": "tech_d"
    },
    {
      "library": "digital",
      "cell": "inv_copy",
      "technology": "tech_cell"
    }
  ]
}
"#;
    assert_eq!(
        technologies_bytes(&root).as_slice(),
        expected.as_bytes(),
        "library-technology file bytes"
    );

    // Identical-skip on rerun: replaying the cell fix-up (the crash
    // re-run path) inserts nothing and converges.
    let mut rerun = load_technologies(&root);
    assert_eq!(
        rerun
            .copy_cell("analog", "inv", "digital", "inv_copy")
            .unwrap(),
        0,
        "identical destination is skipped"
    );
    assert_eq!(rerun, technologies);
    assert_eq!(rerun.len(), 4);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cell_technology_destination_collision_aborts_before_any_write() {
    let (root, mut svc) = setup("cell-technology-collision");
    seed_cell_technology(&root, "analog", "inv", "tech_cell");
    // Stale per-cell assignment at the copy destination, different
    // from the source's. The snapshot has no `digital/inv_copy` cell
    // and view-links have no entry there, so the cell technology
    // dry-run is the one that must abort.
    seed_cell_technology(&root, "digital", "inv_copy", "tech_other");

    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-cell-tech-collision",
            "agent",
            &ManagerOperation::CopyCell {
                source_library: "analog".into(),
                source_cell: "inv".into(),
                dest_library: "digital".into(),
                dest_cell: "inv_copy".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::LibraryTechnologies(LibraryTechnologiesError::DestinationExists(m)) => {
            assert!(
                m.contains("library technology destination cell 'digital/inv_copy'"),
                "{m}"
            );
        }
        other => panic!("expected library-technology destination error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0, "no snapshot write");
    assert_eq!(view_links_bytes(&root), before.1, "no registry write");
    assert_eq!(technologies_bytes(&root), before.2, "no registry write");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rename_view_rekeys_link_and_leaves_technology_registry_untouched() {
    let (root, mut svc) = setup("rename-view");
    let technologies_before = technologies_bytes(&root);
    let view_id = svc.snapshot().libraries["analog"].cells["inv"].views["schematic"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-rename-view",
            "agent",
            &ManagerOperation::RenameView {
                library: "analog".into(),
                cell: "inv".into(),
                old_name: "schematic".into(),
                new_name: "sch".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4), "exactly one revision increment");
    let snapshot = svc.snapshot();
    assert_eq!(snapshot.revision, Revision(4));
    let views = &snapshot.libraries["analog"].cells["inv"].views;
    assert!(views.contains_key("sch"));
    assert!(!views.contains_key("schematic"));
    assert_eq!(views["sch"].id, view_id, "rename keeps the view id");
    assert_eq!(views["sch"].kind, "schematic", "rename keeps the view kind");

    // View-links fix-up: the link is rekeyed to the new view name,
    // pointing at the same stored artifact; other links untouched.
    let links = load_links(&root);
    assert_eq!(
        links.get("analog", "inv", "sch").map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert_eq!(
        links
            .get("analog", "inv", "layout")
            .map(|l| l.name.as_str()),
        Some("inv_layout")
    );
    assert_eq!(links.len(), 4);

    // The technology registry is keyed by library/cell: a view rename
    // does not affect it, and the file is not even re-saved.
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn delete_view_drops_its_link_only() {
    let (root, mut svc) = setup("delete-view");
    let technologies_before = technologies_bytes(&root);

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-delete-view",
            "agent",
            &ManagerOperation::DeleteView {
                library: "analog".into(),
                cell: "inv".into(),
                name: "layout".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4), "exactly one revision increment");
    let snapshot = svc.snapshot();
    let views = &snapshot.libraries["analog"].cells["inv"].views;
    assert!(!views.contains_key("layout"));
    assert!(views.contains_key("schematic"), "sibling view intact");

    let links = load_links(&root);
    assert_eq!(links.get("analog", "inv", "layout"), None);
    assert_eq!(
        links
            .get("analog", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(links.len(), 3);
    assert_eq!(technologies_bytes(&root), technologies_before);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copy_view_duplicates_same_artifact_and_rerun_skips_identical() {
    let (root, mut svc) = setup("copy-view");
    let technologies_before = technologies_bytes(&root);
    let dest_cell_id = svc.snapshot().libraries["digital"].cells["nand"].id;
    let source_view_id = svc.snapshot().libraries["analog"].cells["inv"].views["schematic"].id;

    let revision = svc
        .commit_manager_operation(
            Revision(3),
            "req-copy-view",
            "agent",
            &ManagerOperation::CopyView {
                source_library: "analog".into(),
                source_cell: "inv".into(),
                source_view: "schematic".into(),
                dest_library: "digital".into(),
                dest_cell: "nand".into(),
                dest_view: "layout_copy".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(4), "exactly one revision increment");
    let snapshot = svc.snapshot();
    let copied = &snapshot.libraries["digital"].cells["nand"].views["layout_copy"];
    assert_eq!(
        copied.id,
        ProjectIds::derive(dest_cell_id, "view/layout_copy/schematic"),
        "copy re-derives the view id from the destination cell"
    );
    assert_ne!(copied.id, source_view_id);
    assert_eq!(copied.kind, "schematic", "copy preserves the source kind");
    assert!(
        snapshot.libraries["analog"].cells["inv"]
            .views
            .contains_key("schematic"),
        "source intact"
    );

    // View-links fix-up: the destination duplicates the SAME stored
    // artifact as the source.
    let links = load_links(&root);
    assert_eq!(
        links.get("digital", "nand", "layout_copy"),
        links.get("analog", "inv", "schematic")
    );
    assert_eq!(
        links
            .get("digital", "nand", "layout_copy")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(links.len(), 5);
    assert_eq!(technologies_bytes(&root), technologies_before);

    // Identical-skip on rerun (the crash-replay path): replaying the
    // fix-up inserts nothing and converges.
    let mut rerun = load_links(&root);
    assert_eq!(
        rerun
            .copy_view(
                "analog",
                "inv",
                "schematic",
                "digital",
                "nand",
                "layout_copy"
            )
            .unwrap(),
        0,
        "identical destination is skipped"
    );
    assert_eq!(rerun, links);
    assert_eq!(rerun.len(), 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stale_revision_on_view_op_leaves_snapshot_and_view_links_byte_identical() {
    let (root, mut svc) = setup("stale-view");
    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );

    let error = svc
        .commit_manager_operation(
            Revision(2),
            "req-stale-view",
            "agent",
            &ManagerOperation::RenameView {
                library: "analog".into(),
                cell: "inv".into(),
                old_name: "schematic".into(),
                new_name: "sch".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::RevisionConflict {
            expected, current, ..
        } => {
            assert_eq!(expected, "2");
            assert_eq!(current, "3");
        }
        other => panic!("expected revision conflict, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert!(
        svc.snapshot().libraries["analog"].cells["inv"]
            .views
            .contains_key("schematic")
    );
    assert_eq!(snapshot_bytes(&root), before.0, "snapshot byte-identical");
    assert_eq!(
        view_links_bytes(&root),
        before.1,
        "view-links byte-identical"
    );
    assert_eq!(
        technologies_bytes(&root),
        before.2,
        "library-technology byte-identical"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rename_view_link_destination_collision_aborts_in_dry_run_before_any_write() {
    let (root, mut svc) = setup("view-collision");
    // Stale view link already sitting at the rename destination with
    // a different target. The snapshot op itself would succeed
    // (there is no `sch` view in `analog/inv`), so only the
    // pre-commit view-links fix-up dry-run on the cloned registry
    // can catch this. The seeded links cannot be extended via
    // `link()` (it validates against the snapshot, which has no
    // `sch` view), so the file is rewritten wholesale.
    let with_stale = ViewLinks::from_json(
        "{\"schemaVersion\":1,\"links\":[\
         {\"library\":\"analog\",\"cell\":\"amp\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"amp_sch\"},\
         {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"layout\",\"kind\":\"layout\",\"name\":\"inv_layout\"},\
         {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"inv_sch\"},\
         {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"sch\",\"kind\":\"schematic\",\"name\":\"other_sch\"},\
         {\"library\":\"digital\",\"cell\":\"nand\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"nand_sch\"}]}",
    )
    .unwrap();
    with_stale.save_to(&root).unwrap();

    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-view-collision",
            "agent",
            &ManagerOperation::RenameView {
                library: "analog".into(),
                cell: "inv".into(),
                old_name: "schematic".into(),
                new_name: "sch".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::ViewLinks(ViewLinksError::DestinationExists(message)) => {
            assert!(
                message.contains("view link destination view 'analog/inv/sch'"),
                "{message}"
            );
        }
        other => panic!("expected view-link destination error, got {other}"),
    }
    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0, "no snapshot write");
    assert_eq!(view_links_bytes(&root), before.1, "no registry write");
    assert_eq!(technologies_bytes(&root), before.2, "no registry write");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unknown_view_is_named_error_and_writes_nothing() {
    let (root, mut svc) = setup("unknown-view");
    let before = (
        snapshot_bytes(&root),
        view_links_bytes(&root),
        technologies_bytes(&root),
    );

    // Rename of a view that does not exist.
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-unknown-view-rename",
            "agent",
            &ManagerOperation::RenameView {
                library: "analog".into(),
                cell: "inv".into(),
                old_name: "nope".into(),
                new_name: "sch".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::Project(_)));
    assert_eq!(error.to_string(), "view 'analog/inv/nope' does not exist");

    // Delete of a view that does not exist.
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-unknown-view-delete",
            "agent",
            &ManagerOperation::DeleteView {
                library: "analog".into(),
                cell: "inv".into(),
                name: "nope".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::Project(_)));
    assert_eq!(error.to_string(), "view 'analog/inv/nope' does not exist");

    // Copy from a view that does not exist.
    let error = svc
        .commit_manager_operation(
            Revision(3),
            "req-unknown-view-copy",
            "agent",
            &ManagerOperation::CopyView {
                source_library: "analog".into(),
                source_cell: "inv".into(),
                source_view: "nope".into(),
                dest_library: "digital".into(),
                dest_cell: "nand".into(),
                dest_view: "layout_copy".into(),
            },
        )
        .unwrap_err();
    assert!(matches!(error, CommandError::Project(_)));
    assert_eq!(error.to_string(), "view 'analog/inv/nope' does not exist");

    assert_eq!(svc.snapshot().revision, Revision(3));
    assert_eq!(snapshot_bytes(&root), before.0, "no snapshot write");
    assert_eq!(view_links_bytes(&root), before.1, "no registry write");
    assert_eq!(technologies_bytes(&root), before.2, "no registry write");
    let _ = std::fs::remove_dir_all(&root);
}
