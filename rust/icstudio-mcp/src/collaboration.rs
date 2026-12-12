//! M5 collaboration tools and resources: branches, review packages, and job
//! monitoring.
//!
//! Every surface is bounded and every error maps to the documented JSON-RPC
//! codes: unknown branch/job `-32002`, no active project `-32003`, invalid
//! parameters `-32602`, storage failures `-32001`.

use icstudio_platform::json::JsonValue;
use icstudio_project::{ProjectBranch, ProjectBranchError, ReviewPackage, ReviewPackageError};

use crate::jobs::{JobError, JobRegistry, JobState, MAX_LISTED_JOBS};
use crate::tools::{json_string, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum number of branches listed by one response.
const MAX_LISTED_BRANCHES: usize = 64;
/// Maximum review notes length in bytes.
const MAX_NOTES_BYTES: usize = 4096;

impl McpServer {
    pub(crate) fn branch_create_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ProjectBranch::create(active, &name) {
            Ok(branch) => tool_result(
                id,
                &format!(
                    "{{\"name\":{},\"revision\":{}}}",
                    json_string(branch.name()),
                    branch.snapshot().revision.0
                ),
            ),
            Err(error) => error_response(id, branch_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn branch_list_tool(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match branch_list_json(active) {
            Ok(body) => tool_result(id, &body),
            Err(error) => error_response(id, branch_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn branch_compare_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let a = match required_string(arguments, "a") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let b = match required_string(arguments, "b") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ProjectBranch::compare(active, &a, &b) {
            Ok(diff) => tool_result(
                id,
                &format!(
                    "{{\"a\":{},\"b\":{},\"diff\":{}}}",
                    json_string(&a),
                    json_string(&b),
                    diff.to_json()
                ),
            ),
            Err(error) => error_response(id, branch_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn review_package_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let review = match required_string(arguments, "id") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let a = match required_string(arguments, "a") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let b = match required_string(arguments, "b") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let notes = match crate::tools::optional_string(arguments, "notes") {
            Ok(notes) => notes.unwrap_or_default(),
            Err(message) => return error_response(id, -32602, &message),
        };
        if notes.len() > MAX_NOTES_BYTES {
            return error_response(
                id,
                -32602,
                &format!("notes must be at most {MAX_NOTES_BYTES} bytes"),
            );
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ReviewPackage::create(active, &review, &a, &b, &notes) {
            Ok(manifest) => tool_result(id, &manifest.to_json()),
            Err(error) => error_response(id, review_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn job_status_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let job = match required_string(arguments, "id") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match JobRegistry::status(active, &job) {
            Ok(status) => tool_result(id, &status.to_json()),
            Err(error) => error_response(id, job_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn job_cancel_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let job = match required_string(arguments, "id") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match JobRegistry::cancel(active, &job) {
            Ok(status) => tool_result(
                id,
                &format!(
                    "{{\"id\":{},\"state\":\"{}\",\"cancelled\":{}}}",
                    json_string(&status.id),
                    status.state.as_str(),
                    status.state == JobState::Cancelled
                ),
            ),
            Err(error) => error_response(id, job_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn branches_resource(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match branch_list_json(active) {
            Ok(body) => crate::text_resource(id, "icstudio://branches", &body),
            Err(error) => error_response(id, branch_error_code(&error), &error.to_string()),
        }
    }

    pub(crate) fn jobs_resource(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match JobRegistry::list(active) {
            Ok(statuses) => {
                let entries = statuses
                    .iter()
                    .take(MAX_LISTED_JOBS)
                    .map(|status| status.to_json())
                    .collect::<Vec<_>>();
                crate::text_resource(
                    id,
                    "icstudio://jobs",
                    &format!("{{\"jobs\":[{}]}}", entries.join(",")),
                )
            }
            Err(error) => error_response(id, job_error_code(&error), &error.to_string()),
        }
    }
}

/// Bounded JSON list of branches with their snapshot revisions.
fn branch_list_json(active: &std::path::Path) -> Result<String, ProjectBranchError> {
    let names = ProjectBranch::list(active)?;
    let mut entries = Vec::new();
    for name in names.iter().take(MAX_LISTED_BRANCHES) {
        let branch = ProjectBranch::open(active, name)?;
        entries.push(format!(
            "{{\"name\":{},\"revision\":{}}}",
            json_string(branch.name()),
            branch.snapshot().revision.0
        ));
    }
    Ok(format!(
        "{{\"branches\":[{}],\"truncated\":{}}}",
        entries.join(","),
        names.len() > MAX_LISTED_BRANCHES
    ))
}

fn branch_error_code(error: &ProjectBranchError) -> i32 {
    match error {
        ProjectBranchError::InvalidName(_) => -32602,
        ProjectBranchError::NotFound(_) | ProjectBranchError::AlreadyExists(_) => -32002,
        ProjectBranchError::Store(_)
        | ProjectBranchError::Project(_)
        | ProjectBranchError::Io(_) => -32001,
    }
}

fn review_error_code(error: &ReviewPackageError) -> i32 {
    match error {
        ReviewPackageError::InvalidId(_) => -32602,
        ReviewPackageError::AlreadyExists(_) => -32002,
        ReviewPackageError::Branch(inner) => branch_error_code(inner),
        ReviewPackageError::Io(_) => -32001,
    }
}

fn job_error_code(error: &JobError) -> i32 {
    match error {
        JobError::Invalid(_) => -32602,
        JobError::NotFound(_) | JobError::AlreadyExists(_) => -32002,
        JobError::Io(_) | JobError::Corrupt(_) => -32001,
    }
}
