//! Stored experiment setups: `.icstudio/experiments/<name>.json`.
//!
//! Each setup is the document `{"kind":KIND,"spec":{...}}`, where `spec`
//! uses the MCP tool argument names per kind:
//!
//! - corners: `{schematic, param, values:[strings], measure}`
//! - montecarlo: `{schematic, measure, seed, samples,
//!   variations:[{parameter, uniform:{low,high}} |
//!   {parameter, normal:{mean,stddev}}]}`
//! - optimize: `{schematic, measure, target,
//!   parameters:[{name,low,high,start?}], maxIterations?, tolerance?}`
//! - sensitivity: `{schematic, measure, parameters:[names], stepScale?}`
//! - yield: `{schematic, measure, seed, samples, variations:[...],
//!   spec:{low,high}}` (variations in the montecarlo shape)
//!
//! This store mirrors the neighbouring [`crate::TechnologyStore`]
//! conventions: names are validated with `ProjectNames::component`
//! (`"experiment"`, 1..=128 bytes of `[A-Za-z0-9_.-]`, never `.` or `..`),
//! saves are create-only and refuse a clobber with
//! `experiment '<name>' already exists` (the stored file left unchanged), a
//! missing setup is the named error `unknown experiment '<name>'`, and
//! publishing writes and syncs a temporary sibling file and renames it onto
//! the destination (re-checking for an existing destination immediately
//! before the rename). The CLI and MCP surfaces share this store, so a
//! setup saved through one is listed, shown, run, and deleted through the
//! other identically.
//!
//! Save-time validation is shallow by design ([`experiment_validate_spec`]):
//! the kind must be known, and the required keys must be present with the
//! right JSON types (strings where strings belong, finite numbers where
//! numbers belong, unsigned integers for `seed`/`samples`/`maxIterations`,
//! arrays of the right element type, and exactly one of `uniform`/`normal`
//! per variation). Full semantic validation (declared parameters, bounds
//! ordering, sample ranges, duplicates, finite targets) happens at run
//! time through the per-kind execution paths, exactly as a direct
//! invocation would. One encoding constraint is checked at save (and again
//! at CLI argv conversion): a corners `values` entry must not contain `,`,
//! because the CLI `--values` grammar is comma-joined.
//!
//! The stored bytes are a canonical re-emission of the parsed spec: the
//! platform JSON reader preserves number source text and member order, and
//! [`experiment_canonical_json`] re-emits compact JSON with object keys
//! sorted recursively and number text preserved exactly (full precision, no
//! rounding). Extra keys in the spec are preserved in the stored document
//! and ignored at run time.
//!
//! Both the canonical stored document at save time and the stored file at
//! read time are capped at [`MAX_EXPERIMENT_SETUP_BYTES`]; an oversized
//! document is a named error naming it and its size. (Callers that read a
//! spec from a file apply the same cap to the input file as well.)
//!
//! Corrupt stored files are never silently skipped: `list`, `open`
//! (`show`), and `run` all validate every file they read and fail with
//! `invalid experiment '<name>': ...` naming the offending setup (a
//! malformed JSON document, an unknown kind, a missing/non-object `spec`,
//! or a spec that fails the same shallow validation as a save). `list`
//! therefore returns nothing when any stored file is corrupt. `delete`,
//! by contrast, does not validate the document: it removes the named file.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::names::ProjectNames;
use crate::store::STATE_DIRECTORY;

/// Directory under `.icstudio` holding saved experiment setups.
pub const EXPERIMENTS_DIRECTORY: &str = "experiments";
/// File extension of a stored experiment setup.
pub const EXPERIMENT_EXTENSION: &str = "json";

/// Maximum bytes of a saved experiment setup: the canonical stored
/// document at save time and the stored file at read time. Specs are small
/// by construction (the one-shot experiment commands are themselves
/// bounded), so 64 KiB is generous headroom, not a tight bound.
pub const MAX_EXPERIMENT_SETUP_BYTES: usize = 64 * 1024;

/// The experiment kinds a saved setup may name: exactly the one-shot
/// `experiment` subcommands it can be re-run as.
pub const EXPERIMENT_SETUP_KINDS: [&str; 5] =
    ["corners", "montecarlo", "optimize", "sensitivity", "yield"];

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error opening, validating, listing, or writing a stored experiment.
///
/// This follows the neighbouring [`crate::TechnologyStoreError`]
/// conventions: io failures, invalid names, and validation failures are
/// kept distinct, with named variants for a refused clobber and a missing
/// setup. The `Display` wordings are exactly the ones the CLI surfaces, so
/// both front ends can map the error through `to_string()` unchanged.
#[derive(Debug)]
pub enum ExperimentStoreError {
    /// A plain io failure with no experiment context (for example a
    /// directory-entry type failure while listing).
    Io(io::Error),
    /// The experiment name is not a valid single file-name component; the
    /// message is the `ProjectNames` wording verbatim.
    InvalidName(String),
    /// An experiment with this name is already stored; storing is
    /// create-only.
    AlreadyExists(String),
    /// No experiment is stored under this name.
    NotFound(String),
    /// The stored document is oversized: `stored experiment '<name>'
    /// exceeds 65536 bytes (got N bytes)`. At save time the size is the
    /// canonical document that would have been stored.
    Oversized { name: String, size: usize },
    /// The stored document `name` is corrupt; the reason follows the
    /// `invalid experiment '<name>': ` prefix.
    Invalid { name: String, reason: String },
    /// The spec failed shallow validation ([`experiment_validate_spec`]);
    /// the bare validation reason, which callers wrap with their own
    /// context (a spec file path, for example).
    InvalidSpec(String),
    /// Reading the stored experiment failed for a non-missing reason.
    Read { name: String, source: io::Error },
    /// Writing the staged temporary experiment file failed.
    Write { name: String, source: io::Error },
    /// Creating the experiments directory failed.
    CreateDirectory { path: PathBuf, source: io::Error },
    /// Reading the experiments directory (or one of its entries) failed.
    ReadDirectory { path: PathBuf, source: io::Error },
    /// Renaming the staged temporary file onto the destination failed.
    Store { name: String, source: io::Error },
    /// Removing the stored experiment failed.
    Delete { name: String, source: io::Error },
}

impl std::fmt::Display for ExperimentStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExperimentStoreError::Io(error) => write!(f, "{error}"),
            ExperimentStoreError::InvalidName(message) => f.write_str(message),
            ExperimentStoreError::AlreadyExists(name) => {
                write!(f, "experiment '{name}' already exists")
            }
            ExperimentStoreError::NotFound(name) => {
                write!(f, "unknown experiment '{name}'")
            }
            ExperimentStoreError::Oversized { name, size } => write!(
                f,
                "stored experiment '{name}' exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes (got {size} bytes)"
            ),
            ExperimentStoreError::Invalid { name, reason } => {
                write!(f, "invalid experiment '{name}': {reason}")
            }
            ExperimentStoreError::InvalidSpec(reason) => f.write_str(reason),
            ExperimentStoreError::Read { name, source } => {
                write!(f, "cannot read experiment '{name}': {source}")
            }
            ExperimentStoreError::Write { name, source } => {
                write!(f, "cannot write experiment '{name}': {source}")
            }
            ExperimentStoreError::CreateDirectory { path, source } => {
                write!(
                    f,
                    "cannot create experiment directory '{}': {source}",
                    path.display()
                )
            }
            ExperimentStoreError::ReadDirectory { path, source } => {
                write!(
                    f,
                    "cannot read experiment directory '{}': {source}",
                    path.display()
                )
            }
            ExperimentStoreError::Store { name, source } => {
                write!(f, "cannot store experiment '{name}': {source}")
            }
            ExperimentStoreError::Delete { name, source } => {
                write!(f, "cannot delete experiment '{name}': {source}")
            }
        }
    }
}

impl std::error::Error for ExperimentStoreError {}

impl From<io::Error> for ExperimentStoreError {
    fn from(error: io::Error) -> Self {
        ExperimentStoreError::Io(error)
    }
}

/// One stored experiment setup: its validated name, its kind, the parsed
/// per-kind `spec` value, and the whole stored document value
/// (`{"kind":..,"spec":..}`) as read from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredExperiment {
    pub name: String,
    pub kind: String,
    pub spec: JsonValue,
    pub document: JsonValue,
}

/// Durable store of saved experiment setups under a project root.
pub struct ExperimentStore;

impl ExperimentStore {
    /// `<project>/.icstudio/experiments`.
    pub fn root(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY).join(EXPERIMENTS_DIRECTORY)
    }

    /// Validated saved-experiment name, mirroring the technology store's
    /// `checked_name`: `ProjectNames` component rules plus the `.`/`..`
    /// file-name refusal, with the same message wordings.
    pub fn checked_name(name: &str) -> Result<String, ExperimentStoreError> {
        let checked = ProjectNames::component("experiment", name.to_string())
            .map_err(|error| ExperimentStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(ExperimentStoreError::InvalidName(format!(
                "experiment name '{checked}' is not a file name"
            )));
        }
        Ok(checked)
    }

    /// Path of the stored setup `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{EXPERIMENT_EXTENSION}")))
    }

    /// Stores `spec` as a new setup `name` of `kind`; returns the stored
    /// setup (with the canonical document parsed back).
    ///
    /// The name is validated and the spec shallow-validated
    /// ([`experiment_validate_spec`]) before anything is written, and the
    /// canonical document (`{"kind":..,"spec":..}` with sorted keys and
    /// preserved number text) is capped at [`MAX_EXPERIMENT_SETUP_BYTES`].
    /// If a setup with this name already exists, the save is refused with
    /// `experiment '<name>' already exists` and the stored file is left
    /// unchanged. Publishing writes and syncs a temporary sibling file and
    /// renames it onto the destination, re-checking for an existing
    /// destination immediately before the rename.
    pub fn save_new(
        project: &Path,
        name: &str,
        kind: &str,
        spec: &JsonValue,
    ) -> Result<StoredExperiment, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        experiment_validate_spec(kind, spec).map_err(ExperimentStoreError::InvalidSpec)?;
        // Canonical re-emission: `kind` sorts before `spec`, and the spec
        // is re-emitted by `experiment_canonical_json` (sorted keys, exact
        // number text).
        let document_text = format!(
            "{{\"kind\":{},\"spec\":{}}}",
            json_string(kind),
            experiment_canonical_json(spec)
        );
        if document_text.len() > MAX_EXPERIMENT_SETUP_BYTES {
            return Err(ExperimentStoreError::Oversized {
                name: checked,
                size: document_text.len(),
            });
        }
        let document = parse(&document_text).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: error.to_string(),
        })?;
        let destination = Self::path(project, &checked)?;
        if destination.exists() {
            return Err(ExperimentStoreError::AlreadyExists(checked));
        }
        let directory = Self::root(project);
        std::fs::create_dir_all(&directory).map_err(|error| {
            ExperimentStoreError::CreateDirectory {
                path: directory.clone(),
                source: error,
            }
        })?;
        let temporary = temporary_sibling(&destination);
        let staged = (|| -> Result<(), ExperimentStoreError> {
            write_synced(&temporary, document_text.as_bytes(), &checked)?;
            // Re-check at publish time so a clobber is refused rather than
            // silently renamed over.
            if destination.exists() {
                return Err(ExperimentStoreError::AlreadyExists(checked.clone()));
            }
            std::fs::rename(&temporary, &destination).map_err(|error| {
                ExperimentStoreError::Store {
                    name: checked.clone(),
                    source: error,
                }
            })?;
            Ok(())
        })();
        if staged.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        staged?;
        Ok(StoredExperiment {
            name: checked,
            kind: kind.to_string(),
            spec: spec.clone(),
            document,
        })
    }

    /// Reads, caps, parses, and shallow-validates the stored setup `name`.
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown experiment '<name>'`; an oversized file and every corrupt
    /// shape (not UTF-8, malformed JSON, a non-object document, a
    /// missing/non-string/unknown `kind`, a missing `spec`, or a spec
    /// failing shallow validation) are named errors as documented at the
    /// module level.
    pub fn open(project: &Path, name: &str) -> Result<StoredExperiment, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        let bytes = match std::fs::read(&destination) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ExperimentStoreError::NotFound(checked));
            }
            Err(error) => {
                return Err(ExperimentStoreError::Read {
                    name: checked,
                    source: error,
                });
            }
        };
        if bytes.len() > MAX_EXPERIMENT_SETUP_BYTES {
            return Err(ExperimentStoreError::Oversized {
                name: checked,
                size: bytes.len(),
            });
        }
        let text = String::from_utf8(bytes).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: format!("stored file is not valid UTF-8: {error}"),
        })?;
        let document = parse(&text).map_err(|error| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason: error.to_string(),
        })?;
        let invalid = |reason: String| ExperimentStoreError::Invalid {
            name: checked.clone(),
            reason,
        };
        if !matches!(document, JsonValue::Object(_)) {
            return Err(invalid(
                "expected a JSON object with 'kind' and 'spec'".to_string(),
            ));
        }
        let kind_value = document
            .get("kind")
            .ok_or_else(|| invalid("missing required field 'kind'".to_string()))?;
        let kind = kind_value
            .as_str()
            .ok_or_else(|| invalid("'kind' must be a string".to_string()))?;
        if !EXPERIMENT_SETUP_KINDS.contains(&kind) {
            return Err(invalid(format!(
                "unknown kind '{kind}'; expected 'corners', 'montecarlo', 'optimize', 'sensitivity', or 'yield'"
            )));
        }
        let spec = document
            .get("spec")
            .ok_or_else(|| invalid("missing required field 'spec'".to_string()))?;
        experiment_validate_spec(kind, spec)
            .map_err(|reason| invalid(format!("invalid spec for kind '{kind}': {reason}")))?;
        Ok(StoredExperiment {
            name: checked,
            kind: kind.to_string(),
            spec: spec.clone(),
            document,
        })
    }

    /// Every stored setup, sorted by name (each read and validated exactly
    /// as [`ExperimentStore::open`]); a missing directory is empty. A
    /// corrupt stored file fails the whole list with its named error.
    ///
    /// Only regular files with the `.json` suffix count (its suffix
    /// stripped); entries with any other suffix, and directories, are
    /// ignored.
    pub fn list(project: &Path) -> Result<Vec<StoredExperiment>, ExperimentStoreError> {
        let directory = Self::root(project);
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(ExperimentStoreError::ReadDirectory {
                    path: directory,
                    source: error,
                });
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| ExperimentStoreError::ReadDirectory {
                path: directory.clone(),
                source: error,
            })?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let entry_path = entry.path();
            if entry_path
                .extension()
                .and_then(|extension| extension.to_str())
                != Some(EXPERIMENT_EXTENSION)
            {
                continue;
            }
            if let Some(stem) = entry_path.file_stem().and_then(|stem| stem.to_str()) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        let mut stored = Vec::with_capacity(names.len());
        for name in &names {
            stored.push(Self::open(project, name)?);
        }
        Ok(stored)
    }

    /// Removes the stored setup `name` and returns its validated name.
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown experiment '<name>'`. The stored document is not read or
    /// validated, so a corrupt setup can still be deleted.
    pub fn delete(project: &Path, name: &str) -> Result<String, ExperimentStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        if !destination.exists() {
            return Err(ExperimentStoreError::NotFound(checked));
        }
        std::fs::remove_file(&destination).map_err(|error| ExperimentStoreError::Delete {
            name: checked.clone(),
            source: error,
        })?;
        Ok(checked)
    }
}

/// JSON string literal for `value` (the canonical writer's string form).
fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

/// Compact canonical JSON: object keys sorted recursively, number source
/// text preserved exactly as parsed.
pub fn experiment_canonical_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(raw) => raw.clone(),
        JsonValue::String(text) => json_string(text),
        JsonValue::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(experiment_canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        JsonValue::Object(object) => {
            let mut members: Vec<(&str, &JsonValue)> = object.iter().collect();
            members.sort_by(|left, right| left.0.cmp(right.0));
            format!(
                "{{{}}}",
                members
                    .iter()
                    .map(|(key, member)| format!(
                        "{}:{}",
                        json_string(key),
                        experiment_canonical_json(member)
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}

/// Required object field, in saved-spec shallow-validation messages.
pub fn experiment_required<'a>(
    object: &'a JsonValue,
    field: &str,
    label: &str,
) -> Result<&'a JsonValue, String> {
    object
        .get(field)
        .ok_or_else(|| format!("missing required field '{label}'"))
}

pub fn experiment_string_value<'a>(value: &'a JsonValue, label: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("'{label}' must be a string"))
}

/// Finite JSON number, returned as its exact source text (full precision).
pub fn experiment_number_value<'a>(value: &'a JsonValue, label: &str) -> Result<&'a str, String> {
    match value {
        JsonValue::Number(raw) if raw.parse::<f64>().is_ok_and(|number| number.is_finite()) => {
            Ok(raw)
        }
        _ => Err(format!("'{label}' must be a finite number")),
    }
}

pub fn experiment_array_value<'a>(
    value: &'a JsonValue,
    label: &str,
) -> Result<&'a [JsonValue], String> {
    value
        .as_array()
        .ok_or_else(|| format!("'{label}' must be an array"))
}

/// Unsigned-integer JSON number (`seed`, `samples`, `maxIterations`): an
/// integer-valued number, canonicalized to its `u64` value so spellings
/// like `42.0` run identically to `42`.
pub fn experiment_integer_value(value: &JsonValue, label: &str) -> Result<u64, String> {
    let invalid = || format!("'{label}' must be an unsigned 64-bit integer");
    let JsonValue::Number(raw) = value else {
        return Err(invalid());
    };
    if let Ok(integer) = raw.parse::<u64>() {
        return Ok(integer);
    }
    match raw.parse::<f64>() {
        Ok(number)
            if number.is_finite()
                && number.fract() == 0.0
                && (0.0..=u64::MAX as f64).contains(&number) =>
        {
            Ok(number as u64)
        }
        _ => Err(invalid()),
    }
}

pub fn experiment_spec_string<'a>(spec: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    experiment_string_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_number<'a>(spec: &'a JsonValue, field: &str) -> Result<&'a str, String> {
    experiment_number_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_integer(spec: &JsonValue, field: &str) -> Result<u64, String> {
    experiment_integer_value(experiment_required(spec, field, field)?, field)
}

pub fn experiment_spec_array<'a>(
    spec: &'a JsonValue,
    field: &str,
) -> Result<&'a [JsonValue], String> {
    experiment_array_value(experiment_required(spec, field, field)?, field)
}

/// Shallow validation of one montecarlo/yield `variations` array: each
/// entry is an object with a string `parameter` and exactly one
/// distribution object holding its two finite numbers.
fn experiment_validate_variations(spec: &JsonValue) -> Result<(), String> {
    let variations = experiment_spec_array(spec, "variations")?;
    for (index, entry) in variations.iter().enumerate() {
        let label = format!("variations[{index}]");
        if !matches!(entry, JsonValue::Object(_)) {
            return Err(format!("'{label}' must be an object"));
        }
        let parameter_label = format!("{label}.parameter");
        experiment_string_value(
            experiment_required(entry, "parameter", &parameter_label)?,
            &parameter_label,
        )?;
        let distribution_fields =
            |distribution: &JsonValue, fields: [&str; 2], kind_label: &str| -> Result<(), String> {
                if !matches!(distribution, JsonValue::Object(_)) {
                    return Err(format!("'{kind_label}' must be an object"));
                }
                for field in fields {
                    let field_label = format!("{kind_label}.{field}");
                    experiment_number_value(
                        experiment_required(distribution, field, &field_label)?,
                        &field_label,
                    )?;
                }
                Ok(())
            };
        match (entry.get("uniform"), entry.get("normal")) {
            (Some(_), Some(_)) => {
                return Err(format!(
                    "'{label}' must contain exactly one of 'uniform' or 'normal', found both"
                ));
            }
            (None, None) => {
                return Err(format!(
                    "'{label}' must contain exactly one of 'uniform' or 'normal', found neither"
                ));
            }
            (Some(distribution), None) => {
                distribution_fields(distribution, ["low", "high"], &format!("{label}.uniform"))?;
            }
            (None, Some(distribution)) => {
                distribution_fields(distribution, ["mean", "stddev"], &format!("{label}.normal"))?;
            }
        }
    }
    Ok(())
}

/// Shallow validation of a saved spec for `kind`: required keys present
/// with the right JSON types. Returns the bare reason; callers add the
/// file/experiment context.
pub fn experiment_validate_spec(kind: &str, spec: &JsonValue) -> Result<(), String> {
    if !matches!(spec, JsonValue::Object(_)) {
        return Err("'spec' must be a JSON object".to_string());
    }
    match kind {
        "corners" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "param")?;
            let values = experiment_spec_array(spec, "values")?;
            for (index, value) in values.iter().enumerate() {
                let label = format!("values[{index}]");
                let text = experiment_string_value(value, &label)?;
                if text.contains(',') {
                    return Err(format!(
                        "'{label}' must not contain ','; corner values are joined with ',' for --values"
                    ));
                }
            }
            experiment_spec_string(spec, "measure")?;
            Ok(())
        }
        "montecarlo" | "yield" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            experiment_spec_integer(spec, "seed")?;
            experiment_spec_integer(spec, "samples")?;
            experiment_validate_variations(spec)?;
            if kind == "yield" {
                let yield_spec = experiment_required(spec, "spec", "spec")?;
                if !matches!(yield_spec, JsonValue::Object(_)) {
                    return Err("'spec' must be an object".to_string());
                }
                experiment_number_value(
                    experiment_required(yield_spec, "low", "spec.low")?,
                    "spec.low",
                )?;
                experiment_number_value(
                    experiment_required(yield_spec, "high", "spec.high")?,
                    "spec.high",
                )?;
            }
            Ok(())
        }
        "optimize" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            experiment_spec_number(spec, "target")?;
            let parameters = experiment_spec_array(spec, "parameters")?;
            for (index, entry) in parameters.iter().enumerate() {
                let label = format!("parameters[{index}]");
                if !matches!(entry, JsonValue::Object(_)) {
                    return Err(format!("'{label}' must be an object"));
                }
                let field_label = format!("{label}.name");
                experiment_string_value(
                    experiment_required(entry, "name", &field_label)?,
                    &field_label,
                )?;
                for field in ["low", "high"] {
                    let field_label = format!("{label}.{field}");
                    experiment_number_value(
                        experiment_required(entry, field, &field_label)?,
                        &field_label,
                    )?;
                }
                if let Some(start) = entry.get("start") {
                    let field_label = format!("{label}.start");
                    experiment_number_value(start, &field_label)?;
                }
            }
            if let Some(max_iterations) = spec.get("maxIterations") {
                experiment_integer_value(max_iterations, "maxIterations")?;
            }
            if let Some(tolerance) = spec.get("tolerance") {
                experiment_number_value(tolerance, "tolerance")?;
            }
            Ok(())
        }
        "sensitivity" => {
            experiment_spec_string(spec, "schematic")?;
            experiment_spec_string(spec, "measure")?;
            let parameters = experiment_spec_array(spec, "parameters")?;
            for (index, value) in parameters.iter().enumerate() {
                experiment_string_value(value, &format!("parameters[{index}]"))?;
            }
            if let Some(step_scale) = spec.get("stepScale") {
                experiment_number_value(step_scale, "stepScale")?;
            }
            Ok(())
        }
        other => Err(format!(
            "unknown kind '{other}'; expected 'corners', 'montecarlo', \
             'optimize', 'sensitivity', or 'yield'"
        )),
    }
}

/// Unique sibling temporary path for a saved-setup atomic publish.
fn temporary_sibling(destination: &Path) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("experiment");
    destination.with_file_name(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        sequence
    ))
}

/// Writes and fsyncs one staged saved-setup file.
fn write_synced(path: &Path, bytes: &[u8], name: &str) -> Result<(), ExperimentStoreError> {
    let mut file = std::fs::File::create(path).map_err(|error| ExperimentStoreError::Write {
        name: name.to_string(),
        source: error,
    })?;
    file.write_all(bytes)
        .map_err(|error| ExperimentStoreError::Write {
            name: name.to_string(),
            source: error,
        })?;
    file.flush().map_err(|error| ExperimentStoreError::Write {
        name: name.to_string(),
        source: error,
    })?;
    file.sync_all()
        .map_err(|error| ExperimentStoreError::Write {
            name: name.to_string(),
            source: error,
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(label: &str) -> PathBuf {
        static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-experiment-store-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn corners_spec() -> JsonValue {
        parse(r#"{"schematic":"divider","param":"rval","values":["1k","2k"],"measure":"out"}"#)
            .unwrap()
    }

    #[test]
    fn save_open_list_round_trip_with_canonical_bytes() {
        let root = temporary("round-trip");
        assert_eq!(ExperimentStore::list(&root).unwrap(), Vec::new());
        // Keys deliberately out of order, with number spellings whose raw
        // text must survive the canonical re-emission exactly.
        let spec = parse(
            r#"{"measure":"out","seed":42.0,"samples":4,"schematic":"divider","variations":[{"uniform":{"high":3000.50,"low":1000},"parameter":"rval"}]}"#,
        )
        .unwrap();
        let stored = ExperimentStore::save_new(&root, "mc-setup", "montecarlo", &spec).unwrap();
        assert_eq!(stored.name, "mc-setup");
        assert_eq!(stored.kind, "montecarlo");
        assert_eq!(stored.spec, spec);
        let destination = ExperimentStore::path(&root, "mc-setup").unwrap();
        assert_eq!(
            destination,
            root.join(".icstudio")
                .join("experiments")
                .join("mc-setup.json")
        );
        // Stored bytes: sorted keys recursively, number text preserved.
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            r#"{"kind":"montecarlo","spec":{"measure":"out","samples":4,"schematic":"divider","seed":42.0,"variations":[{"parameter":"rval","uniform":{"high":3000.50,"low":1000}}]}}"#
        );
        let opened = ExperimentStore::open(&root, "mc-setup").unwrap();
        assert_eq!(opened.name, stored.name);
        assert_eq!(opened.kind, stored.kind);
        // The opened spec is the canonical member order read back from
        // disk; it is canonically equal to the saved spec and its document
        // is exactly the stored document.
        assert_eq!(
            experiment_canonical_json(&opened.spec),
            experiment_canonical_json(&spec)
        );
        assert_eq!(opened.document, stored.document);

        ExperimentStore::save_new(&root, "aaa", "corners", &corners_spec()).unwrap();
        let listed = ExperimentStore::list(&root).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|entry| (entry.name.as_str(), entry.kind.as_str()))
                .collect::<Vec<_>>(),
            [("aaa", "corners"), ("mc-setup", "montecarlo")]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn canonical_json_sorts_keys_and_preserves_number_text() {
        let value = parse(r#"{"b":[2e3,{"d":1.50,"a":null}],"a":true}"#).unwrap();
        assert_eq!(
            experiment_canonical_json(&value),
            r#"{"a":true,"b":[2e3,{"a":null,"d":1.50}]}"#
        );
    }

    #[test]
    fn save_new_refuses_to_clobber_and_leaves_the_file_unchanged() {
        let root = temporary("clobber");
        ExperimentStore::save_new(&root, "setup1", "corners", &corners_spec()).unwrap();
        let destination = ExperimentStore::path(&root, "setup1").unwrap();
        let before = std::fs::read(&destination).unwrap();
        let other =
            parse(r#"{"schematic":"divider","param":"rval","values":["7k"],"measure":"out"}"#)
                .unwrap();
        let error = ExperimentStore::save_new(&root, "setup1", "corners", &other).unwrap_err();
        assert_eq!(error.to_string(), "experiment 'setup1' already exists");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        assert_eq!(ExperimentStore::list(&root).unwrap().len(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_must_be_single_safe_components() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                ExperimentStore::path(root, name).is_err(),
                "name '{name}' must be rejected"
            );
        }
        let too_long = "a".repeat(129);
        assert!(ExperimentStore::path(root, &too_long).is_err());
        assert!(ExperimentStore::path(root, "setup-1_v2").is_ok());
        assert_eq!(
            ExperimentStore::path(root, "setup1").unwrap(),
            Path::new("/tmp/project/.icstudio/experiments/setup1.json")
        );
        assert_eq!(
            ExperimentStore::checked_name(".").unwrap_err().to_string(),
            "experiment name '.' is not a file name"
        );
        assert!(
            ExperimentStore::checked_name("../evil")
                .unwrap_err()
                .to_string()
                .contains("experiment name '../evil' contains unsupported characters")
        );

        // A rejected name stores nothing (not even the directory).
        let directory = temporary("invalid-name");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                ExperimentStore::save_new(&directory, name, "corners", &corners_spec()).is_err()
            );
            assert!(ExperimentStore::open(&directory, name).is_err());
            assert!(ExperimentStore::delete(&directory, name).is_err());
        }
        assert!(!ExperimentStore::root(&directory).exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn open_and_delete_of_a_missing_setup_are_named_errors() {
        let root = temporary("missing");
        assert_eq!(
            ExperimentStore::open(&root, "missing")
                .unwrap_err()
                .to_string(),
            "unknown experiment 'missing'"
        );
        assert_eq!(
            ExperimentStore::delete(&root, "missing")
                .unwrap_err()
                .to_string(),
            "unknown experiment 'missing'"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delete_removes_the_setup_without_validating_it() {
        let root = temporary("delete");
        ExperimentStore::save_new(&root, "setup1", "corners", &corners_spec()).unwrap();
        assert_eq!(ExperimentStore::delete(&root, "setup1").unwrap(), "setup1");
        assert!(!ExperimentStore::path(&root, "setup1").unwrap().exists());
        assert_eq!(ExperimentStore::list(&root).unwrap(), Vec::new());

        // Even a corrupt stored file can be deleted (delete never reads it).
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        std::fs::write(ExperimentStore::root(&root).join("broken.json"), "not json").unwrap();
        assert_eq!(ExperimentStore::delete(&root, "broken").unwrap(), "broken");
        assert!(!ExperimentStore::root(&root).join("broken.json").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_ignores_non_json_entries() {
        let root = temporary("list");
        ExperimentStore::save_new(&root, "beta", "corners", &corners_spec()).unwrap();
        ExperimentStore::save_new(&root, "alpha", "corners", &corners_spec()).unwrap();
        let directory = ExperimentStore::root(&root);
        std::fs::write(directory.join("notes.txt"), "not a setup").unwrap();
        std::fs::write(directory.join("no-extension"), "not a setup").unwrap();
        std::fs::create_dir_all(directory.join("subdir.json")).unwrap();
        let names: Vec<String> = ExperimentStore::list(&root)
            .unwrap()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["alpha", "beta"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn corrupt_stored_files_are_named_errors_and_fail_the_whole_list() {
        let root = temporary("corrupt");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(
                ExperimentStore::root(&root).join(format!("{name}.json")),
                text,
            )
            .unwrap();
        };

        write("corrupt", "not json");
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("invalid experiment 'corrupt':"),
            "{error}"
        );
        assert!(ExperimentStore::list(&root).is_err());

        write("corrupt", r#"{"kind":"bogus","spec":{}}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("unknown kind 'bogus'"),
            "{error}"
        );

        write("corrupt", r#"{"spec":{}}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("missing required field 'kind'"),
            "{error}"
        );

        write("corrupt", r#"{"kind":"corners"}"#);
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("missing required field 'spec'"),
            "{error}"
        );

        write("corrupt", "[1,2]");
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error.to_string().contains("expected a JSON object"),
            "{error}"
        );

        // A shallow-invalid spec names the kind and the bare reason.
        write(
            "corrupt",
            r#"{"kind":"corners","spec":{"schematic":"divider"}}"#,
        );
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid spec for kind 'corners': missing required field 'param'"),
            "{error}"
        );

        // Non-UTF-8 stored bytes are likewise a named corrupt-file error.
        std::fs::write(
            ExperimentStore::root(&root).join("corrupt.json"),
            [0xff, 0xfe],
        )
        .unwrap();
        let error = ExperimentStore::open(&root, "corrupt").unwrap_err();
        assert!(error.to_string().contains("not valid UTF-8"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_stored_file_is_a_named_error() {
        let root = temporary("oversized");
        std::fs::create_dir_all(ExperimentStore::root(&root)).unwrap();
        let text = format!("{{}} {}", " ".repeat(MAX_EXPERIMENT_SETUP_BYTES));
        std::fs::write(ExperimentStore::root(&root).join("big.json"), &text).unwrap();
        let error = ExperimentStore::open(&root, "big").unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes")),
            "{error}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_oversized_canonical_document_is_refused_at_save_and_stores_nothing() {
        let root = temporary("oversized-save");
        let blob = "a".repeat(MAX_EXPERIMENT_SETUP_BYTES);
        let spec = parse(&format!(
            r#"{{"schematic":"divider","param":"rval","values":["1k"],"measure":"out","blob":"{blob}"}}"#
        ))
        .unwrap();
        let error = ExperimentStore::save_new(&root, "big", "corners", &spec).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("exceeds {MAX_EXPERIMENT_SETUP_BYTES} bytes")),
            "{error}"
        );
        assert!(!ExperimentStore::path(&root, "big").unwrap().exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shallow_validation_reasons_match_the_cli_wordings() {
        let root = Path::new("/tmp/project");
        let cases: &[(&str, &str, &str)] = &[
            (
                "bogus",
                r#"{"schematic":"divider","param":"rval","values":["1k"],"measure":"out"}"#,
                "unknown kind 'bogus'; expected 'corners', 'montecarlo', 'optimize', 'sensitivity', or 'yield'",
            ),
            (
                "corners",
                r#"{"schematic":"divider"}"#,
                "missing required field 'param'",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":3,"values":["1k"],"measure":"out"}"#,
                "'param' must be a string",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":"1k","measure":"out"}"#,
                "'values' must be an array",
            ),
            (
                "corners",
                r#"{"schematic":"divider","param":"rval","values":["1,k"],"measure":"out"}"#,
                "'values[0]' must not contain ','; corner values are joined with ',' for --values",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":"42","samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "'seed' must be an unsigned 64-bit integer",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000}}]}"#,
                "missing required field 'variations[0].normal.stddev'",
            ),
            (
                "montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000},"normal":{"mean":2000,"stddev":100}}]}"#,
                "'variations[0]' must contain exactly one of 'uniform' or 'normal', found both",
            ),
            (
                "yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
                "missing required field 'spec'",
            ),
        ];
        for (kind, text, needle) in cases {
            let spec = parse(text).unwrap();
            assert_eq!(
                experiment_validate_spec(kind, &spec).unwrap_err(),
                *needle,
                "{kind} {text}"
            );
            // The same reason surfaces through save_new, storing nothing.
            let directory = temporary("validate-save");
            let error = ExperimentStore::save_new(&directory, "setup", kind, &spec).unwrap_err();
            assert_eq!(error.to_string(), *needle, "{kind}");
            assert!(!ExperimentStore::root(&directory).exists());
            let _ = root;
            std::fs::remove_dir_all(directory).unwrap();
        }
        // A non-object spec is its own reason.
        assert_eq!(
            experiment_validate_spec("corners", &parse("[1]").unwrap()).unwrap_err(),
            "'spec' must be a JSON object"
        );
        // Integer spellings like `42.0` are accepted and canonicalized.
        assert_eq!(
            experiment_spec_integer(&parse(r#"{"seed":42.0}"#).unwrap(), "seed").unwrap(),
            42
        );
    }
}
