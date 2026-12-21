//! Independent project branches for bounded multi-agent exploration.
//!
//! A branch is an immutable, byte-for-byte copy of the authoritative project
//! snapshot at creation time, stored under
//! `<root>/.icstudio/branches/<name>/project.icst`. Branches never alias the
//! main state: the copy is a separate file, so committing to the main project
//! afterwards cannot change a branch and editing a branch cannot change main.
//!
//! Branch names follow the same restricted component rules as project names
//! (1..=128 ASCII bytes of `[A-Za-z0-9_\-.]`), so they are safe path
//! components on every supported platform.

use std::io;
use std::path::{Path, PathBuf};

use crate::{
    ProjectCodec, ProjectDiff, ProjectError, ProjectNames, ProjectSnapshot, ProjectStore,
    ProjectStoreError,
};

/// Directory under `.icstudio` holding branch state.
pub const BRANCHES_DIRECTORY: &str = "branches";

/// File holding one branch's copied project snapshot.
const BRANCH_SNAPSHOT_FILE: &str = "project.icst";

/// Validates and returns a branch name.
pub fn validate_branch_name(name: &str) -> Result<String, ProjectBranchError> {
    let checked = ProjectNames::component("branch", name.to_string())
        .map_err(|error| ProjectBranchError::InvalidName(error.0))?;
    if checked == "." || checked == ".." {
        return Err(ProjectBranchError::InvalidName(format!(
            "branch name '{checked}' is not a safe directory name"
        )));
    }
    Ok(checked)
}

/// Error reading, creating, or comparing branches.
#[derive(Debug)]
pub enum ProjectBranchError {
    /// The branch name is not a safe component.
    InvalidName(String),
    /// No branch with that name exists.
    NotFound(String),
    /// A branch with that name already exists.
    AlreadyExists(String),
    /// The project or branch snapshot could not be read or written.
    Store(ProjectStoreError),
    /// A stored branch snapshot is not a valid project.
    Project(ProjectError),
    /// Filesystem failure.
    Io(io::Error),
}

impl std::fmt::Display for ProjectBranchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectBranchError::InvalidName(message) => f.write_str(message),
            ProjectBranchError::NotFound(name) => write!(f, "unknown branch: {name}"),
            ProjectBranchError::AlreadyExists(name) => write!(f, "branch already exists: {name}"),
            ProjectBranchError::Store(error) => write!(f, "{error}"),
            ProjectBranchError::Project(error) => write!(f, "invalid branch snapshot: {error}"),
            ProjectBranchError::Io(error) => write!(f, "branch storage error: {error}"),
        }
    }
}

impl std::error::Error for ProjectBranchError {}

impl From<io::Error> for ProjectBranchError {
    fn from(error: io::Error) -> Self {
        ProjectBranchError::Io(error)
    }
}

impl From<ProjectStoreError> for ProjectBranchError {
    fn from(error: ProjectStoreError) -> Self {
        ProjectBranchError::Store(error)
    }
}

/// One opened branch: its owning project root, name, and copied snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectBranch {
    root: PathBuf,
    name: String,
    snapshot: ProjectSnapshot,
}

impl ProjectBranch {
    /// Directory holding every branch of a project.
    pub fn branches_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(BRANCHES_DIRECTORY)
    }

    /// Directory holding one branch.
    pub fn directory(root: &Path, name: &str) -> Result<PathBuf, ProjectBranchError> {
        let name = validate_branch_name(name)?;
        Ok(Self::branches_path(root).join(name))
    }

    fn snapshot_path(root: &Path, name: &str) -> Result<PathBuf, ProjectBranchError> {
        Ok(Self::directory(root, name)?.join(BRANCH_SNAPSHOT_FILE))
    }

    /// Copies the authoritative project snapshot into a new branch.
    ///
    /// Fails when the branch already exists; the main project is untouched.
    pub fn create(root: &Path, name: &str) -> Result<Self, ProjectBranchError> {
        let name = validate_branch_name(name)?;
        let source = ProjectStore::snapshot_path(root);
        let text = std::fs::read_to_string(&source).map_err(|error| {
            ProjectBranchError::Store(ProjectStoreError::Io(io::Error::new(
                error.kind(),
                format!("no project exists at {}: {error}", root.display()),
            )))
        })?;
        let snapshot = ProjectCodec::decode(&text)
            .map_err(ProjectBranchError::Project)?
            .snapshot();

        let branches = Self::branches_path(root);
        std::fs::create_dir_all(&branches)?;
        let directory = branches.join(&name);
        match std::fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(ProjectBranchError::AlreadyExists(name));
            }
            Err(error) => return Err(ProjectBranchError::Io(error)),
        }

        let written = (|| -> Result<(), ProjectBranchError> {
            let temporary = directory.join(format!(
                ".{BRANCH_SNAPSHOT_FILE}.tmp.{}",
                std::process::id()
            ));
            write_snapshot_file(&temporary, &text)?;
            crate::store::replace_atomic(&temporary, &directory.join(BRANCH_SNAPSHOT_FILE))
                .map_err(ProjectBranchError::Io)?;
            Ok(())
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_dir_all(&directory);
            return Err(error);
        }
        Ok(Self {
            root: root.to_path_buf(),
            name,
            snapshot,
        })
    }

    /// Sorted branch names of a project; empty when no branch exists.
    pub fn list(root: &Path) -> Result<Vec<String>, ProjectBranchError> {
        let directory = Self::branches_path(root);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(ProjectBranchError::Io(error)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(ProjectBranchError::Io)?;
            let file_type = entry.file_type().map_err(ProjectBranchError::Io)?;
            if !file_type.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    /// Opens an existing branch snapshot.
    pub fn open(root: &Path, name: &str) -> Result<Self, ProjectBranchError> {
        let name = validate_branch_name(name)?;
        let path = Self::snapshot_path(root, &name)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ProjectBranchError::NotFound(name));
            }
            Err(error) => return Err(ProjectBranchError::Io(error)),
        };
        let snapshot = ProjectCodec::decode(&text)
            .map_err(ProjectBranchError::Project)?
            .snapshot();
        Ok(Self {
            root: root.to_path_buf(),
            name,
            snapshot,
        })
    }

    /// Semantic diff `a -> b` between two stored branches.
    pub fn compare(root: &Path, a: &str, b: &str) -> Result<ProjectDiff, ProjectBranchError> {
        let before = Self::open(root, a)?;
        let after = Self::open(root, b)?;
        Ok(ProjectDiff::between(&before.snapshot, &after.snapshot))
    }

    /// The project root this branch belongs to.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The branch name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The copied snapshot; its revision is the revision at creation time.
    pub fn snapshot(&self) -> &ProjectSnapshot {
        &self.snapshot
    }

    /// Canonical summary JSON of the branch snapshot.
    pub fn summary_json(&self) -> String {
        self.snapshot.summary_json()
    }
}

/// Writes a branch snapshot durably (fsync before the caller's atomic rename).
fn write_snapshot_file(path: &Path, contents: &str) -> Result<(), ProjectBranchError> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}
