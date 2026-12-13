//! Schema freeze: FNV-1a-64 of every `schemas/*.txt` contract file.
//!
//! `schemas/FROZEN` records `<file>  <hash>` lines. The parity test recomputes
//! the hashes and fails on any difference, so a schema change must update the
//! freeze file and the recorded audit deliberately.

use std::path::PathBuf;

use crate::audit::Report;

/// Parity engine id for the schema freeze family.
pub const ENGINE: &str = "schemas";
/// Recorded freeze file name.
pub const FROZEN_FILE: &str = "FROZEN";
/// Directory holding the language-neutral contracts.
pub const SCHEMAS_DIRECTORY: &str = "schemas";
/// Test that asserts the freeze.
pub const TEST_NAME: &str =
    "icstudio-parity/tests/audits.rs::the_schema_freeze_matches_the_frozen_hashes";

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn schemas_directory() -> PathBuf {
    repository_root().join(SCHEMAS_DIRECTORY)
}

/// One frozen schema file and its FNV-1a-64 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaEntry {
    pub file: String,
    pub hash: String,
}

/// The FNV-1a-64 digest of every current `schemas/*.txt`, sorted by name.
pub fn current_entries() -> Result<Vec<SchemaEntry>, String> {
    let directory = schemas_directory();
    let mut files = Vec::new();
    let entries = std::fs::read_dir(&directory)
        .map_err(|error| format!("read {}: {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", directory.display()))?;
        let path = entry.path();
        if !entry
            .file_type()
            .map_err(|error| format!("stat {}: {error}", path.display()))?
            .is_file()
        {
            continue;
        }
        if path.extension().and_then(|extension| extension.to_str()) != Some("txt") {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            files.push(name.to_string());
        }
    }
    files.sort();
    files
        .into_iter()
        .map(|file| {
            let bytes = std::fs::read(directory.join(&file))
                .map_err(|error| format!("read {file}: {error}"))?;
            Ok(SchemaEntry {
                file,
                hash: icstudio_platform::evidence::fnv1a64(&bytes),
            })
        })
        .collect()
}

/// Renders the `schemas/FROZEN` file content.
pub fn frozen_text(entries: &[SchemaEntry]) -> String {
    let mut out = String::new();
    out.push_str("# ICStudio schema freeze: FNV-1a-64 of every schemas/*.txt contract.\n");
    out.push_str("# Update deliberately (and .project/validation/schema-freeze.toml) when a schema changes.\n");
    out.push_str("# Format: <file>  <fnv1a64 hex>\n");
    for entry in entries {
        out.push_str(&format!("{}  {}\n", entry.file, entry.hash));
    }
    out
}

/// Parses `schemas/FROZEN`, rejecting malformed lines.
pub fn parse_frozen(text: &str) -> Result<Vec<SchemaEntry>, String> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let (Some(file), Some(hash), None) = (fields.next(), fields.next(), fields.next()) else {
            return Err(format!(
                "line {} is not '<file>  <hash>': {line}",
                index + 1
            ));
        };
        if hash.len() != 16 || !hash.chars().all(|character| character.is_ascii_hexdigit()) {
            return Err(format!(
                "line {} has an invalid FNV-1a-64 digest: {hash}",
                index + 1
            ));
        }
        entries.push(SchemaEntry {
            file: file.to_string(),
            hash: hash.to_ascii_lowercase(),
        });
    }
    Ok(entries)
}

/// The recorded `schemas/FROZEN` content.
pub fn recorded_frozen() -> Result<Vec<SchemaEntry>, String> {
    let path = schemas_directory().join(FROZEN_FILE);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    parse_frozen(&text)
}

/// Compares the current schema files with the recorded freeze.
pub fn audit() -> Report {
    let mut report = Report::new(
        "Schema freeze: every schemas/*.txt contract matches the recorded FNV-1a-64 digest",
    );
    let current = match current_entries() {
        Ok(entries) => entries,
        Err(error) => {
            report.record("schemas_are_readable", false, error);
            return report;
        }
    };
    let recorded = match recorded_frozen() {
        Ok(entries) => entries,
        Err(error) => {
            report.record("frozen_file_is_readable", false, error);
            return report;
        }
    };
    report.record(
        "frozen_file_is_readable",
        true,
        format!("schemas/{FROZEN_FILE} lists {} files", recorded.len()),
    );
    let current_names: Vec<&str> = current.iter().map(|entry| entry.file.as_str()).collect();
    let recorded_names: Vec<&str> = recorded.iter().map(|entry| entry.file.as_str()).collect();
    report.record(
        "frozen_file_lists_exactly_the_current_schemas",
        current_names == recorded_names,
        format!("current {current_names:?}; frozen {recorded_names:?}"),
    );
    let mut mismatched = Vec::new();
    for (current, recorded) in current.iter().zip(recorded.iter()) {
        if current.file == recorded.file && current.hash != recorded.hash {
            mismatched.push(format!(
                "{}: {} != {}",
                current.file, current.hash, recorded.hash
            ));
        }
    }
    report.record(
        "every_schema_digest_matches",
        mismatched.is_empty(),
        if mismatched.is_empty() {
            format!("{} digests match", current.len())
        } else {
            format!("mismatched digests: {mismatched:?}")
        },
    );
    report
}

/// Renders `.project/validation/schema-freeze.toml` from an audit report.
pub fn record_from(report: &Report) -> String {
    let entries = current_entries().unwrap_or_default();
    let recorded = recorded_frozen().unwrap_or_default();
    let matched = entries
        .iter()
        .filter(|entry| {
            recorded
                .iter()
                .any(|frozen| frozen.file == entry.file && frozen.hash == entry.hash)
        })
        .count();
    let mut out = String::new();
    out.push_str("# ICStudio schema freeze (M7).\n");
    out.push_str("# Generated deterministically by icstudio-parity; do not edit by hand.\n");
    out.push_str("schema_version = 1\n");
    out.push_str("tool = \"icstudio-parity\"\n");
    out.push_str(&format!("tool_version = \"{}\"\n", crate::TOOL_VERSION));
    out.push_str(&format!(
        "test = {}\n",
        crate::audit::toml_string(TEST_NAME)
    ));
    out.push_str(&format!(
        "schemas_directory = {}\n",
        crate::audit::toml_string(SCHEMAS_DIRECTORY)
    ));
    out.push_str(&format!(
        "frozen_file = {}\n",
        crate::audit::toml_string(&format!("{SCHEMAS_DIRECTORY}/{FROZEN_FILE}"))
    ));
    out.push_str("[summary]\n");
    out.push_str(&format!("files = {}\n", entries.len()));
    out.push_str(&format!("matched = {matched}\n"));
    out.push_str(&format!("mismatched = {}\n", entries.len() - matched));
    out.push_str(&format!("cases = {}\n", report.cases.len()));
    out.push_str(&format!("failed = {}\n", report.failed()));
    for entry in &entries {
        out.push_str("\n[[schema]]\n");
        out.push_str(&format!(
            "file = {}\n",
            crate::audit::toml_string(&entry.file)
        ));
        out.push_str(&format!(
            "fnv1a64 = {}\n",
            crate::audit::toml_string(&entry.hash)
        ));
        out.push_str(&format!(
            "status = {}\n",
            crate::audit::toml_string(if matched == entries.len() {
                "frozen"
            } else {
                "checked"
            })
        ));
    }
    out
}

/// The recorded audit text.
pub fn record() -> String {
    record_from(&audit())
}
