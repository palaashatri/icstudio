//! Public project commit lock (`project_commit_lock`): the surface
//! later writer slices in the CLI/MCP/GUI crates will adopt.
//!
//! Only fast, non-blocking paths are exercised here: the blocking
//! poll/timeout, paused-holder contention, process-death release,
//! and threaded-contention cases need shortened timeouts, threads,
//! or child processes and live in the crate's unit tests
//! (`commit_lock_with_timeout`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_command::project_commit_lock;

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn tmpdir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "icstudio-command-commit-lock-{tag}-{}-{unique}-{sequence}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn lock_path(root: &Path) -> PathBuf {
    root.join(".icstudio").join("commit.lock")
}

#[test]
fn public_helper_writes_pid_content_and_release_keeps_file() {
    let root = tmpdir("public");
    let path = lock_path(&root);

    let guard = project_commit_lock(&root).unwrap();
    assert!(
        path.exists(),
        "acquire must create the commit.lock sentinel"
    );

    let content = std::fs::read_to_string(&path).unwrap();
    assert!(
        content.starts_with(&format!("pid={}\n", std::process::id())),
        "lock file must carry the owner pid, got {content:?}"
    );
    assert!(
        content.contains("\nacquired="),
        "lock file must carry the acquisition timestamp, got {content:?}"
    );

    drop(guard);
    assert!(
        path.exists(),
        "release must keep the persistent lock file (flock released, never unlink)"
    );

    // Reacquiring after release succeeds immediately.
    let _again = project_commit_lock(&root).unwrap();
    assert!(path.exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn public_helper_creates_state_directory() {
    let root = tmpdir("mkdir");
    assert!(!root.join(".icstudio").exists());

    let _guard = project_commit_lock(&root).unwrap();
    assert!(lock_path(&root).exists());

    let _ = std::fs::remove_dir_all(&root);
}
