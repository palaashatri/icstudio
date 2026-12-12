//! Evidence services for the programme: truth score, capability report, MCP
//! lock, checkpoints, and the repository licence posture.
//!
//! The truth score is conservative by construction: it is the sum of milestone
//! weight times completion, and completion is only raised by reviewed,
//! accepted checkpoints. Rust port of `dev.icstudio.platform.evidence`.

use std::path::{Path, PathBuf};

use crate::json::{JsonValue, escape, parse};
use crate::licence::LicencePolicy;

/// `.project/truth.json`.
pub const TRUTH_PATH: &str = ".project/truth.json";
/// `.project/capabilities.json`.
pub const CAPABILITIES_PATH: &str = ".project/capabilities.json";
/// Locked MCP protocol revision.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
/// `toolchains/mcp.lock`.
pub const MCP_LOCK_PATH: &str = "toolchains/mcp.lock";
/// `.project/checkpoints`.
pub const CHECKPOINT_DIRECTORY: &str = ".project/checkpoints";

const REQUIRED_CAPABILITIES: &[&str] = &[
    "CAP-INFRA-BOOT",
    "CAP-PROJ-DB",
    "CAP-MCP-BASE",
    "CAP-SIM-DC",
    "CAP-LAY-EDIT",
    "CAP-DRC",
    "CAP-LVS",
    "CAP-PEX-RC",
    "CAP-EM-3D",
    "CAP-PHOTONICS",
    "CAP-FLOW-OPENPDK",
    "CAP-RELEASE",
];

const REQUIRED_FILES: &[&str] = &[
    "AGENTS.md",
    "LICENSE",
    "rust/Cargo.toml",
    "rust/Cargo.lock",
    CAPABILITIES_PATH,
    TRUTH_PATH,
    MCP_LOCK_PATH,
];

/// Evidence/checkpoint error with a stable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceError(pub String);

impl std::fmt::Display for EvidenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EvidenceError {}

impl From<std::io::Error> for EvidenceError {
    fn from(error: std::io::Error) -> Self {
        EvidenceError(error.to_string())
    }
}

impl From<crate::json::JsonError> for EvidenceError {
    fn from(error: crate::json::JsonError) -> Self {
        EvidenceError(error.0)
    }
}

fn invalid(message: impl Into<String>) -> EvidenceError {
    EvidenceError(message.into())
}

/// Programme evidence services.
pub struct ProgrammeEvidence;

impl ProgrammeEvidence {
    /// Conservative truth score: sum of `weight * completion` over milestones.
    pub fn truth_score(root: &Path) -> Result<f64, EvidenceError> {
        let truth = read_object(&root.join(TRUTH_PATH))?;
        let milestones = match truth.get("milestones") {
            Some(JsonValue::Array(items)) => items,
            _ => return Err(invalid("truth file contains no milestone records")),
        };
        let mut score = 0.0;
        let mut count = 0usize;
        for item in milestones {
            let milestone = as_object(item)?;
            let weight = number(milestone.get("weight"), "truth milestone is missing weight")?;
            let completion = number(
                milestone.get("completion"),
                "truth milestone is missing completion",
            )?;
            if !(0.0..=1.0).contains(&completion) {
                return Err(invalid(format!(
                    "milestone completion must be between 0 and 1, got {completion}"
                )));
            }
            score += weight * completion;
            count += 1;
        }
        if count == 0 {
            return Err(invalid("truth file contains no milestone records"));
        }
        Ok(score)
    }

    /// The `reported_score` recorded in the truth file.
    pub fn reported_truth_score(root: &Path) -> Result<f64, EvidenceError> {
        let truth = read_object(&root.join(TRUTH_PATH))?;
        number(
            truth.get("reported_score"),
            "truth file is missing reported_score",
        )
    }

    /// Validate the programme state: required files, capabilities, MCP lock, truth, licence.
    pub fn validate_project_state(root: &Path) -> Result<(), EvidenceError> {
        for relative in REQUIRED_FILES {
            if !root.join(relative).is_file() {
                return Err(invalid(format!(
                    "required project file is missing: {}",
                    root.join(relative).display()
                )));
            }
        }
        let capabilities = std::fs::read_to_string(root.join(CAPABILITIES_PATH))?;
        for capability in REQUIRED_CAPABILITIES {
            if !capabilities.contains(capability) {
                return Err(invalid(format!("capability state is missing {capability}")));
            }
        }
        let lock = std::fs::read_to_string(root.join(MCP_LOCK_PATH))?;
        let lock = lock.trim();
        if lock != MCP_PROTOCOL_VERSION {
            return Err(invalid(format!(
                "MCP lock mismatch: expected {MCP_PROTOCOL_VERSION}, found {lock}"
            )));
        }
        let computed = Self::truth_score(root)?;
        let reported = Self::reported_truth_score(root)?;
        if (computed - reported).abs() > 1e-9 {
            return Err(invalid(format!(
                "truth score mismatch: computed {computed:.2}, reported {reported:.2}"
            )));
        }
        Self::static_licence_check(root)
    }

    /// Verify the repository MIT licence and that every workspace crate declares it.
    pub fn static_licence_check(root: &Path) -> Result<(), EvidenceError> {
        let licence = std::fs::read_to_string(root.join("LICENSE"))?;
        if !licence.contains("MIT License") || !licence.contains("Permission is hereby granted") {
            return Err(invalid("workspace licence is not MIT"));
        }
        let workspace = root.join("rust");
        let entries = std::fs::read_dir(&workspace).map_err(|_| {
            invalid(format!(
                "Rust workspace is missing: {}",
                workspace.display()
            ))
        })?;
        let mut crates = 0usize;
        for entry in entries {
            let entry = entry?;
            let manifest = entry.path().join("Cargo.toml");
            if !entry.file_type()?.is_dir() || !manifest.is_file() {
                continue;
            }
            let cargo_toml = std::fs::read_to_string(&manifest)?;
            if !declares_mit(&cargo_toml) {
                return Err(invalid(format!(
                    "{} does not declare license = \"MIT\"",
                    entry.path().display()
                )));
            }
            crates += 1;
        }
        if crates == 0 {
            return Err(invalid("Rust workspace contains no crate manifests"));
        }
        Ok(())
    }

    /// Markdown capability matrix with the conservative truth score.
    pub fn capability_report_markdown(root: &Path) -> Result<String, EvidenceError> {
        let capabilities = read_object(&root.join(CAPABILITIES_PATH))?;
        let records = match capabilities.get("capabilities") {
            Some(JsonValue::Array(items)) if !items.is_empty() => items,
            _ => return Err(invalid("capability state contains no capability records")),
        };
        let score = Self::truth_score(root)?;
        let mut report = String::from("# ICStudio capability report\n\n");
        report.push_str(&format!("**Truth score:** {score:.2}/100\n\n"));
        report.push_str("| Capability | Description | Status | Tier |\n");
        report.push_str("|---|---|---:|---:|\n");
        for item in records {
            let record = as_object(item)?;
            let id = string(record.get("id"), "id")?;
            let name = record.get("name").and_then(JsonValue::as_str).unwrap_or(id);
            let status = record
                .get("status")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown");
            let tier = record.get("tier").and_then(JsonValue::as_i64).unwrap_or(0);
            report.push_str(&format!("| `{id}` | {name} | {status} | {tier} |\n"));
        }
        Ok(report)
    }

    /// Create an immutable checkpoint manifest binding the capability and truth state.
    pub fn create_checkpoint(root: &Path, name: &str) -> Result<PathBuf, EvidenceError> {
        validate_checkpoint_name(name)?;
        Self::validate_project_state(root)?;
        let directory = root.join(CHECKPOINT_DIRECTORY);
        std::fs::create_dir_all(&directory)?;
        let destination = directory.join(format!("{name}.json"));
        let capabilities = std::fs::read(root.join(CAPABILITIES_PATH))?;
        let truth = std::fs::read(root.join(TRUTH_PATH))?;
        let created_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let manifest = format!(
            "{{\n  \"schema_version\": 1,\n  \"name\": \"{}\",\n  \"created_unix\": {},\n  \"git_commit\": \"{}\",\n  \"capabilities_hash\": \"{}\",\n  \"truth_hash\": \"{}\",\n  \"truth_score\": {:.2}\n}}\n",
            escape(name),
            created_unix,
            escape(&current_git_commit(root)),
            fnv1a64(&capabilities),
            fnv1a64(&truth),
            Self::truth_score(root)?
        );
        use std::io::Write;
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(invalid(format!(
                    "checkpoint already exists: {}",
                    destination.display()
                )));
            }
            Err(error) => return Err(error.into()),
        };
        file.write_all(manifest.as_bytes())?;
        Ok(destination)
    }

    /// Resume only while the capability and truth state still match the checkpoint.
    pub fn resume_check(root: &Path, name: &str) -> Result<(), EvidenceError> {
        validate_checkpoint_name(name)?;
        Self::validate_project_state(root)?;
        let checkpoint =
            read_object(&root.join(CHECKPOINT_DIRECTORY).join(format!("{name}.json")))?;
        let expected_capabilities =
            string(checkpoint.get("capabilities_hash"), "capabilities_hash")?;
        let expected_truth = string(checkpoint.get("truth_hash"), "truth_hash")?;
        let actual_capabilities = fnv1a64(&std::fs::read(root.join(CAPABILITIES_PATH))?);
        let actual_truth = fnv1a64(&std::fs::read(root.join(TRUTH_PATH))?);
        if expected_capabilities != actual_capabilities {
            return Err(invalid(format!(
                "capability state differs from checkpoint {name}: expected {expected_capabilities}, got {actual_capabilities}"
            )));
        }
        if expected_truth != actual_truth {
            return Err(invalid(format!(
                "truth state differs from checkpoint {name}: expected {expected_truth}, got {actual_truth}"
            )));
        }
        Ok(())
    }

    /// FNV-1a 64-bit digest rendered as 16 lowercase hexadecimal digits.
    pub fn fnv1a64(bytes: &[u8]) -> String {
        fnv1a64(bytes)
    }
}

/// Free-function form of [`ProgrammeEvidence::fnv1a64`].
pub fn fnv1a64(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for value in bytes {
        hash ^= u64::from(*value);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

fn validate_checkpoint_name(name: &str) -> Result<(), EvidenceError> {
    if !name.starts_with("CP-") {
        return Err(invalid("checkpoint names must start with CP-"));
    }
    let suffix = &name[3..];
    if suffix.len() > 93
        || !suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(invalid("checkpoint name contains unsafe characters"));
    }
    Ok(())
}

fn current_git_commit(root: &Path) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("HEAD")
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if text.is_empty() {
                "unknown".to_string()
            } else {
                text
            }
        }
        _ => "unknown".to_string(),
    }
}

fn declares_mit(cargo_toml: &str) -> bool {
    cargo_toml
        .lines()
        .map(str::trim)
        .any(|line| line == "license = \"MIT\"" || line == "license = 'MIT'")
}

fn read_object(path: &Path) -> Result<crate::json::JsonObject, EvidenceError> {
    if !path.is_file() {
        return Err(invalid(format!(
            "failed to read {}: no such file",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let parsed = parse(&text)?;
    Ok(as_object(&parsed)?.clone())
}

fn as_object(value: &JsonValue) -> Result<&crate::json::JsonObject, EvidenceError> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(invalid("JSON value is not an object")),
    }
}

fn number(value: Option<&JsonValue>, missing: &str) -> Result<f64, EvidenceError> {
    value
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| invalid(missing))
}

fn string<'a>(value: Option<&'a JsonValue>, key: &str) -> Result<&'a str, EvidenceError> {
    value
        .and_then(JsonValue::as_str)
        .ok_or_else(|| invalid(format!("missing JSON string field '{key}'")))
}

/// Check a CycloneDX SBOM against the licence allowlist (helper mirroring `LicencePolicy.check`).
pub fn check_sbom(path: &Path) -> Result<Vec<String>, EvidenceError> {
    LicencePolicy::check(path).map_err(|e| EvidenceError(e.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_matches_published_test_vectors() {
        assert_eq!(fnv1a64(b""), "cbf29ce484222325");
        assert_eq!(fnv1a64(b"a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a64(b"foobar"), "85944171f73967e8");
    }

    #[test]
    fn checkpoint_names_are_scoped() {
        assert_eq!(
            validate_checkpoint_name("../escape").unwrap_err().0,
            "checkpoint names must start with CP-"
        );
        assert!(validate_checkpoint_name("CP-ORACLE").is_ok());
        assert!(validate_checkpoint_name("CP-a/b").is_err());
    }
}
