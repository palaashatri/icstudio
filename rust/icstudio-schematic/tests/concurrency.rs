//! Concurrent-writer proof for the durable schematic store.
//!
//! Two real OS threads race from the same base revision with a barrier.
//! Exactly one save succeeds; the loser receives a revision conflict that
//! carries the semantic diff; the stored file equals the winner's value.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicSaveError, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-schematic-race-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn base() -> Schematic {
    Schematic::new("cell")
        .unwrap()
        .with_port("p")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["p", "0"]), "1k").unwrap(),
        )
        .unwrap()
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
fn concurrent_saves_have_exactly_one_winner_with_a_semantic_diff() {
    for seed in 0..8u64 {
        let root = unique_temp();
        let barrier = Arc::new(Barrier::new(2));
        let mut results = Vec::new();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for index in 0..2u64 {
                let root = root.clone();
                let barrier = Arc::clone(&barrier);
                handles.push(scope.spawn(move || {
                    std::thread::sleep(seeded_delay(seed, index));
                    barrier.wait();
                    let proposal = base()
                        .with_port(format!("extra{index}"))
                        .expect("unique port");
                    let outcome = SchematicStore::save_with_report(&root, 0, &proposal);
                    (index, outcome)
                }));
            }
            for handle in handles {
                results.push(handle.join().expect("writer thread"));
            }
        });

        let winners: Vec<_> = results
            .iter()
            .filter(|(_, outcome)| outcome.is_ok())
            .collect();
        let losers: Vec<_> = results
            .iter()
            .filter(|(_, outcome)| outcome.is_err())
            .collect();
        assert_eq!(winners.len(), 1, "seed {seed}: exactly one save must win");
        assert_eq!(losers.len(), 1, "seed {seed}: exactly one save must lose");

        let winner = winners[0].1.as_ref().expect("winner value");
        assert_eq!(winner.revision(), 1, "seed {seed}");
        match &losers[0].1 {
            Err(SchematicSaveError::Conflict(conflict)) => {
                assert_eq!(conflict.expected(), 0, "seed {seed}");
                assert_eq!(conflict.current(), 1, "seed {seed}");
                assert!(
                    conflict
                        .message()
                        .starts_with("revision conflict: expected 0, current 1"),
                    "seed {seed}: {}",
                    conflict.message()
                );
                assert!(
                    !conflict.diff().is_empty(),
                    "seed {seed}: conflict must carry a semantic diff"
                );
            }
            other => panic!("seed {seed}: expected a conflict, got {other:?}"),
        }

        // No silent overwrite: the durable file is the winner's value.
        assert_eq!(
            &SchematicStore::open(&root, "cell").unwrap(),
            winner,
            "seed {seed}: the stored file must equal the winner's state"
        );

        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn stale_save_reports_the_diff_and_keeps_the_message_prefix() {
    let root = unique_temp();
    let saved = SchematicStore::save(&root, 0, &base()).unwrap();
    assert_eq!(saved.revision(), 1);

    let proposal = base().with_port("mine").unwrap();
    // The plain store keeps the historical message.
    let error = SchematicStore::save(&root, 0, &proposal).unwrap_err();
    assert!(
        error.0.contains("revision conflict: expected 0, current 1"),
        "{}",
        error.0
    );

    // The report form exposes the semantic diff.
    match SchematicStore::save_with_report(&root, 0, &proposal).unwrap_err() {
        SchematicSaveError::Conflict(conflict) => {
            assert_eq!(conflict.diff().ports_added, ["mine"]);
            assert_eq!(conflict.diff().to_text(), "port + mine");
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
    // Nothing was overwritten by either failed save.
    assert_eq!(SchematicStore::open(&root, "cell").unwrap(), saved);

    let _ = std::fs::remove_dir_all(root);
}
