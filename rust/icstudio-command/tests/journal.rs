//! Revision-checked transactions + write-ahead journal + injected-crash recovery
//! (`schemas/project-v1.txt` persistence protocol; `CommitFailpoint.AFTER_JOURNAL_READY`).

use std::path::PathBuf;

use icstudio_command::{
    AddCell, AddLibrary, AddView, CommandError, CommitFailpoint, ProjectCommand,
    TransactionalProjectService,
};
use icstudio_project::{ObjectId, Revision};

fn tmpdir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "icstudio-test-{tag}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const ID: ObjectId = ObjectId::new(0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210);

fn lib(name: &str) -> Box<dyn ProjectCommand> {
    Box::new(AddLibrary {
        name: name.to_string(),
    })
}

#[test]
fn commit_persists_and_increments_revision() {
    let root = tmpdir("commit");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    assert_eq!(svc.snapshot().revision, Revision(0));

    let rev = svc
        .commit(
            Revision(0),
            "req-1",
            "agent",
            &[lib("analog")],
            CommitFailpoint::None,
        )
        .unwrap();
    assert_eq!(rev, Revision(1));
    assert_eq!(svc.snapshot().revision, Revision(1));
    assert!(svc.snapshot().libraries.contains_key("analog"));

    // durable: reopen reads revision 1 + library
    let reopened = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(reopened.snapshot().revision, Revision(1));
    assert!(reopened.snapshot().libraries.contains_key("analog"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn revision_conflict_is_rejected() {
    let root = tmpdir("conflict");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    svc.commit(
        Revision(0),
        "r1",
        "agent",
        &[lib("a")],
        CommitFailpoint::None,
    )
    .unwrap();

    let err = svc
        .commit(
            Revision(0),
            "r2",
            "agent",
            &[lib("b")],
            CommitFailpoint::None,
        ) // stale expected revision
        .unwrap_err();
    match err {
        CommandError::RevisionConflict {
            expected, current, ..
        } => {
            assert_eq!(expected, "0");
            assert_eq!(current, "1");
        }
        other => panic!("expected revision conflict, got {other}"),
    }
    // failed commit did not advance revision
    assert_eq!(svc.snapshot().revision, Revision(1));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn revision_conflict_carries_the_semantic_diff() {
    let root = tmpdir("conflict-diff");
    TransactionalProjectService::create(&root, "demo", ID).unwrap();
    let mut winner = TransactionalProjectService::open(&root).unwrap();
    let mut loser = TransactionalProjectService::open(&root).unwrap();

    winner
        .commit(
            Revision(0),
            "r1",
            "agent",
            &[lib("analog")],
            CommitFailpoint::None,
        )
        .unwrap();
    let error = loser
        .commit(
            Revision(0),
            "r2",
            "agent",
            &[lib("digital")],
            CommitFailpoint::None,
        )
        .unwrap_err();
    // The message prefix is unchanged; the diff is exposed separately.
    assert!(
        error
            .to_string()
            .starts_with("revision conflict: expected 0, current 1"),
        "{error}"
    );
    let diff = error.conflict_diff().expect("conflict carries a diff");
    assert_eq!(diff.libraries_added, ["analog"]);
    assert!(diff.libraries_removed.is_empty());
    assert!(!diff.is_empty());

    // The loser wrote nothing.
    let snapshot = TransactionalProjectService::open(&root).unwrap().snapshot();
    assert_eq!(snapshot.revision, Revision(1));
    assert!(snapshot.libraries.contains_key("analog"));
    assert!(!snapshot.libraries.contains_key("digital"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn empty_transaction_is_rejected() {
    let root = tmpdir("empty");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    let err = svc
        .commit(Revision(0), "r", "agent", &[], CommitFailpoint::None)
        .unwrap_err();
    assert!(matches!(err, CommandError::Invalid(_)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn blank_request_id_and_actor_are_rejected() {
    let root = tmpdir("blank");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    assert!(
        svc.commit(
            Revision(0),
            "  ",
            "agent",
            &[lib("a")],
            CommitFailpoint::None
        )
        .is_err()
    );
    assert!(
        svc.commit(Revision(0), "r", "", &[lib("a")], CommitFailpoint::None)
            .is_err()
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn multi_command_batch_is_atomic() {
    let root = tmpdir("batch");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    let batch: Vec<Box<dyn ProjectCommand>> = vec![
        Box::new(AddLibrary {
            name: "analog".into(),
        }),
        Box::new(AddCell {
            library: "analog".into(),
            name: "inverter".into(),
        }),
        Box::new(AddView {
            library: "analog".into(),
            cell: "inverter".into(),
            name: "schematic".into(),
            kind: "schematic".into(),
        }),
    ];
    let rev = svc
        .commit(Revision(0), "req", "agent", &batch, CommitFailpoint::None)
        .unwrap();
    assert_eq!(rev, Revision(1)); // one accepted transaction advances revision once
    let snap = svc.snapshot();
    assert!(
        snap.libraries["analog"].cells["inverter"]
            .views
            .contains_key("schematic")
    );

    // a failing member aborts the whole batch; nothing persisted
    let bad: Vec<Box<dyn ProjectCommand>> = vec![
        Box::new(AddCell {
            library: "analog".into(),
            name: "nand2".into(),
        }),
        Box::new(AddCell {
            library: "nope".into(),
            name: "x".into(),
        }), // missing library
    ];
    assert!(
        svc.commit(Revision(1), "req2", "agent", &bad, CommitFailpoint::None)
            .is_err()
    );
    assert!(
        !svc.snapshot().libraries["analog"]
            .cells
            .contains_key("nand2")
    );
    assert_eq!(svc.snapshot().revision, Revision(1));
    let _ = std::fs::remove_dir_all(&root);
}

/// `CommitFailpoint.AFTER_JOURNAL_READY` injected termination; `Journal.recover` replays `.ready`.
#[test]
fn injected_crash_after_journal_ready_is_recovered() {
    let root = tmpdir("crash");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();

    let err = svc
        .commit(
            Revision(0),
            "req",
            "agent",
            &[lib("analog")],
            CommitFailpoint::AfterJournalReady,
        )
        .unwrap_err();
    assert!(
        matches!(err, CommandError::InjectedTermination),
        "got {err}"
    );

    // snapshot file NOT yet updated (still revision 0, no library); `.ready` present
    let journal = root.join(".icstudio").join("journal");
    let ready_count = std::fs::read_dir(&journal)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|x| x == "ready"))
                .count()
        })
        .unwrap_or(0);
    assert!(
        ready_count >= 1,
        "a .ready journal record should exist after injected termination"
    );

    // reopening runs Journal.recover -> replays .ready -> revision 1 + library; `.ready` removed
    let recovered = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(recovered.snapshot().revision, Revision(1));
    assert!(recovered.snapshot().libraries.contains_key("analog"));
    let ready_after = std::fs::read_dir(&journal)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .filter(|e| e.path().extension().is_some_and(|x| x == "ready"))
                .count()
        })
        .unwrap_or(0);
    assert_eq!(
        ready_after, 0,
        ".ready journal records removed after recovery"
    );

    let _ = std::fs::remove_dir_all(&root);
}

/// incomplete `.tmp` journal entries are ignored/removed on recovery.
#[test]
fn incomplete_tmp_journal_is_ignored() {
    let root = tmpdir("tmp");
    let svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    drop(svc);
    let journal = root.join(".icstudio").join("journal");
    std::fs::create_dir_all(&journal).unwrap();
    std::fs::write(
        journal.join("revision-00000000000000000005.tmp"),
        b"partial garbage",
    )
    .unwrap();

    let recovered = TransactionalProjectService::open(&root).unwrap();
    assert_eq!(recovered.snapshot().revision, Revision(0));
    assert!(!journal.join("revision-00000000000000000005.tmp").exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// deterministic `.icst` persistence: snapshot bytes stable.
#[test]
fn snapshot_persistence_is_deterministic() {
    let root = tmpdir("deterministic");
    let mut svc = TransactionalProjectService::create(&root, "demo", ID).unwrap();
    svc.commit(
        Revision(0),
        "r",
        "agent",
        &[lib("zeta"), lib("alpha")],
        CommitFailpoint::None,
    )
    .unwrap();
    let bytes = std::fs::read(root.join(".icstudio").join("project.icst")).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    // libraries sorted by name; stable ordering
    let alpha = text.find("library\t").and_then(|_| text.find("\talpha\n"));
    let zeta = text.find("\tzeta\n");
    assert!(alpha.is_some() && zeta.is_some());
    assert!(text.find("\talpha\n").unwrap() < text.find("\tzeta\n").unwrap());
    let _ = std::fs::remove_dir_all(&root);
}
