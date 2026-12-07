//! Concurrent-writer proof for revision-checked project commits.
//!
//! Two real OS threads open the same project at revision zero, synchronize on
//! a barrier, and commit different libraries. The commit lock must serialize
//! them: exactly one succeeds, the loser receives a revision conflict carrying
//! the semantic diff, and the durable snapshot equals the winner's state. The
//! scenario repeats with seeded scheduling jitter.

use std::path::PathBuf;
use std::sync::{Arc, Barrier};

use icstudio_command::{AddLibrary, CommitFailpoint, ProjectCommand, TransactionalProjectService};
use icstudio_project::{ObjectId, ProjectStore, Revision};

const ID: ObjectId = ObjectId::new(0x0bad_c0de_1234_5678, 0x9abc_def0_1122_3344);

fn tmpdir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "icstudio-command-{tag}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Deterministic per-thread jitter from a seed (xorshift64*).
fn seeded_delay(seed: u64, index: u64) -> std::time::Duration {
    let mut value = seed
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(index.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    value ^= value >> 12;
    value ^= value << 25;
    value ^= value >> 27;
    value = value.wrapping_mul(0x2545_f491_4f6c_dd1d);
    std::time::Duration::from_micros((value % 400) * 5)
}

#[test]
fn concurrent_commits_have_exactly_one_winner_and_no_silent_overwrite() {
    for seed in 0..8u64 {
        let root = tmpdir(&format!("race-{seed}"));
        TransactionalProjectService::create(&root, "race", ID).unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let mut results = Vec::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for index in 0..2u64 {
                let root = root.clone();
                let barrier = Arc::clone(&barrier);
                handles.push(scope.spawn(move || {
                    let mut service =
                        TransactionalProjectService::open(&root).expect("open service");
                    std::thread::sleep(seeded_delay(seed, index));
                    barrier.wait();
                    let library = format!("lib{index}");
                    let commands: Vec<Box<dyn ProjectCommand>> = vec![Box::new(AddLibrary {
                        name: library.clone(),
                    })];
                    let outcome = service.commit(
                        Revision(0),
                        &format!("req-{index}"),
                        "agent",
                        &commands,
                        CommitFailpoint::None,
                    );
                    (index, library, outcome)
                }));
            }
            for handle in handles {
                results.push(handle.join().expect("writer thread"));
            }
        });

        let winners: Vec<_> = results
            .iter()
            .filter(|(_, _, outcome)| outcome.is_ok())
            .collect();
        let losers: Vec<_> = results
            .iter()
            .filter(|(_, _, outcome)| outcome.is_err())
            .collect();
        assert_eq!(winners.len(), 1, "seed {seed}: exactly one commit must win");
        assert_eq!(losers.len(), 1, "seed {seed}: exactly one commit must lose");

        let (_, winner_library, _) = winners[0];
        match &losers[0].2 {
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.starts_with("revision conflict: expected 0, current 1"),
                    "seed {seed}: {text}"
                );
                let diff = error
                    .conflict_diff()
                    .unwrap_or_else(|| panic!("seed {seed}: conflict must carry a diff"));
                assert!(
                    !diff.is_empty(),
                    "seed {seed}: conflict diff must not be empty"
                );
                assert_eq!(diff.libraries_added, std::slice::from_ref(winner_library));
            }
            Ok(revision) => panic!("seed {seed}: loser unexpectedly committed {revision:?}"),
        }

        // The durable file equals the winner's state: one library, revision 1.
        let snapshot = ProjectStore::open(&root).unwrap().snapshot();
        assert_eq!(snapshot.revision, Revision(1), "seed {seed}");
        assert_eq!(
            snapshot.libraries.len(),
            1,
            "seed {seed}: no silent overwrite"
        );
        assert!(
            snapshot.libraries.contains_key(winner_library),
            "seed {seed}: final file equals the winner's state"
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
