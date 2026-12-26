//! Minimal bounded job registry for remote job monitoring.
//!
//! Every job is one directory under `<project>/.icstudio/jobs/<id>/` holding a
//! `status.json`:
//!
//! ```json
//! {"id":"drc-1","kind":"drc","state":"running","detail":"checking cell inv","revision":3}
//! ```
//!
//! `state` is one of `queued`, `running`, `done`, `failed`, or `cancelled`.
//! Writes are atomic (temporary file, fsync, rename) and the listing is sorted,
//! so the registry is deterministic and bounded by [`MAX_LISTED_JOBS`] at the
//! MCP surface.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_platform::json::{JsonValue, escape, parse};

/// Directory under `.icstudio` holding job state.
pub const JOBS_DIRECTORY: &str = "jobs";
/// Locked while a worker runs the job.
const OWNER_FILE: &str = "owner.lock";
/// Per-job status file.
pub const STATUS_FILE: &str = "status.json";
/// Maximum number of jobs the MCP resource and tool list.
pub const MAX_LISTED_JOBS: usize = 32;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Lifecycle state of a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobState {
    /// Durable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Queued => "queued",
            JobState::Running => "running",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    /// Parses the durable lowercase name.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "queued" => Some(JobState::Queued),
            "running" => Some(JobState::Running),
            "done" => Some(JobState::Done),
            "failed" => Some(JobState::Failed),
            "cancelled" => Some(JobState::Cancelled),
            _ => None,
        }
    }
}

/// One job's durable status record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobStatus {
    pub id: String,
    pub kind: String,
    pub state: JobState,
    pub detail: String,
    pub revision: u64,
}

impl JobStatus {
    /// Canonical one-line JSON with a fixed key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"id\":\"{}\",\"kind\":\"{}\",\"state\":\"{}\",\"detail\":\"{}\",\"revision\":{}}}",
            escape(&self.id),
            escape(&self.kind),
            self.state.as_str(),
            escape(&self.detail),
            self.revision
        )
    }

    /// Parses the durable form written by [`JobStatus::to_json`].
    pub fn from_json(text: &str) -> Result<Self, JobError> {
        let value = parse(text).map_err(|error| JobError::Corrupt(error.0))?;
        let JsonValue::Object(members) = &value else {
            return Err(JobError::Corrupt(
                "job status is not a JSON object".to_string(),
            ));
        };
        let string = |key: &str| -> Result<String, JobError> {
            members
                .get(key)
                .and_then(JsonValue::as_str)
                .map(str::to_string)
                .ok_or_else(|| JobError::Corrupt(format!("job status is missing string '{key}'")))
        };
        let id = string("id")?;
        let kind = string("kind")?;
        let state_text = string("state")?;
        let state = JobState::parse(&state_text)
            .ok_or_else(|| JobError::Corrupt(format!("unknown job state '{state_text}'")))?;
        let detail = string("detail")?;
        let revision = members
            .get("revision")
            .and_then(JsonValue::as_i64)
            .filter(|value| *value >= 0)
            .ok_or_else(|| JobError::Corrupt("job status is missing revision".to_string()))?
            as u64;
        Ok(JobStatus {
            id,
            kind,
            state,
            detail,
            revision,
        })
    }
}

/// Error accessing the job registry.
#[derive(Debug)]
pub enum JobError {
    /// The job id or field is not valid.
    Invalid(String),
    /// No job with that id exists.
    NotFound(String),
    /// A job with that id already exists.
    AlreadyExists(String),
    /// Filesystem failure.
    Io(io::Error),
    /// A stored status file is malformed.
    Corrupt(String),
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobError::Invalid(message) => f.write_str(message),
            JobError::NotFound(id) => write!(f, "unknown job: {id}"),
            JobError::AlreadyExists(id) => write!(f, "job already exists: {id}"),
            JobError::Io(error) => write!(f, "job storage error: {error}"),
            JobError::Corrupt(message) => write!(f, "corrupt job status: {message}"),
        }
    }
}

impl std::error::Error for JobError {}

impl From<io::Error> for JobError {
    fn from(error: io::Error) -> Self {
        JobError::Io(error)
    }
}

/// Reads and writes bounded job status records.
pub struct JobRegistry;

impl JobRegistry {
    /// Directory holding every job of a project.
    pub fn jobs_path(root: &Path) -> PathBuf {
        root.join(".icstudio").join(JOBS_DIRECTORY)
    }

    fn job_directory(root: &Path, id: &str) -> Result<PathBuf, JobError> {
        validate_job_id(id)?;
        Ok(Self::jobs_path(root).join(id))
    }

    fn status_path(root: &Path, id: &str) -> Result<PathBuf, JobError> {
        Ok(Self::job_directory(root, id)?.join(STATUS_FILE))
    }

    /// Creates a queued job; fails when the id already exists.
    pub fn create(
        root: &Path,
        id: &str,
        kind: &str,
        detail: &str,
        revision: u64,
    ) -> Result<JobStatus, JobError> {
        let status = JobStatus {
            id: id.to_string(),
            kind: kind.to_string(),
            state: JobState::Queued,
            detail: detail.to_string(),
            revision,
        };
        let directory = Self::job_directory(root, id)?;
        std::fs::create_dir_all(Self::jobs_path(root))?;
        // Creating the directory is the atomic existence guard.
        match std::fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(JobError::AlreadyExists(id.to_string()));
            }
            Err(error) => return Err(JobError::Io(error)),
        }
        if let Err(error) = Self::write(root, &status) {
            let _ = std::fs::remove_dir_all(&directory);
            return Err(error);
        }
        Ok(status)
    }

    /// Replaces a job's state and detail, returning the updated status.
    pub fn set_state(
        root: &Path,
        id: &str,
        state: JobState,
        detail: &str,
    ) -> Result<JobStatus, JobError> {
        let mut status = Self::status(root, id)?;
        status.state = state;
        status.detail = detail.to_string();
        Self::write(root, &status)?;
        Ok(status)
    }

    /// Takes the lock that marks a job as having a live worker. It is held
    /// until the returned file is dropped, or the process exits.
    pub(crate) fn own(root: &Path, id: &str) -> Result<File, JobError> {
        let path = Self::job_directory(root, id)?.join(OWNER_FILE);
        let file = File::create(path)?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(file)
    }

    /// Whether some live server is running the job.
    pub(crate) fn is_owned(root: &Path, id: &str) -> Result<bool, JobError> {
        let path = Self::job_directory(root, id)?.join(OWNER_FILE);
        match File::open(path) {
            Ok(file) => Ok(matches!(
                file.try_lock_shared(),
                Err(TryLockError::WouldBlock)
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(JobError::Io(error)),
        }
    }

    /// Reads one job status. A job left `running` by a server that has since
    /// exited reads as failed; reading never writes.
    pub fn status(root: &Path, id: &str) -> Result<JobStatus, JobError> {
        let mut status = Self::read(root, id)?;
        let directory = Self::job_directory(root, id)?;
        if status.state == JobState::Running
            && directory.join(OWNER_FILE).is_file()
            && !Self::is_owned(root, id)?
        {
            // The worker writes its last state before releasing the lock.
            status = Self::read(root, id)?;
            if status.state == JobState::Running {
                status.state = JobState::Failed;
                status.detail = "the server running this job stopped before it finished; \
                                 check the results before running it again"
                    .to_string();
            }
        }
        Ok(status)
    }

    fn read(root: &Path, id: &str) -> Result<JobStatus, JobError> {
        let path = Self::status_path(root, id)?;
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(JobError::NotFound(id.to_string()));
            }
            Err(error) => return Err(JobError::Io(error)),
        };
        JobStatus::from_json(&text)
    }

    /// Marks a job cancelled unless it is already done (or cancelled).
    ///
    /// Returns the resulting status; callers can tell whether the state
    /// changed by comparing with the input.
    pub fn cancel(root: &Path, id: &str) -> Result<JobStatus, JobError> {
        let mut status = Self::status(root, id)?;
        if status.state == JobState::Done || status.state == JobState::Cancelled {
            return Ok(status);
        }
        status.state = JobState::Cancelled;
        status.detail = "cancelled".to_string();
        Self::write(root, &status)?;
        Ok(status)
    }

    /// Every stored job, sorted by id.
    pub fn list(root: &Path) -> Result<Vec<JobStatus>, JobError> {
        let directory = Self::jobs_path(root);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(JobError::Io(error)),
        };
        let mut statuses = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if entry.path().join(STATUS_FILE).is_file() {
                statuses.push(Self::status(root, &id)?);
            }
        }
        statuses.sort_by(|first, second| first.id.cmp(&second.id));
        Ok(statuses)
    }

    fn write(root: &Path, status: &JobStatus) -> Result<(), JobError> {
        let path = Self::status_path(root, &status.id)?;
        let directory = path.parent().expect("status path has a parent");
        std::fs::create_dir_all(directory)?;
        let temporary = directory.join(format!(
            ".{STATUS_FILE}.tmp.{}.{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let write = || -> io::Result<()> {
            use std::io::Write as _;
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(status.to_json().as_bytes())?;
            file.sync_all()?;
            std::fs::rename(&temporary, &path)
        };
        if let Err(error) = write() {
            let _ = std::fs::remove_file(&temporary);
            return Err(JobError::Io(error));
        }
        Ok(())
    }
}

/// Job ids are single safe path components.
fn validate_job_id(id: &str) -> Result<(), JobError> {
    if id.is_empty()
        || id.len() > 128
        || id == "."
        || id == ".."
        || id
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
    {
        return Err(JobError::Invalid(format!("job id '{id}' is invalid")));
    }
    Ok(())
}

#[cfg(test)]
mod owner_tests {
    use super::*;

    #[test]
    fn a_job_is_failed_once_nothing_owns_it() {
        let root = std::env::temp_dir().join(format!("icstudio-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        JobRegistry::create(&root, "drc-1", "drc", "queued", 0).unwrap();
        let owner = JobRegistry::own(&root, "drc-1").unwrap();
        JobRegistry::set_state(&root, "drc-1", JobState::Running, "running").unwrap();
        assert!(JobRegistry::is_owned(&root, "drc-1").unwrap());
        let status = JobRegistry::status(&root, "drc-1").unwrap();
        assert_eq!(status.state, JobState::Running);
        drop(owner);
        let status = JobRegistry::status(&root, "drc-1").unwrap();
        assert_eq!(status.state, JobState::Failed, "{status:?}");
        // Reporting it did not rewrite the stored status.
        let stored = JobRegistry::read(&root, "drc-1").unwrap();
        assert_eq!(stored.state, JobState::Running);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
