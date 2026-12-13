//! Cross-file journalling for manager operations: crash injection at
//! every durable-write boundary of `commit_manager_operation`
//! (manager intent publish, snapshot journal publish, snapshot save,
//! view-links save, library-technology save), then recovery on open.
//! After recovery the operation must be either fully applied
//! (snapshot + both registries at the new revision) or fully absent
//! (snapshot + registries at the old revision) — never partial.
//!
//! The failpoints return `InjectedTermination` mid-commit, which
//! models the on-disk state at a crash point (the commit lock guard
//! is dropped on return, releasing the flock; a real process death
//! likewise releases it via the kernel — covered separately by the
//! lock unit tests, including child-process death).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_command::{
    AddCell, AddLibrary, AddView, CommandError, CommitFailpoint, ManagerOperation, ProjectCommand,
    TransactionalProjectService,
};
use icstudio_project::{LibraryTechnologies, LinkKind, ObjectId, Revision, ViewLink, ViewLinks};

const ID: ObjectId = ObjectId::new(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn tmpdir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "icstudio-manager-journal-{tag}-{}-{unique}-{sequence}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn boxed(command: impl ProjectCommand + 'static) -> Box<dyn ProjectCommand> {
    Box::new(command)
}

/// Project at revision 3: `analog/{inv{schematic,layout},amp{schematic}}`
/// plus `digital/nand{schematic}`, view-links for every view, and
/// technologies `analog -> tech_a`, `digital -> tech_d`,
/// `analog/inv -> tech_cell`.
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
    for (library, cell, view, kind, name) in [
        ("analog", "inv", "schematic", LinkKind::Schematic, "inv_sch"),
        ("analog", "inv", "layout", LinkKind::Layout, "inv_layout"),
        ("analog", "amp", "schematic", LinkKind::Schematic, "amp_sch"),
        (
            "digital",
            "nand",
            "schematic",
            LinkKind::Schematic,
            "nand_sch",
        ),
    ] {
        links
            .link(
                &snapshot,
                library,
                cell,
                view,
                ViewLink {
                    kind,
                    name: name.into(),
                },
            )
            .unwrap();
    }
    links.save_to(&root).unwrap();

    let mut technologies = LibraryTechnologies::load(&root).unwrap();
    technologies.set("analog", "tech_a").unwrap();
    technologies.set("digital", "tech_d").unwrap();
    technologies.set_cell("analog", "inv", "tech_cell").unwrap();
    technologies.save_to(&root).unwrap();

    (root, svc)
}

fn journal_files(root: &Path, extension: &str) -> usize {
    let journal = root.join(".icstudio").join("journal");
    std::fs::read_dir(&journal)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|x| x == extension))
                .count()
        })
        .unwrap_or(0)
}

fn assert_journal_clean(root: &Path) {
    for extension in ["ready", "mgrready", "tmp"] {
        assert_eq!(
            journal_files(root, extension),
            0,
            "no .{extension} journal files left after recovery"
        );
    }
}

fn durable_bytes(root: &Path) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    (
        std::fs::read(root.join(".icstudio/project.icst")).unwrap(),
        std::fs::read(ViewLinks::file_path(root)).unwrap(),
        std::fs::read(LibraryTechnologies::file_path(root)).unwrap(),
    )
}

/// Crash boundaries of `commit_manager_operation_with_failpoint` and
/// the expected recovered state: before the snapshot journal
/// publishes the operation must be fully absent; from that point on
/// it must be rolled forward to fully applied.
const BOUNDARIES: [(CommitFailpoint, bool); 5] = [
    (CommitFailpoint::AfterManagerIntentReady, false),
    (CommitFailpoint::AfterJournalReady, true),
    (CommitFailpoint::AfterSnapshotSave, true),
    (CommitFailpoint::AfterViewLinksSave, true),
    (CommitFailpoint::AfterLibraryTechnologiesSave, true),
];

#[test]
fn rename_cell_crash_at_each_boundary_recovers_applied_or_absent() {
    for (index, (failpoint, applied)) in BOUNDARIES.into_iter().enumerate() {
        let label = format!("rename-cell-{index}");
        let (root, mut svc) = setup(&label);
        let technologies_before = std::fs::read(LibraryTechnologies::file_path(&root)).unwrap();

        let error = svc
            .commit_manager_operation_with_failpoint(
                Revision(3),
                "req-rename-cell-crash",
                "agent",
                &ManagerOperation::RenameCell {
                    library: "analog".into(),
                    old_name: "inv".into(),
                    new_name: "inverter".into(),
                },
                failpoint,
            )
            .unwrap_err();
        assert!(
            matches!(error, CommandError::InjectedTermination),
            "{label}: {error}"
        );
        drop(svc);

        // Recovery on open.
        let recovered = TransactionalProjectService::open(&root).unwrap();
        assert_journal_clean(&root);
        let links = ViewLinks::load(&root).unwrap();
        let technologies = LibraryTechnologies::load(&root).unwrap();
        if applied {
            assert_eq!(recovered.snapshot().revision, Revision(4), "{label}");
            let cells = &recovered.snapshot().libraries["analog"].cells;
            assert!(cells.contains_key("inverter"), "{label}");
            assert!(!cells.contains_key("inv"), "{label}");
            assert_eq!(
                links
                    .get("analog", "inverter", "schematic")
                    .map(|l| l.name.as_str()),
                Some("inv_sch"),
                "{label}"
            );
            assert_eq!(links.get("analog", "inv", "schematic"), None, "{label}");
            assert_eq!(
                technologies.get_cell("analog", "inverter"),
                Some("tech_cell"),
                "{label}"
            );
            assert_eq!(technologies.get_cell("analog", "inv"), None, "{label}");
            assert_eq!(technologies.get("analog"), Some("tech_a"), "{label}");
        } else {
            assert_eq!(recovered.snapshot().revision, Revision(3), "{label}");
            let cells = &recovered.snapshot().libraries["analog"].cells;
            assert!(cells.contains_key("inv"), "{label}");
            assert!(!cells.contains_key("inverter"), "{label}");
            assert_eq!(
                links
                    .get("analog", "inv", "schematic")
                    .map(|l| l.name.as_str()),
                Some("inv_sch"),
                "{label}"
            );
            assert_eq!(
                links.get("analog", "inverter", "schematic"),
                None,
                "{label}"
            );
            assert_eq!(
                std::fs::read(LibraryTechnologies::file_path(&root)).unwrap(),
                technologies_before,
                "{label}: technology registry byte-identical when absent"
            );
        }

        // Replay idempotence: a second recovery changes nothing.
        let before = durable_bytes(&root);
        drop(recovered);
        let _again = TransactionalProjectService::open(&root).unwrap();
        assert_eq!(durable_bytes(&root), before, "{label}: second open");
        icstudio_command::Journal::recover(&root).unwrap();
        assert_eq!(durable_bytes(&root), before, "{label}: explicit recover");
        assert_journal_clean(&root);

        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn copy_view_crash_at_each_boundary_recovers_applied_or_absent() {
    for (index, (failpoint, applied)) in BOUNDARIES.into_iter().enumerate() {
        let label = format!("copy-view-{index}");
        let (root, mut svc) = setup(&label);
        let technologies_before = std::fs::read(LibraryTechnologies::file_path(&root)).unwrap();

        let error = svc
            .commit_manager_operation_with_failpoint(
                Revision(3),
                "req-copy-view-crash",
                "agent",
                &ManagerOperation::CopyView {
                    source_library: "analog".into(),
                    source_cell: "inv".into(),
                    source_view: "schematic".into(),
                    dest_library: "digital".into(),
                    dest_cell: "nand".into(),
                    dest_view: "layout_copy".into(),
                },
                failpoint,
            )
            .unwrap_err();
        assert!(
            matches!(error, CommandError::InjectedTermination),
            "{label}: {error}"
        );
        drop(svc);

        let recovered = TransactionalProjectService::open(&root).unwrap();
        assert_journal_clean(&root);
        let links = ViewLinks::load(&root).unwrap();
        // View operations never change the technology registry.
        assert_eq!(
            std::fs::read(LibraryTechnologies::file_path(&root)).unwrap(),
            technologies_before,
            "{label}"
        );
        if applied {
            assert_eq!(recovered.snapshot().revision, Revision(4), "{label}");
            assert!(
                recovered.snapshot().libraries["digital"].cells["nand"]
                    .views
                    .contains_key("layout_copy"),
                "{label}"
            );
            assert_eq!(
                links.get("digital", "nand", "layout_copy"),
                links.get("analog", "inv", "schematic"),
                "{label}"
            );
        } else {
            assert_eq!(recovered.snapshot().revision, Revision(3), "{label}");
            assert!(
                !recovered.snapshot().libraries["digital"].cells["nand"]
                    .views
                    .contains_key("layout_copy"),
                "{label}"
            );
            assert_eq!(links.get("digital", "nand", "layout_copy"), None, "{label}");
        }
        assert!(
            recovered.snapshot().libraries["analog"].cells["inv"]
                .views
                .contains_key("schematic"),
            "{label}: source intact"
        );

        let before = durable_bytes(&root);
        drop(recovered);
        let _again = TransactionalProjectService::open(&root).unwrap();
        assert_eq!(
            durable_bytes(&root),
            before,
            "{label}: second open idempotent"
        );
        assert_journal_clean(&root);

        let _ = std::fs::remove_dir_all(&root);
    }
}

/// A registry save that keeps failing defers the intent: open still
/// succeeds with the snapshot authoritative and the intent retained,
/// manager commits refuse (before any write) while it is pending,
/// and clearing the obstruction lets recovery finish the roll-forward.
#[test]
fn deferred_intent_defers_open_and_blocks_manager_commit_until_cleared() {
    let (root, mut svc) = setup("deferred");
    // Obstruct the view-links atomic save with a directory at its
    // temp path, then crash right after the snapshot save.
    let obstruction = ViewLinks::temp_path(&root);
    std::fs::create_dir_all(&obstruction).unwrap();

    let error = svc
        .commit_manager_operation_with_failpoint(
            Revision(3),
            "req-deferred",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
            CommitFailpoint::AfterSnapshotSave,
        )
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InjectedTermination),
        "{error}"
    );
    drop(svc);

    // Open succeeds (snapshot authoritative), technology roll-forward
    // applied, view-links deferred with the intent retained.
    let mut svc = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(svc.snapshot().revision, Revision(4));
    assert!(svc.snapshot().libraries.contains_key("analog2"));
    assert_eq!(journal_files(&root, "mgrready"), 1, "intent deferred");
    assert_eq!(journal_files(&root, "ready"), 0, "snapshot record consumed");
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog2"),
        Some("tech_a")
    );
    let stale_links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        stale_links
            .get("analog", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch"),
        "view-links still stale while deferred"
    );
    assert_eq!(stale_links.get("analog2", "inv", "schematic"), None);

    // Manager commits refuse while the intent is pending, writing
    // nothing themselves.
    let before = durable_bytes(&root);
    let error = svc
        .commit_manager_operation(
            Revision(4),
            "req-blocked",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "digital".into(),
                new_name: "digital2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::Io(io_error) => {
            assert!(
                io_error.to_string().contains("manager journal"),
                "{io_error}"
            );
        }
        other => panic!("expected pending-journal Io error, got {other}"),
    }
    assert_eq!(durable_bytes(&root), before, "refused commit wrote nothing");
    assert_eq!(
        journal_files(&root, "mgrready"),
        1,
        "intent still pending after refused commit"
    );

    // Clear the obstruction: recovery now completes the roll-forward.
    std::fs::remove_dir_all(&obstruction).unwrap();
    icstudio_command::Journal::recover(&root).unwrap();
    assert_eq!(journal_files(&root, "mgrready"), 0);
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("analog2", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch")
    );
    assert_eq!(links.get("analog", "inv", "schematic"), None);

    // And manager commits proceed again on the converged state.
    let revision = svc
        .commit_manager_operation(
            Revision(4),
            "req-after-deferred",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "digital".into(),
                new_name: "digital2".into(),
            },
        )
        .unwrap();
    assert_eq!(revision, Revision(5));
    assert!(svc.snapshot().libraries.contains_key("digital2"));
    assert_eq!(
        ViewLinks::load(&root)
            .unwrap()
            .get("digital2", "nand", "schematic")
            .map(|l| l.name.as_str()),
        Some("nand_sch")
    );
    assert_journal_clean(&root);
    let _ = std::fs::remove_dir_all(&root);
}

/// Direct registry writers (the CLI/MCP/UI link, unlink, and
/// technology attach/detach paths, which funnel through
/// `ViewLinks::save` / `LibraryTechnologies::save` in
/// `icstudio-project`) refuse named while a manager intent is
/// deferred, mirroring the manager-commit gate: the destination
/// files stay byte-identical, the intent is retained, and the
/// same direct writes succeed unchanged once recovery has cleared
/// the intent. Before this gate the interleaving below lost the
/// direct write: roll-forward saved the intent's after-images
/// over it (reproduced as a passing loss assertion pre-fix).
///
/// Pinned semantics (chosen): refuse-until-cleared, identical to
/// the manager-commit gate — not apply-then-write. Recovery is
/// not reachable from the project-layer save choke point (the
/// journal lives in `icstudio-command`, which depends on
/// `icstudio-project`), and the surfaces already hold the commit
/// lock across their load-modify-save, which `Journal::recover`
/// would re-acquire.
#[test]
fn direct_registry_writes_refuse_named_while_intent_deferred() {
    let (root, mut svc) = setup("direct-refused");
    let obstruction = ViewLinks::temp_path(&root);
    std::fs::create_dir_all(&obstruction).unwrap();
    let error = svc
        .commit_manager_operation_with_failpoint(
            Revision(3),
            "req-direct-refused",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
            CommitFailpoint::AfterSnapshotSave,
        )
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InjectedTermination),
        "{error}"
    );
    drop(svc);

    // Open succeeds with the intent deferred (view-links stale,
    // technology already rolled forward by that recovery attempt).
    let svc = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(svc.snapshot().revision, Revision(4));
    assert_eq!(journal_files(&root, "mgrready"), 1, "intent deferred");
    let links_before = std::fs::read(ViewLinks::file_path(&root)).unwrap();
    let technologies_before = std::fs::read(LibraryTechnologies::file_path(&root)).unwrap();

    // Clear the obstruction but do NOT recover yet: the loss window
    // is a direct writer running between the obstruction clearing
    // and the next recovery (CLI/MCP/UI direct paths do not run
    // recovery before saving).
    std::fs::remove_dir_all(&obstruction).unwrap();

    // Direct view-links write (CLI link-view / UI link path):
    // load-modify-save refuses named, citing the pending revision.
    let snapshot = svc.snapshot();
    let mut links = ViewLinks::load(&root).unwrap();
    links
        .link(
            &snapshot,
            "analog2",
            "inv",
            "layout",
            ViewLink {
                kind: LinkKind::Layout,
                name: "inv_layout_direct".into(),
            },
        )
        .unwrap();
    let error = ViewLinks::save(&root, &links).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("manager journal recovery pending"),
        "{message}"
    );
    assert!(message.contains("revision 4"), "{message}");
    assert_eq!(
        std::fs::read(ViewLinks::file_path(&root)).unwrap(),
        links_before,
        "refused view-links save left the file byte-identical"
    );

    // Direct library-technology write (attach path) refuses the
    // same way while any intent is pending, even though this
    // registry already rolled forward once.
    let mut technologies = LibraryTechnologies::load(&root).unwrap();
    technologies.set("digital", "tech_direct").unwrap();
    let error = LibraryTechnologies::save(&root, &technologies).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("manager journal recovery pending"),
        "{message}"
    );
    assert!(message.contains("revision 4"), "{message}");
    assert_eq!(
        std::fs::read(LibraryTechnologies::file_path(&root)).unwrap(),
        technologies_before,
        "refused technology save left the file byte-identical"
    );
    assert_eq!(
        journal_files(&root, "mgrready"),
        1,
        "intent still pending after refused direct writes"
    );

    // Recovery now completes the roll-forward (unchanged
    // semantics): the intent's after-images are what landed, and
    // neither refused direct change is present.
    icstudio_command::Journal::recover(&root).unwrap();
    assert_eq!(journal_files(&root, "mgrready"), 0);
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("analog2", "inv", "layout")
            .map(|l| l.name.as_str()),
        Some("inv_layout")
    );
    assert_eq!(links.get("analog", "inv", "layout"), None);
    let technologies = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(technologies.get("analog2"), Some("tech_a"));
    assert_eq!(technologies.get("digital"), Some("tech_d"));

    // The same direct writes now proceed on the converged state.
    let mut links = ViewLinks::load(&root).unwrap();
    links
        .link(
            &snapshot,
            "analog2",
            "inv",
            "layout",
            ViewLink {
                kind: LinkKind::Layout,
                name: "inv_layout_direct".into(),
            },
        )
        .unwrap();
    ViewLinks::save(&root, &links).unwrap();
    assert_eq!(
        ViewLinks::load(&root)
            .unwrap()
            .get("analog2", "inv", "layout")
            .map(|l| l.name.as_str()),
        Some("inv_layout_direct")
    );

    let mut technologies = LibraryTechnologies::load(&root).unwrap();
    technologies.set("digital", "tech_direct").unwrap();
    LibraryTechnologies::save(&root, &technologies).unwrap();
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("digital"),
        Some("tech_direct")
    );

    // Direct writes bump no revision and leave the journal clean.
    assert_eq!(
        TransactionalProjectService::open(&root)
            .unwrap()
            .snapshot()
            .revision,
        Revision(4)
    );
    assert_journal_clean(&root);
    let _ = std::fs::remove_dir_all(&root);
}

/// Regression (audit HIGH): a manager operation that crashes after
/// publishing its intent but before its snapshot journal record
/// must be aborted by the *next* commit's step-0 recovery gate —
/// including a plain `commit`. Before the gate existed on the plain
/// path, the plain commit consumed the intent's revision for its
/// own snapshot, and revision-only recovery then rolled the aborted
/// rename's registry after-images forward over the new snapshot.
#[test]
fn plain_commit_after_aborted_manager_intent_does_not_roll_forward_aborted_registries() {
    let (root, mut svc) = setup("plain-after-aborted-intent");

    let error = svc
        .commit_manager_operation_with_failpoint(
            Revision(3),
            "req-aborted-rename",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
            CommitFailpoint::AfterManagerIntentReady,
        )
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InjectedTermination),
        "{error}"
    );
    assert_eq!(
        svc.snapshot().revision,
        Revision(3),
        "snapshot not committed"
    );
    assert_eq!(
        journal_files(&root, "mgrready"),
        1,
        "intent rev 4 published"
    );

    // Deliberately do NOT open/recover first (open would abort the
    // intent and mask the bug): the plain commit itself must run
    // step-0 recovery before allocating a revision.
    let revision = svc
        .commit(
            Revision(3),
            "req-plain-other",
            "agent",
            &[boxed(AddLibrary {
                name: "other".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(revision, Revision(4), "plain commit takes rev 4");

    icstudio_command::Journal::recover(&root).unwrap();
    assert_eq!(
        journal_files(&root, "mgrready"),
        0,
        "intent gone after recovery"
    );
    let mut recovered = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(recovered.snapshot().revision, Revision(4));
    assert!(recovered.snapshot().libraries.contains_key("analog"));
    assert!(recovered.snapshot().libraries.contains_key("other"));
    assert!(
        !recovered.snapshot().libraries.contains_key("analog2"),
        "aborted rename must not be in the snapshot"
    );

    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("analog", "inv", "schematic")
            .map(|l| l.name.as_str()),
        Some("inv_sch"),
        "original analog links intact"
    );
    assert_eq!(
        links.get("analog2", "inv", "schematic"),
        None,
        "aborted rename's view-links must NOT be rolled forward"
    );
    assert_eq!(links.get("analog2", "inv", "layout"), None);
    assert_eq!(links.get("analog2", "amp", "schematic"), None);
    let technologies = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(technologies.get("analog"), Some("tech_a"));
    assert_eq!(technologies.get("analog2"), None);

    // Revisions stay monotonic with no committed-revision reuse: the
    // next commit takes rev 5, not a re-taken rev 4.
    let revision = recovered
        .commit(
            Revision(4),
            "req-plain-third",
            "agent",
            &[boxed(AddLibrary {
                name: "third".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(revision, Revision(5));
    assert!(recovered.snapshot().libraries.contains_key("third"));
    assert!(recovered.snapshot().libraries.contains_key("other"));
    assert!(!recovered.snapshot().libraries.contains_key("analog2"));
    assert_journal_clean(&root);
    let _ = std::fs::remove_dir_all(&root);
}

/// Secondary (audit): an undecodable `.mgrready` must never be
/// silently deleted. It is deferred (left in place, snapshot
/// authoritative) and both commit paths refuse named while it is
/// pending; only a manual repair/removal clears it.
#[test]
fn corrupt_manager_intent_is_deferred_not_silently_dropped_and_blocks_commits() {
    let (root, mut svc) = setup("corrupt-mgrready");

    // Commit the snapshot (rev 4) but crash before registry saves /
    // journal retirement: the intent now carries committed
    // after-images. Deleting it silently would strand stale
    // registries forever with no pending signal.
    let error = svc
        .commit_manager_operation_with_failpoint(
            Revision(3),
            "req-corrupt-intent",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "analog".into(),
                new_name: "analog2".into(),
            },
            CommitFailpoint::AfterSnapshotSave,
        )
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InjectedTermination),
        "{error}"
    );
    drop(svc);
    assert_eq!(journal_files(&root, "mgrready"), 1);

    let journal = root.join(".icstudio").join("journal");
    let intent_path = std::fs::read_dir(&journal)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "mgrready"))
        .expect("one mgrready file");
    std::fs::write(&intent_path, b"garbage\n").unwrap();

    // Open still succeeds (snapshot authoritative, deferral
    // semantics), but the corrupt record is retained.
    let mut svc = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(svc.snapshot().revision, Revision(4));
    assert!(svc.snapshot().libraries.contains_key("analog2"));
    assert_eq!(
        journal_files(&root, "mgrready"),
        1,
        "corrupt intent must not be silently dropped"
    );

    // Manager commits refuse named, writing nothing.
    let error = svc
        .commit_manager_operation(
            Revision(4),
            "req-blocked-by-corrupt",
            "agent",
            &ManagerOperation::RenameLibrary {
                old_name: "digital".into(),
                new_name: "digital2".into(),
            },
        )
        .unwrap_err();
    match &error {
        CommandError::Io(io_error) => {
            let message = io_error.to_string();
            assert!(
                message.contains("manager journal recovery pending"),
                "{message}"
            );
            assert!(message.contains("undecodable"), "{message}");
        }
        other => panic!("expected pending-journal Io error, got {other}"),
    }
    assert_eq!(
        journal_files(&root, "mgrready"),
        1,
        "intent retained after refusal"
    );

    // Plain commits refuse the same way (same step-0 gate).
    let error = svc
        .commit(
            Revision(4),
            "req-blocked-plain",
            "agent",
            &[boxed(AddLibrary {
                name: "other".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap_err();
    match &error {
        CommandError::Io(io_error) => {
            let message = io_error.to_string();
            assert!(
                message.contains("manager journal recovery pending"),
                "{message}"
            );
            assert!(message.contains("undecodable"), "{message}");
        }
        other => panic!("expected pending-journal Io error, got {other}"),
    }
    assert!(!svc.snapshot().libraries.contains_key("other"));
    assert_eq!(journal_files(&root, "mgrready"), 1);

    // Explicit recovery also retains it (deferral, not deletion).
    icstudio_command::Journal::recover(&root).unwrap();
    assert_eq!(journal_files(&root, "mgrready"), 1);

    // Manual remedy: removing the corrupt record clears the gate.
    std::fs::remove_file(&intent_path).unwrap();
    let revision = svc
        .commit(
            Revision(4),
            "req-after-corrupt-removal",
            "agent",
            &[boxed(AddLibrary {
                name: "other".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(revision, Revision(5));
    assert!(svc.snapshot().libraries.contains_key("other"));
    let _ = std::fs::remove_dir_all(&root);
}

/// Secondary (audit): an undecodable/non-UTF8 `.ready` likewise is
/// deferred in place (not deleted, not a raw `?` bricking open with
/// an unnamed IO error) and blocks both commit paths named until
/// manually repaired/removed.
#[test]
fn corrupt_ready_record_is_deferred_not_deleted_and_blocks_commits() {
    let (root, mut svc) = setup("corrupt-ready");

    let error = svc
        .commit(
            Revision(3),
            "req-corrupt-ready",
            "agent",
            &[boxed(AddLibrary {
                name: "other".into(),
            })],
            CommitFailpoint::AfterJournalReady,
        )
        .unwrap_err();
    assert!(
        matches!(error, CommandError::InjectedTermination),
        "{error}"
    );
    drop(svc);
    assert_eq!(journal_files(&root, "ready"), 1);

    let journal = root.join(".icstudio").join("journal");
    let ready_path = std::fs::read_dir(&journal)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "ready"))
        .expect("one ready file");
    // Non-UTF8 bytes: previously `read_to_string(...)?` bricked open.
    std::fs::write(&ready_path, [0xff_u8, 0xfe, 0x00]).unwrap();

    let mut svc = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(
        svc.snapshot().revision,
        Revision(3),
        "corrupt .ready not replayed; snapshot stays authoritative"
    );
    assert_eq!(
        journal_files(&root, "ready"),
        1,
        "corrupt .ready must not be deleted"
    );

    let error = svc
        .commit(
            Revision(3),
            "req-blocked-by-corrupt-ready",
            "agent",
            &[boxed(AddLibrary {
                name: "blocked".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap_err();
    match &error {
        CommandError::Io(io_error) => {
            let message = io_error.to_string();
            assert!(
                message.contains("manager journal recovery pending"),
                "{message}"
            );
        }
        other => panic!("expected pending-journal Io error, got {other}"),
    }
    assert_eq!(journal_files(&root, "ready"), 1, "corrupt .ready retained");

    // Manual remedy clears the gate; the next commit allocates the
    // still-uncommitted revision 4 for its own snapshot.
    std::fs::remove_file(&ready_path).unwrap();
    let revision = svc
        .commit(
            Revision(3),
            "req-after-corrupt-ready-removal",
            "agent",
            &[boxed(AddLibrary {
                name: "other".into(),
            })],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(revision, Revision(4));
    assert!(svc.snapshot().libraries.contains_key("other"));
    assert_journal_clean(&root);
    let _ = std::fs::remove_dir_all(&root);
}
