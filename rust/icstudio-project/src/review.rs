//! Deterministic review packages for branch comparison.
//!
//! A review package is the immutable artifact a reviewer opens: the semantic
//! project diff between two branches, the revision-addressed summary of each
//! branch, free-form notes, and a content hash. It is written atomically under
//! `<root>/.icstudio/reviews/<id>/`:
//!
//! * `manifest.json` - the canonical manifest (this is also the return value);
//! * `project.diff.json` - the canonical semantic diff;
//! * `branch-a.json`, `branch-b.json` - the branch summaries.
//!
//! Nothing depends on the clock, the filesystem order, or the host: creating
//! the same package twice produces byte-identical files. The content hash is
//! the project's FNV-1a-64 [`crate::content_hash`] over the manifest payload,
//! not a cryptographic digest.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{ProjectBranch, ProjectBranchError, ProjectDiff, ProjectNames, ProjectStore};

/// Directory under `.icstudio` holding review packages.
pub const REVIEWS_DIRECTORY: &str = "reviews";

/// Manifest file name inside a review package.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Semantic diff file name inside a review package.
pub const DIFF_FILE: &str = "project.diff.json";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error creating a review package.
#[derive(Debug)]
pub enum ReviewPackageError {
    /// The review id is not a safe component.
    InvalidId(String),
    /// A review package with that id already exists.
    AlreadyExists(String),
    /// A branch could not be opened.
    Branch(ProjectBranchError),
    /// Filesystem failure.
    Io(io::Error),
}

impl std::fmt::Display for ReviewPackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReviewPackageError::InvalidId(message) => f.write_str(message),
            ReviewPackageError::AlreadyExists(id) => {
                write!(f, "review package already exists: {id}")
            }
            ReviewPackageError::Branch(error) => write!(f, "{error}"),
            ReviewPackageError::Io(error) => write!(f, "review storage error: {error}"),
        }
    }
}

impl std::error::Error for ReviewPackageError {}

impl From<io::Error> for ReviewPackageError {
    fn from(error: io::Error) -> Self {
        ReviewPackageError::Io(error)
    }
}

impl From<ProjectBranchError> for ReviewPackageError {
    fn from(error: ProjectBranchError) -> Self {
        ReviewPackageError::Branch(error)
    }
}

/// The canonical review manifest; equal inputs produce an equal manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewManifest {
    id: String,
    branch_a: String,
    branch_b: String,
    notes: String,
    diff: ProjectDiff,
    branch_a_summary: String,
    branch_b_summary: String,
    content_hash: String,
}

impl ReviewManifest {
    /// Review id (also the package directory name).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// First branch of the comparison.
    pub fn branch_a(&self) -> &str {
        &self.branch_a
    }

    /// Second branch of the comparison.
    pub fn branch_b(&self) -> &str {
        &self.branch_b
    }

    /// Reviewer notes carried by the request.
    pub fn notes(&self) -> &str {
        &self.notes
    }

    /// Semantic diff `branch_a -> branch_b`.
    pub fn diff(&self) -> &ProjectDiff {
        &self.diff
    }

    /// FNV-1a-64 content hash, as 16 lowercase hex characters.
    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    /// Canonical one-line JSON with a fixed key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"id\":\"{}\",\"branchA\":\"{}\",\"branchB\":\"{}\",\"notes\":\"{}\",\
\"diff\":{},\"branchASummary\":{},\"branchBSummary\":{},\"contentHash\":\"{}\"}}",
            crate::escape_json(&self.id),
            crate::escape_json(&self.branch_a),
            crate::escape_json(&self.branch_b),
            crate::escape_json(&self.notes),
            self.diff.to_json(),
            self.branch_a_summary,
            self.branch_b_summary,
            self.content_hash
        )
    }

    /// The exact byte payload the content hash covers.
    pub fn hash_payload(&self) -> String {
        hash_payload(
            &self.id,
            &self.branch_a,
            &self.branch_b,
            &self.notes,
            &self.diff.to_json(),
            &self.branch_a_summary,
            &self.branch_b_summary,
        )
    }
}

/// Review package writer.
pub struct ReviewPackage;

impl ReviewPackage {
    /// Directory holding every review package of a project.
    pub fn reviews_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(REVIEWS_DIRECTORY)
    }

    /// Directory of one review package.
    pub fn directory(root: &Path, id: &str) -> Result<PathBuf, ReviewPackageError> {
        let id = validate_review_id(id)?;
        Ok(Self::reviews_path(root).join(id))
    }

    /// Creates `.icstudio/reviews/<id>/` atomically and returns the manifest.
    ///
    /// Both branches must exist. Fails when the package already exists; the
    /// package is written to a temporary directory and renamed into place, so
    /// an interrupted run never leaves a half-written package under `id`.
    pub fn create(
        root: &Path,
        id: &str,
        branch_a: &str,
        branch_b: &str,
        notes: &str,
    ) -> Result<ReviewManifest, ReviewPackageError> {
        let id = validate_review_id(id)?;
        let reviews = Self::reviews_path(root);
        let directory = reviews.join(&id);
        if directory.exists() {
            return Err(ReviewPackageError::AlreadyExists(id));
        }
        let first = ProjectBranch::open(root, branch_a)?;
        let second = ProjectBranch::open(root, branch_b)?;
        let diff = ProjectDiff::between(first.snapshot(), second.snapshot());
        let branch_a_summary = first.summary_json();
        let branch_b_summary = second.summary_json();
        let diff_json = diff.to_json();
        let content_hash = crate::content_hash(
            hash_payload(
                &id,
                first.name(),
                second.name(),
                notes,
                &diff_json,
                &branch_a_summary,
                &branch_b_summary,
            )
            .as_bytes(),
        );
        let manifest = ReviewManifest {
            id: id.clone(),
            branch_a: first.name().to_string(),
            branch_b: second.name().to_string(),
            notes: notes.to_string(),
            diff,
            branch_a_summary,
            branch_b_summary,
            content_hash,
        };

        std::fs::create_dir_all(&reviews)?;
        let temporary = reviews.join(format!(
            ".{id}.tmp.{}.{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&temporary)?;
        let written = (|| -> Result<(), ReviewPackageError> {
            write_file(&temporary.join(MANIFEST_FILE), &manifest.to_json())?;
            write_file(&temporary.join(DIFF_FILE), &diff_json)?;
            write_file(&temporary.join("branch-a.json"), &manifest.branch_a_summary)?;
            write_file(&temporary.join("branch-b.json"), &manifest.branch_b_summary)?;
            match std::fs::rename(&temporary, &directory) {
                Ok(()) => Ok(()),
                Err(_) if directory.exists() => {
                    Err(ReviewPackageError::AlreadyExists(manifest.id.clone()))
                }
                Err(error) => Err(ReviewPackageError::Io(error)),
            }
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(error);
        }
        Ok(manifest)
    }
}

fn validate_review_id(id: &str) -> Result<String, ReviewPackageError> {
    let checked = ProjectNames::component("review", id.to_string())
        .map_err(|error| ReviewPackageError::InvalidId(error.0))?;
    if checked == "." || checked == ".." {
        return Err(ReviewPackageError::InvalidId(format!(
            "review id '{checked}' is not a safe directory name"
        )));
    }
    Ok(checked)
}

/// Canonical hash payload: one field per line, embedded JSON kept verbatim.
fn hash_payload(
    id: &str,
    branch_a: &str,
    branch_b: &str,
    notes: &str,
    diff_json: &str,
    branch_a_summary: &str,
    branch_b_summary: &str,
) -> String {
    format!(
        "{id}\n{branch_a}\n{branch_b}\n{notes}\n{diff_json}\n{branch_a_summary}\n{branch_b_summary}"
    )
}

fn write_file(path: &Path, contents: &str) -> Result<(), ReviewPackageError> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}
