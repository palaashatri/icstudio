//! DRC, LVS and PEX as cancellable jobs.
//!
//! `background: true` runs the ordinary tool on its own thread. The job's
//! status file moves from `running` to `done`, `failed` or `cancelled`, and
//! `job.cancel` raises the flag the engine loops check.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use icstudio_geometry::cancel::Token;
use icstudio_platform::json::{JsonValue, parse};

use crate::jobs::{JobError, JobRegistry, JobState, JobStatus};
use crate::tools::{json_string, tool_result};
use crate::{McpServer, error_response};

/// Jobs one server runs at once.
const MAX_RUNNING: usize = 4;
/// Longest failure detail kept in a status file.
const MAX_DETAIL: usize = 512;

struct Running {
    id: String,
    cancel: Arc<Token>,
    thread: JoinHandle<()>,
}

/// The threads one server started. The lock also orders status changes.
#[derive(Default)]
pub(crate) struct Jobs(Arc<Mutex<Vec<Running>>>);

fn lock(jobs: &Mutex<Vec<Running>>) -> MutexGuard<'_, Vec<Running>> {
    jobs.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Jobs {
    pub(crate) fn cancel(&self, root: &Path, id: &str) -> Result<JobStatus, JobError> {
        let running = lock(&self.0);
        if JobRegistry::status(root, id)?.state == JobState::Running {
            match running.iter().find(|job| job.id == id) {
                Some(job) if !job.cancel.cancel() => {
                    return Err(JobError::Invalid(format!(
                        "job {id} is already publishing its result"
                    )));
                }
                None if JobRegistry::is_owned(root, id)? => {
                    return Err(JobError::Invalid(format!(
                        "job {id} runs in another server; cancel it there"
                    )));
                }
                _ => {}
            }
        }
        JobRegistry::cancel(root, id)
    }

    /// Waits for every job, so none is left `running` when the server exits.
    pub(crate) fn join(&self) {
        let jobs: Vec<Running> = lock(&self.0).drain(..).collect();
        for job in jobs {
            let _ = job.thread.join();
        }
    }
}

impl McpServer {
    pub(crate) fn run_or_launch(&self, id: &str, kind: &str, arguments: &JsonValue) -> String {
        match arguments.get("background") {
            None | Some(JsonValue::Bool(false)) => self.run_engine(id, kind, arguments),
            Some(JsonValue::Bool(true)) => self.launch(id, kind, arguments),
            Some(_) => error_response(id, -32602, "JSON field 'background' is not a boolean"),
        }
    }

    fn run_engine(&self, id: &str, kind: &str, arguments: &JsonValue) -> String {
        match kind {
            "drc" => self.drc_run_tool(id, arguments),
            "lvs" => self.lvs_run_tool(id, arguments),
            _ => self.pex_run_tool(id, arguments),
        }
    }

    fn launch(&self, id: &str, kind: &str, arguments: &JsonValue) -> String {
        let Some(active) = self.active_project.clone() else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let JsonValue::Object(members) = arguments else {
            return error_response(id, -32602, "arguments is not an object");
        };
        let arguments = JsonValue::Object(members.clone().with("persist", JsonValue::Bool(true)));
        let mut running = lock(&self.jobs.0);
        running.retain(|job| !job.thread.is_finished());
        if running.len() >= MAX_RUNNING {
            return error_response(id, -32001, "too many jobs are running");
        }
        let (job, owner) = match create_job(&active, kind) {
            Ok(job) => job,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let cancel = Arc::new(Token::default());
        let spawned = std::thread::Builder::new().spawn({
            let server = McpServer::new(self.root.clone(), Some(active.clone()));
            let (jobs, cancel) = (Arc::clone(&self.jobs.0), Arc::clone(&cancel));
            let (active, kind, job) = (active.clone(), kind.to_string(), job.clone());
            move || {
                let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    icstudio_geometry::cancel::scoped(Arc::clone(&cancel), || {
                        server.run_engine("0", &kind, &arguments)
                    })
                }));
                let (state, detail) = match response {
                    Ok(response) => outcome(&response),
                    Err(_) => (JobState::Failed, "the engine panicked".to_string()),
                };
                let _guard = lock(&jobs);
                if !cancel.is_cancelled() {
                    // If this fails, releasing `owner` makes the next status
                    // read report the job as abandoned.
                    let _ = JobRegistry::set_state(&active, &job, state, &detail);
                }
                drop(owner);
            }
        });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(error) => {
                let detail = format!("cannot start a worker thread: {error}");
                let _ = JobRegistry::set_state(&active, &job, JobState::Failed, &detail);
                return error_response(id, -32001, &detail);
            }
        };
        running.push(Running {
            id: job.clone(),
            cancel,
            thread,
        });
        tool_result(
            id,
            &format!("{{\"jobId\":{},\"state\":\"running\"}}", json_string(&job)),
        )
    }
}

/// The next free `<kind>-<n>` job, marked running and owned by the caller.
fn create_job(root: &Path, kind: &str) -> Result<(String, File), JobError> {
    let root = PathBuf::from(root);
    for number in 1u64.. {
        let job = format!("{kind}-{number}");
        match JobRegistry::create(&root, &job, kind, "queued", 0) {
            Ok(_) => {
                let owner = JobRegistry::own(&root, &job)?;
                JobRegistry::set_state(&root, &job, JobState::Running, "running")?;
                return Ok((job, owner));
            }
            Err(JobError::AlreadyExists(_)) => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("job numbers do not run out")
}

/// Reads a tool response into a job's final state and detail.
fn outcome(response: &str) -> (JobState, String) {
    let failed = |detail: &str| {
        let detail = detail.chars().take(MAX_DETAIL).collect();
        (JobState::Failed, detail)
    };
    let Ok(response) = parse(response) else {
        return failed("unreadable engine response");
    };
    let run = response
        .get("result")
        .and_then(|result| result.get("structuredContent"))
        .and_then(|content| content.get("persistedRun"))
        .and_then(JsonValue::as_str);
    match run {
        Some(run) => (JobState::Done, format!("persistedRun {run}")),
        None => failed(
            response
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(JsonValue::as_str)
                .unwrap_or("the run reported no result"),
        ),
    }
}
