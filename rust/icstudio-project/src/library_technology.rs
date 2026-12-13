//! Per-library and per-cell technology assignment: which stored
//! technology name each project library, and optionally each specific
//! cell within a library, uses.
//!
//! The registry binds a library name — and, for a cell entry, one cell
//! name within that library — to one technology name. Internally it is
//! keyed by `(library, cell)`, where `cell` is [`None`] for the
//! library rung and [`Some`] for a specific cell. Technology names are
//! the names under which [`crate::TechnologyStore`] stores LEF
//! libraries; this module only records *which* name a library or cell
//! uses, and only in memory until saved. Whether a named technology
//! actually exists in the store is checked at resolve time by the
//! caller, not here.
//!
//! Assignments persist deterministically to
//! `<root>/.icstudio/library-technology.json`. The writer always
//! writes schema version 2:
//! `{"schemaVersion":2,"libraries":[{"library":"<name>","cell":"<cell>"|null,"technology":"<name>"}]}`
//! rendered with 2-space indent like `view-links.json`, the `cell` key
//! always present (`null` for the library rung), entries sorted by
//! `(library, cell)` with the library rung (`None`) first because the
//! backing store is a `BTreeMap` keyed by `(library, cell)`. The
//! reader also accepts schema version 1 files, whose entries have no
//! `cell` key and load as library-rung entries; a `cell` field in a
//! version 1 entry is rejected as an unsupported field (version
//! discipline: fields belong to the schema version that defines
//! them), and a version 2 entry must carry `cell` as a string or
//! `null`. Strict unknown-field rejection applies at both versions.
//! Duplicate `(library, cell)` entries are rejected. Saves write a
//! temporary file, fsync it, and rename it over the destination, so a
//! reader never observes a partial file. Loading uses the strict
//! platform JSON reader (duplicate keys and trailing data are
//! rejected); a missing file loads as an empty registry.
//!
//! Library and cell names validate with
//! [`ProjectNames`](crate::ProjectNames); technology names use the
//! stored-technology rule ([`crate::TechnologyStore`]):
//! `[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or `..`.
//!
//! [`effective_technology_for_layout`] resolves a stored layout's
//! effective technology by the precedence sidecar, then the per-cell
//! registry, then the per-library registry (both via reverse
//! view-link lookup), then the workspace name; see its documentation
//! for the full chain, the no-fallback-on-a-broken-rung rule, and the
//! ambiguity policy. **An unlinked layout — the common case — has no
//! cell or library rung at all and falls silently through to the
//! workspace name.**
//!
//! # Crash window and branch semantics
//!
//! Direct saves ([`LibraryTechnologies::save`]) refuse with a named
//! error while a manager-journal intent (`revision-*.mgrready`
//! under `.icstudio/journal`, published by `icstudio-command`'s
//! manager commits) is pending recovery, mirroring the
//! manager-commit recovery gate: a direct write must never land on
//! registries a committed manager operation has not finished
//! updating, only for the intent's roll-forward to silently
//! overwrite it. The journal-owned after-image saves (manager
//! commit step 4 and recovery roll-forward) use
//! [`LibraryTechnologies::save_journaled`] instead; see its
//! documentation.
//!
//! This registry is **not transactional** with the authoritative project
//! snapshot (`project.icst`): it is a separate file, saved separately.
//! A crash between saving the snapshot and saving this registry can
//! leave stale entries (for a library or cell that was
//! renamed/deleted/copied in the snapshot but not yet here) or miss a
//! new entry. The snapshot is authoritative — entries naming libraries
//! or cells the snapshot does not contain are ignored at resolve time
//! — and the `rename_library` / `drop_library` / `copy_library` and
//! `rename_cell` / `drop_cell` / `copy_cell` fix-ups are idempotent
//! and self-healing, so re-running them after a crash converges (a
//! copy onto an identical destination is skipped; a rename/drop with
//! no source entry affects nothing). Like `view-links.json` this
//! registry is not branch-scoped: branches carry only `project.icst`,
//! while `library-technology.json` stays with the working project.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::store::{ProjectStore, ensure_no_pending_manager_intent, replace_atomic};
use crate::{LayoutStore, LayoutStoreError, LinkKind, Project, ProjectNames, ViewLinks};

/// File name of the persisted library-technology registry inside `.icstudio`.
pub const LIBRARY_TECHNOLOGY_FILE: &str = "library-technology.json";
/// Temporary file name used for atomic registry writes.
pub const LIBRARY_TECHNOLOGY_TEMP_FILE: &str = "library-technology.json.tmp";
/// Current (writer) schema version of `library-technology.json`.
/// Version 2 entries always carry a `cell` key: a cell name for the
/// per-cell rung, `null` for the per-library rung.
pub const LIBRARY_TECHNOLOGY_SCHEMA_VERSION: u32 = 2;
/// Legacy schema version accepted by the reader: entries have only
/// `library` and `technology` and load as library-rung entries. A
/// `cell` field in a version 1 entry is rejected as unsupported.
const LIBRARY_TECHNOLOGY_LEGACY_SCHEMA_VERSION: i64 = 1;

/// Error loading, saving, or fixing up the library-technology registry.
#[derive(Debug)]
pub enum LibraryTechnologiesError {
    /// Filesystem failure reading or writing `library-technology.json`.
    Io(io::Error),
    /// The persisted file is malformed or has an unsupported schema
    /// version or a duplicate `(library, cell)` entry.
    Invalid(String),
    /// A library or technology name is not a safe component.
    InvalidName(String),
    /// A rename/copy destination library already has an assignment.
    /// Fix-up operations check this before mutating, so the registry is
    /// unchanged when this error is returned.
    DestinationExists(String),
}

impl std::fmt::Display for LibraryTechnologiesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LibraryTechnologiesError::Io(error) => {
                write!(f, "library-technology file error: {error}")
            }
            LibraryTechnologiesError::Invalid(message) => f.write_str(message),
            LibraryTechnologiesError::InvalidName(message) => f.write_str(message),
            LibraryTechnologiesError::DestinationExists(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LibraryTechnologiesError {}

/// Singular alias for [`LibraryTechnologiesError`].
pub type LibraryTechnologyError = LibraryTechnologiesError;

impl From<io::Error> for LibraryTechnologiesError {
    fn from(error: io::Error) -> Self {
        LibraryTechnologiesError::Io(error)
    }
}

impl From<crate::ProjectNamesError> for LibraryTechnologiesError {
    fn from(error: crate::ProjectNamesError) -> Self {
        LibraryTechnologiesError::InvalidName(error.to_string())
    }
}

/// Validates a library name with the project name rules.
fn validate_library(value: &str) -> Result<String, LibraryTechnologiesError> {
    Ok(ProjectNames::component("library", value.to_string())?)
}

/// Validates a cell name with the project name rules.
fn validate_cell(value: &str) -> Result<String, LibraryTechnologiesError> {
    Ok(ProjectNames::component("cell", value.to_string())?)
}

/// Validates a technology name: project name rules for kind `technology`
/// (`[A-Za-z0-9_.-]`, 1..=128 bytes) plus never `.` or `..`, mirroring
/// the stored-technology name rule in [`crate::TechnologyStore`].
fn validate_technology(value: &str) -> Result<String, LibraryTechnologiesError> {
    let checked = ProjectNames::component("technology", value.to_string())?;
    if checked == "." || checked == ".." {
        return Err(LibraryTechnologiesError::InvalidName(format!(
            "technology name '{checked}' is not a file name"
        )));
    }
    Ok(checked)
}

/// Key identifying one registry assignment: `(library, cell)`, where
/// `cell` is [`None`] for the library rung and [`Some`] for the
/// per-cell rung. `None` sorts before any `Some`, so the library rung
/// of a library always precedes its cell entries.
pub type LibraryTechnologyKey = (String, Option<String>);

/// One registry assignment: the technology recorded for a library
/// (`cell == None`) or for one cell of a library (`cell == Some(..)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTechnologyEntry {
    /// Library the assignment applies to.
    pub library: String,
    /// Cell the assignment applies to, or [`None`] for the whole library.
    pub cell: Option<String>,
    /// Stored-technology name assigned to the library or cell.
    pub technology: String,
}

/// Per-library and per-cell technology assignments, keyed by
/// `(library, cell)` — [`None`] cell for the library rung.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryTechnologies {
    entries: BTreeMap<LibraryTechnologyKey, String>,
}

impl LibraryTechnologies {
    /// An empty registry.
    pub fn new() -> Self {
        LibraryTechnologies {
            entries: BTreeMap::new(),
        }
    }

    /// `<root>/.icstudio/library-technology.json`.
    pub fn file_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(LIBRARY_TECHNOLOGY_FILE)
    }

    /// Alias for [`LibraryTechnologies::file_path`].
    pub fn path(root: &Path) -> PathBuf {
        Self::file_path(root)
    }

    /// Temporary sibling used for atomic saves.
    pub fn temp_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(LIBRARY_TECHNOLOGY_TEMP_FILE)
    }

    /// Loads the registry stored under `root`; a missing file is empty.
    pub fn load(root: &Path) -> Result<Self, LibraryTechnologiesError> {
        let path = Self::file_path(root);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_json(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(LibraryTechnologies::new()),
            Err(error) => Err(LibraryTechnologiesError::Io(error)),
        }
    }

    /// Persists `registry` to `<root>/.icstudio/library-technology.json`
    /// atomically (temporary file, fsync, rename), creating `.icstudio`
    /// if needed.
    ///
    /// This is the direct-writer entry point (CLI/MCP/UI attach,
    /// detach, and technology-toggle flows): it refuses with a
    /// named [`LibraryTechnologiesError::Io`] (`InvalidData`,
    /// "manager journal recovery pending: manager intent revision
    /// <n> …") before touching anything when a manager-journal
    /// intent is pending recovery under `root`, mirroring the
    /// manager-commit gate in `icstudio-command`. The destination
    /// file is left byte-identical and the intent is retained for
    /// the next recovery (project open), after which the same save
    /// proceeds. With no intent pending the write is byte-identical
    /// to the legacy atomic save. Callers should hold the project
    /// commit lock across their load-modify-save, as the surfaces
    /// do, so the pending check cannot race a manager commit
    /// publishing its intent.
    pub fn save(root: &Path, registry: &Self) -> Result<(), LibraryTechnologiesError> {
        ensure_no_pending_manager_intent(root)?;
        Self::save_inner(root, registry)
    }

    /// Instance form of [`LibraryTechnologies::save`]:
    /// `registry.save_to(root)`. Same pending-intent refusal as
    /// [`LibraryTechnologies::save`].
    pub fn save_to(&self, root: &Path) -> Result<(), LibraryTechnologiesError> {
        Self::save(root, self)
    }

    /// Journal-owned counterpart of [`LibraryTechnologies::save`]
    /// (and [`LibraryTechnologies::save_journaled_to`] of
    /// [`LibraryTechnologies::save_to`]): the same atomic write
    /// with *no* pending-intent check.
    ///
    /// Only for the journal owners in `icstudio-command`: the
    /// manager-commit step-4 fix-up save and recovery roll-forward.
    /// Both hold the project commit lock, have passed the recovery
    /// gate (or are the recovery), and persist the exact
    /// after-images of the intent they own — refusing there would
    /// deadlock the roll-forward against its own intent. Direct
    /// writers must use [`LibraryTechnologies::save`] /
    /// [`LibraryTechnologies::save_to`].
    pub fn save_journaled(root: &Path, registry: &Self) -> Result<(), LibraryTechnologiesError> {
        Self::save_inner(root, registry)
    }

    /// Instance form of [`LibraryTechnologies::save_journaled`]:
    /// `registry.save_journaled_to(root)`. See that method's
    /// documentation for who may call this.
    pub fn save_journaled_to(&self, root: &Path) -> Result<(), LibraryTechnologiesError> {
        Self::save_journaled(root, self)
    }

    /// The legacy atomic save body shared by the gated and
    /// journal-owned entry points.
    fn save_inner(root: &Path, registry: &Self) -> Result<(), LibraryTechnologiesError> {
        let state = ProjectStore::state_path(root);
        std::fs::create_dir_all(&state)?;
        let temporary = Self::temp_path(root);
        let destination = Self::file_path(root);
        let text = format!("{}\n", registry.to_json());
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
        }
        if let Err(error) = replace_atomic(&temporary, &destination) {
            let _ = std::fs::remove_file(&temporary);
            return Err(LibraryTechnologiesError::Io(error));
        }
        Ok(())
    }

    /// Deterministic JSON rendering of the persisted file (2-space
    /// indent, entries sorted by `(library, cell)` with the library
    /// rung first, `cell` always present). Always schema version 2.
    pub fn to_json(&self) -> String {
        if self.entries.is_empty() {
            return format!(
                "{{\n  \"schemaVersion\": {LIBRARY_TECHNOLOGY_SCHEMA_VERSION},\n  \"libraries\": []\n}}"
            );
        }
        let entries = self
            .entries
            .iter()
            .map(|((library, cell), technology)| {
                let cell = match cell {
                    Some(cell) => format!("\"{}\"", escape(cell)),
                    None => "null".to_string(),
                };
                format!(
                    "    {{\n      \"library\": \"{}\",\n      \"cell\": {},\n      \"technology\": \"{}\"\n    }}",
                    escape(library),
                    cell,
                    escape(technology)
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        format!(
            "{{\n  \"schemaVersion\": {LIBRARY_TECHNOLOGY_SCHEMA_VERSION},\n  \"libraries\": [\n{entries}\n  ]\n}}"
        )
    }

    /// Parses a file written by [`LibraryTechnologies::to_json`] with
    /// the strict platform JSON reader. Schema versions 1 and 2 are
    /// accepted only: version 1 entries carry no `cell` key and load
    /// as library-rung entries (a `cell` field there is rejected as
    /// an unsupported field); version 2 entries must carry `cell` as
    /// a string or `null`. Unknown top-level and entry fields,
    /// duplicate `(library, cell)` entries, invalid names, and
    /// unsupported schema versions are rejected at both versions.
    pub fn from_json(text: &str) -> Result<Self, LibraryTechnologiesError> {
        let root = parse(text).map_err(|error| {
            LibraryTechnologiesError::Invalid(format!("invalid library-technology JSON: {error}"))
        })?;
        let object = match &root {
            JsonValue::Object(object) => object,
            _ => {
                return Err(LibraryTechnologiesError::Invalid(
                    "library-technology file is not a JSON object".to_string(),
                ));
            }
        };
        for (key, _) in object.iter() {
            if !matches!(key, "schemaVersion" | "libraries") {
                return Err(LibraryTechnologiesError::Invalid(format!(
                    "library-technology file has unsupported field '{key}'"
                )));
            }
        }
        let version = object
            .get("schemaVersion")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| {
                LibraryTechnologiesError::Invalid(
                    "library-technology file is missing 'schemaVersion'".to_string(),
                )
            })?;
        if version != LIBRARY_TECHNOLOGY_LEGACY_SCHEMA_VERSION
            && version != i64::from(LIBRARY_TECHNOLOGY_SCHEMA_VERSION)
        {
            return Err(LibraryTechnologiesError::Invalid(format!(
                "unsupported library-technology schema version {version}"
            )));
        }
        let legacy = version == LIBRARY_TECHNOLOGY_LEGACY_SCHEMA_VERSION;
        let items = object
            .get("libraries")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| {
                LibraryTechnologiesError::Invalid(
                    "library-technology file is missing 'libraries'".to_string(),
                )
            })?;
        let mut registry = LibraryTechnologies::new();
        for item in items {
            let entry = match item {
                JsonValue::Object(entry) => entry,
                _ => {
                    return Err(LibraryTechnologiesError::Invalid(
                        "library-technology entry is not an object".to_string(),
                    ));
                }
            };
            for (key, _) in entry.iter() {
                // Field discipline is per schema version: `cell`
                // exists only in version 2, so in a version 1 entry it
                // is rejected here as an unsupported field like any
                // other unknown key.
                let allowed = if legacy {
                    matches!(key, "library" | "technology")
                } else {
                    matches!(key, "library" | "cell" | "technology")
                };
                if !allowed {
                    return Err(LibraryTechnologiesError::Invalid(format!(
                        "library-technology entry has unsupported field '{key}'"
                    )));
                }
            }
            let field = |key: &str| -> Result<String, LibraryTechnologiesError> {
                entry
                    .get(key)
                    .and_then(JsonValue::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| {
                        LibraryTechnologiesError::Invalid(format!(
                            "library-technology entry is missing '{key}'"
                        ))
                    })
            };
            let library = validate_library(&field("library")?)?;
            let technology = validate_technology(&field("technology")?)?;
            let cell = if legacy {
                None
            } else {
                match entry.get("cell") {
                    None => {
                        return Err(LibraryTechnologiesError::Invalid(
                            "library-technology entry is missing 'cell'".to_string(),
                        ));
                    }
                    Some(JsonValue::Null) => None,
                    Some(value) => {
                        let name = value.as_str().ok_or_else(|| {
                            LibraryTechnologiesError::Invalid(
                                "library-technology entry has invalid 'cell'".to_string(),
                            )
                        })?;
                        Some(validate_cell(name)?)
                    }
                }
            };
            let key = (library.clone(), cell.clone());
            if registry.entries.contains_key(&key) {
                let duplicate = match &cell {
                    Some(cell) => format!("duplicate cell '{library}/{cell}'"),
                    None => format!("duplicate library '{library}'"),
                };
                return Err(LibraryTechnologiesError::Invalid(format!(
                    "{duplicate} in library-technology file"
                )));
            }
            registry.entries.insert(key, technology);
        }
        Ok(registry)
    }

    /// The technology assigned to `library` on the library rung
    /// (`cell == None`), if any. The original library-only name,
    /// kept for compatibility; see [`LibraryTechnologies::get_library`]
    /// and [`LibraryTechnologies::get_cell`].
    pub fn get(&self, library: &str) -> Option<&str> {
        self.entries
            .get(&(library.to_string(), None))
            .map(String::as_str)
    }

    /// Alias of [`LibraryTechnologies::get`]: the library-rung
    /// technology assigned to `library`, if any.
    pub fn get_library(&self, library: &str) -> Option<&str> {
        self.get(library)
    }

    /// Assigns `technology` to `library` on the library rung,
    /// validating both names and returning the previously assigned
    /// technology, if any. The original library-only name, kept for
    /// compatibility; see [`LibraryTechnologies::set_library`] and
    /// [`LibraryTechnologies::set_cell`].
    pub fn set(
        &mut self,
        library: &str,
        technology: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let technology = validate_technology(technology)?;
        Ok(self.entries.insert((library, None), technology))
    }

    /// Alias of [`LibraryTechnologies::set`]: assigns `technology`
    /// to `library` on the library rung.
    pub fn set_library(
        &mut self,
        library: &str,
        technology: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        self.set(library, technology)
    }

    /// Clears the library-rung assignment of `library`, validating
    /// the name and returning the cleared technology, if any.
    /// Clearing a library with no assignment returns `None`; re-runs
    /// converge. The original library-only name, kept for
    /// compatibility; see [`LibraryTechnologies::clear_library`] and
    /// [`LibraryTechnologies::clear_cell`].
    pub fn clear(&mut self, library: &str) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        Ok(self.entries.remove(&(library, None)))
    }

    /// Alias of [`LibraryTechnologies::clear`]: clears the
    /// library-rung assignment of `library`.
    pub fn clear_library(
        &mut self,
        library: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        self.clear(library)
    }

    /// The technology assigned to the cell `(library, cell)`, if any.
    pub fn get_cell(&self, library: &str, cell: &str) -> Option<&str> {
        self.entries
            .get(&(library.to_string(), Some(cell.to_string())))
            .map(String::as_str)
    }

    /// Assigns `technology` to the cell `(library, cell)`,
    /// validating all names and returning the previously assigned
    /// technology for that cell, if any. The library-rung assignment
    /// of `library` (if any) is a separate entry and is untouched.
    pub fn set_cell(
        &mut self,
        library: &str,
        cell: &str,
        technology: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let cell = validate_cell(cell)?;
        let technology = validate_technology(technology)?;
        Ok(self.entries.insert((library, Some(cell)), technology))
    }

    /// Clears the assignment of the cell `(library, cell)`,
    /// validating the names and returning the cleared technology, if
    /// any. Clearing a cell with no assignment returns `None`;
    /// re-runs converge.
    pub fn clear_cell(
        &mut self,
        library: &str,
        cell: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let cell = validate_cell(cell)?;
        Ok(self.entries.remove(&(library, Some(cell))))
    }

    /// Every assignment as a `(library, cell, technology)` triple
    /// ([`LibraryTechnologyEntry`]), sorted by `(library, cell)` with
    /// the library rung (`cell == None`) first.
    pub fn entries(&self) -> Vec<LibraryTechnologyEntry> {
        self.entries
            .iter()
            .map(|((library, cell), technology)| LibraryTechnologyEntry {
                library: library.clone(),
                cell: cell.clone(),
                technology: technology.clone(),
            })
            .collect()
    }

    /// Number of assignments.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no assignments are stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Moves the library-rung assignment of `old_library` to
    /// `new_library`; returns `1` if an assignment was moved, `0`
    /// otherwise. Per-cell entries are separate keys and are not
    /// moved by this verb (see [`LibraryTechnologies::rename_cell`]).
    ///
    /// Destination collision is checked before any mutation: if the
    /// source has an assignment and `new_library` already has a
    /// library-rung assignment (including rename-to-self), this
    /// errors with
    /// `library technology destination library '<new>' already exists`
    /// and the registry is unchanged. With no source assignment this is
    /// a no-op returning `0`, so a re-run after an already-applied
    /// rename converges.
    pub fn rename_library(
        &mut self,
        old_library: &str,
        new_library: &str,
    ) -> Result<usize, LibraryTechnologiesError> {
        let old_library = validate_library(old_library)?;
        let new_library = validate_library(new_library)?;
        let source = (old_library.clone(), None);
        let Some(technology) = self.entries.get(&source).cloned() else {
            return Ok(0);
        };
        if self.entries.contains_key(&(new_library.clone(), None)) {
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination library '{new_library}' already exists"
            )));
        }
        self.entries.remove(&source);
        self.entries.insert((new_library, None), technology);
        Ok(1)
    }

    /// Drops the library-rung assignment of `library`; returns `1`
    /// if one was dropped, `0` otherwise, so re-runs converge.
    /// Per-cell entries of `library` are not dropped by this verb.
    pub fn drop_library(&mut self, library: &str) -> Result<usize, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        Ok(if self.entries.remove(&(library, None)).is_some() {
            1
        } else {
            0
        })
    }

    /// Copies the library-rung assignment of `source_library` to
    /// `new_library`; returns `1` if an assignment was inserted, `0`
    /// otherwise. Per-cell entries are not copied by this verb.
    ///
    /// A destination holding a *different* technology errors with
    /// `library technology destination library '<new>' already exists`
    /// before any mutation. A destination already holding the identical
    /// technology is skipped (returns `0`), so a crash re-run converges;
    /// copying a library onto itself therefore returns `0`.
    pub fn copy_library(
        &mut self,
        source_library: &str,
        new_library: &str,
    ) -> Result<usize, LibraryTechnologiesError> {
        let source_library = validate_library(source_library)?;
        let new_library = validate_library(new_library)?;
        let Some(technology) = self.entries.get(&(source_library.clone(), None)).cloned() else {
            return Ok(0);
        };
        if let Some(existing) = self.entries.get(&(new_library.clone(), None)) {
            if existing == &technology {
                return Ok(0);
            }
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination library '{new_library}' already exists"
            )));
        }
        self.entries.insert((new_library, None), technology);
        Ok(1)
    }

    /// Moves the assignment of the cell `(library, old_cell)` to
    /// `(library, new_cell)`; returns `1` if an assignment was moved,
    /// `0` otherwise. The cell analogue of
    /// [`LibraryTechnologies::rename_library`]: destination collision
    /// (including rename-to-self) is checked before any mutation and
    /// errors with
    /// `library technology destination cell '<library>/<new_cell>' already exists`,
    /// leaving the registry unchanged; with no source assignment this
    /// is a no-op returning `0`, so a re-run converges.
    pub fn rename_cell(
        &mut self,
        library: &str,
        old_cell: &str,
        new_cell: &str,
    ) -> Result<usize, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let old_cell = validate_cell(old_cell)?;
        let new_cell = validate_cell(new_cell)?;
        let source = (library.clone(), Some(old_cell));
        let Some(technology) = self.entries.get(&source).cloned() else {
            return Ok(0);
        };
        if self
            .entries
            .contains_key(&(library.clone(), Some(new_cell.clone())))
        {
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination cell '{library}/{new_cell}' already exists"
            )));
        }
        self.entries.remove(&source);
        self.entries.insert((library, Some(new_cell)), technology);
        Ok(1)
    }

    /// Drops the assignment of the cell `(library, cell)`; returns
    /// `1` if one was dropped, `0` otherwise, so re-runs converge.
    pub fn drop_cell(
        &mut self,
        library: &str,
        cell: &str,
    ) -> Result<usize, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let cell = validate_cell(cell)?;
        Ok(if self.entries.remove(&(library, Some(cell))).is_some() {
            1
        } else {
            0
        })
    }

    /// Copies the assignment of the cell `(source_library,
    /// source_cell)` to `(dest_library, dest_cell)`; returns `1` if
    /// an assignment was inserted, `0` otherwise. The cell analogue
    /// of [`LibraryTechnologies::copy_library`]: a destination cell
    /// holding a *different* technology errors with
    /// `library technology destination cell '<dest_library>/<dest_cell>' already exists`
    /// before any mutation; a destination cell already holding the
    /// identical technology is skipped (returns `0`), so a crash
    /// re-run converges; copying a cell onto itself therefore returns
    /// `0`, and copying an absent source is a no-op.
    pub fn copy_cell(
        &mut self,
        source_library: &str,
        source_cell: &str,
        dest_library: &str,
        dest_cell: &str,
    ) -> Result<usize, LibraryTechnologiesError> {
        let source_library = validate_library(source_library)?;
        let source_cell = validate_cell(source_cell)?;
        let dest_library = validate_library(dest_library)?;
        let dest_cell = validate_cell(dest_cell)?;
        let Some(technology) = self
            .entries
            .get(&(source_library, Some(source_cell)))
            .cloned()
        else {
            return Ok(0);
        };
        let destination = (dest_library.clone(), Some(dest_cell.clone()));
        if let Some(existing) = self.entries.get(&destination) {
            if existing == &technology {
                return Ok(0);
            }
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination cell '{dest_library}/{dest_cell}' already exists"
            )));
        }
        self.entries.insert(destination, technology);
        Ok(1)
    }
}

/// Error resolving a layout's effective technology with
/// [`effective_technology_for_layout`].
///
/// Surfaces propagate this error's `Display` verbatim into their own
/// error channels, so both wordings are stable contracts.
#[derive(Debug)]
pub enum EffectiveTechnologyError {
    /// The layout's technology sidecar (`.icstudio/layouts/<layout>.tech`)
    /// is corrupt or unreadable. `Display` is the inner
    /// [`LayoutStoreError`]'s wording verbatim. Resolution never falls
    /// back past a broken sidecar: neither the cell rung, the library
    /// rung, nor the workspace name is consulted on this path.
    Sidecar(LayoutStoreError),
    /// The layout is linked (kind `layout`) to registry assignments
    /// naming *different* technologies at the rung that was consulted
    /// (cell rung first, then the library rung), so no single
    /// effective technology exists. Resolution never falls back past
    /// this rung (to the other registry rung or the workspace name)
    /// and never picks a winner on this path either.
    ///
    /// `entries` holds one formatted entry per conflicting assignment
    /// of that rung only, sorted by `(library, cell)`:
    ///
    /// - cell rung: `<library>/<cell>=<technology>`
    /// - library rung: `<library>=<technology>`
    ///
    /// If ambiguity arises at the cell rung, `entries` lists only
    /// cell-rung entries; the library rung is unchanged. `Display`
    /// is exactly:
    /// `layout '<layout>' is linked from multiple libraries with different attached technologies: <entry1>, <entry2>`
    /// with the entries joined by `, `.
    Ambiguous {
        layout: String,
        entries: Vec<String>,
    },
}

impl std::fmt::Display for EffectiveTechnologyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EffectiveTechnologyError::Sidecar(error) => write!(f, "{error}"),
            EffectiveTechnologyError::Ambiguous { layout, entries } => write!(
                f,
                "layout '{layout}' is linked from multiple libraries with different \
                 attached technologies: {}",
                entries.join(", ")
            ),
        }
    }
}

impl std::error::Error for EffectiveTechnologyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            EffectiveTechnologyError::Sidecar(error) => Some(error),
            EffectiveTechnologyError::Ambiguous { .. } => None,
        }
    }
}

impl From<LayoutStoreError> for EffectiveTechnologyError {
    fn from(error: LayoutStoreError) -> Self {
        EffectiveTechnologyError::Sidecar(error)
    }
}

/// Resolves the effective stored-technology name for layout
/// `layout_name` in the project rooted at `project_root`.
///
/// This is the single shared implementation of the precedence its
/// surfaces (CLI, MCP, GUI) previously duplicated as
/// sidecar > workspace, now with the per-cell and per-library rungs
/// inserted between the sidecar and the workspace name:
///
/// 1. **Layout sidecar** — [`LayoutStore::technology`]
///    (`<project_root>/.icstudio/layouts/<layout_name>.tech`). A
///    present name wins outright. Only syntax is checked: whether
///    the named technology exists is the caller's open-time concern,
///    exactly as before this helper existed.
/// 2. **Per-cell registry, via reverse view-link lookup** — entries
///    of `view_links` with kind `layout` whose artifact name is
///    exactly `layout_name` are reverse-looked-up: each distinct
///    linked `(library, cell)` that exists in `project` contributes
///    its [`LibraryTechnologies::get_cell`] assignment, if any.
///    Exactly one distinct assigned technology wins (several cells
///    sharing it still resolve to it); zero falls through to rung 3;
///    more than one distinct technology is
///    [`EffectiveTechnologyError::Ambiguous`] listing only the
///    cell-rung entries (`<library>/<cell>=<technology>`).
/// 3. **Per-library registry, via reverse view-link lookup** — as
///    it behaved before the cell rung existed: each distinct
///    linked library that exists in `project` contributes its
///    [`LibraryTechnologies::get`] assignment, if any. Exactly one
///    distinct assigned technology wins; zero falls through to
///    rung 4; more than one is `Ambiguous` with the unchanged
///    `<library>=<technology>` entries.
/// 4. **Workspace name** — the caller-supplied `workspace_name`,
///    already extracted from the workspace session by the caller.
///
/// In full: **sidecar > cell > library > workspace**.
///
/// **Unlinked layouts are the common case and skip rungs 2 and 3
/// silently.** A layout no view links to (or whose linked
/// libraries/cells are all stale, absent from `project`, or
/// unassigned in `registry`) simply falls through to the workspace
/// name: no error, no ambiguity, and no record of which rung
/// supplied the result.
///
/// # No fallback past a broken rung
///
/// Resolution is strictly first-hit. A corrupt sidecar (non-UTF-8,
/// or content that is not a valid technology name) is
/// [`EffectiveTechnologyError::Sidecar`] with the store's wording
/// verbatim, and no rung below is consulted — mirroring the
/// pre-existing surfaces, where a present-but-broken sidecar naming
/// a deleted technology likewise never fell back. Ambiguity on
/// rung 2 or 3 is likewise an error, never a silent pick and never
/// a fallback to a lower rung (in particular, cell-rung ambiguity
/// never falls back to the library rung or the workspace name).
/// Only a sidecar that reads as *absent* (missing file, or
/// blank/whitespace-only content, which
/// [`LayoutStore::technology`] reports as `None`) falls through.
///
/// # Stale entries
///
/// View links naming libraries the authoritative `project` snapshot
/// does not contain are ignored on rungs 2 and 3, and links naming
/// cells the snapshot does not contain are ignored on rung 2 (the
/// snapshot decides which libraries and cells exist; the separate,
/// non-transactional `view-links.json` /
/// `library-technology.json` files can lag it after a crash). The
/// library rung is unchanged in this respect — it filters on the
/// library only — so a link whose cell is stale can still supply
/// the library rung through its (live) library, while its stale
/// cell entry never manufactures an ambiguity and never supplies a
/// technology on the cell rung.
///
/// # Workspace name handling
///
/// `workspace_name` is the caller's already-extracted workspace
/// attachment (CLI/MCP extraction maps a missing file, key, or
/// blank string to `None`, and errors on a malformed file, before
/// this point; this helper never reads the workspace file). As a
/// defensive match to every existing rung — CLI/MCP extraction and
/// the GUI's `technology_attached` field alike — a whitespace-only
/// `Some("")`-style value counts as no attachment (`None`), while a
/// non-blank name is returned **verbatim** (not trimmed).
///
/// # DEF import is excluded
///
/// DEF import happens *pre-link*: the imported layout exists before
/// any view link can point at it, so there is nothing for rungs 2
/// or 3 to reverse-look-up on that path. This resolver is for
/// resolving already-stored (and possibly linked) layouts; the
/// DEF-import fallback keeps its existing sidecar > workspace
/// behaviour and does not use the cell or library rung.
pub fn effective_technology_for_layout(
    project_root: &Path,
    layout_name: &str,
    project: &Project,
    view_links: &ViewLinks,
    registry: &LibraryTechnologies,
    workspace_name: Option<&str>,
) -> Result<Option<String>, EffectiveTechnologyError> {
    // Rung 1: the per-layout sidecar. `?` propagates a corrupt or
    // unreadable sidecar as `Sidecar` with no fallback; a missing or
    // blank sidecar reads as `None` and falls through.
    if let Some(name) = LayoutStore::technology(project_root, layout_name)? {
        return Ok(Some(name));
    }

    // Rungs 2 and 3 share one reverse view-link lookup. Both maps
    // are `BTreeMap`s, so entries come out sorted by (library, cell)
    // and by library respectively. A stale library (absent from the
    // snapshot) contributes to neither rung; a stale cell (absent
    // from its live library) contributes nothing to the cell rung
    // but its link can still supply the library rung, exactly as
    // the library rung behaved before the cell rung existed.
    let mut cell_assigned: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut library_assigned: BTreeMap<String, String> = BTreeMap::new();
    for entry in view_links.list() {
        if entry.kind() != LinkKind::Layout || entry.name() != layout_name {
            continue;
        }
        let Some(library) = project.libraries.get(&entry.library) else {
            continue;
        };
        if library.cells.contains_key(&entry.cell)
            && let Some(technology) = registry.get_cell(&entry.library, &entry.cell)
        {
            cell_assigned
                .entry((entry.library.clone(), entry.cell.clone()))
                .or_insert_with(|| technology.to_string());
        }
        if let Some(technology) = registry.get(&entry.library) {
            library_assigned
                .entry(entry.library.clone())
                .or_insert_with(|| technology.to_string());
        }
    }

    // Rung 2: per-cell registry. One distinct technology wins; more
    // than one is ambiguous with only the cell-rung entries listed;
    // zero falls through to the library rung.
    let distinct: BTreeSet<&str> = cell_assigned.values().map(String::as_str).collect();
    match distinct.len() {
        0 => {}
        1 => {
            let technology = distinct
                .into_iter()
                .next()
                .expect("one distinct technology checked above");
            return Ok(Some(technology.to_string()));
        }
        _ => {
            return Err(EffectiveTechnologyError::Ambiguous {
                layout: layout_name.to_string(),
                entries: cell_assigned
                    .iter()
                    .map(|((library, cell), technology)| format!("{library}/{cell}={technology}"))
                    .collect(),
            });
        }
    }

    // Rung 3: per-library registry, unchanged. One distinct
    // technology wins; more than one is ambiguous with the original
    // `<library>=<technology>` entries; zero falls through.
    let distinct: BTreeSet<&str> = library_assigned.values().map(String::as_str).collect();
    match distinct.len() {
        0 => {}
        1 => {
            let technology = distinct
                .into_iter()
                .next()
                .expect("one distinct technology checked above");
            return Ok(Some(technology.to_string()));
        }
        _ => {
            return Err(EffectiveTechnologyError::Ambiguous {
                layout: layout_name.to_string(),
                entries: library_assigned
                    .iter()
                    .map(|(library, technology)| format!("{library}={technology}"))
                    .collect(),
            });
        }
    }

    // Rung 4: the workspace name passed in. Whitespace-only counts as
    // no attachment (matching the existing extraction/filter rungs);
    // a non-blank name is returned verbatim.
    match workspace_name {
        Some(name) if !name.trim().is_empty() => Ok(Some(name.to_string())),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{ObjectId, Revision};

    static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temporary(label: &str) -> PathBuf {
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-library-technology-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn missing_file_is_empty_and_round_trip_is_sorted_deterministic() {
        let root = temporary("round-trip");
        let mut registry = LibraryTechnologies::load(&root).unwrap();
        assert!(registry.is_empty());

        // Insert out of order; storage is sorted by library.
        assert_eq!(registry.set("digital", "tech_d").unwrap(), None);
        assert_eq!(registry.set("analog", "tech_a").unwrap(), None);
        registry.save_to(&root).unwrap();
        let file = LibraryTechnologies::file_path(&root);
        assert_eq!(file, root.join(".icstudio/library-technology.json"));
        let text = std::fs::read_to_string(&file).unwrap();
        let expected = "{\n  \"schemaVersion\": 2,\n  \"libraries\": [\n    {\n      \"library\": \"analog\",\n      \"cell\": null,\n      \"technology\": \"tech_a\"\n    },\n    {\n      \"library\": \"digital\",\n      \"cell\": null,\n      \"technology\": \"tech_d\"\n    }\n  ]\n}\n";
        assert_eq!(text, expected);
        // No temporary file is left behind by the atomic write.
        assert!(!LibraryTechnologies::temp_path(&root).exists());

        let loaded = LibraryTechnologies::load(&root).unwrap();
        assert_eq!(loaded, registry);
        assert_eq!(loaded.get("analog"), Some("tech_a"));
        assert_eq!(loaded.get("digital"), Some("tech_d"));
        assert_eq!(loaded.get("missing"), None);

        // Saving again is byte-identical.
        LibraryTechnologies::save(&root, &loaded).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
        assert_eq!(
            LibraryTechnologies::from_json(&registry.to_json()).unwrap(),
            registry
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn save_refuses_while_manager_intent_pending_and_journaled_save_bypasses() {
        let root = temporary("pending-intent-gate");
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_a").unwrap();
        // No journal directory at all: the gated save is the legacy
        // atomic write.
        registry.save_to(&root).unwrap();
        let file = LibraryTechnologies::file_path(&root);
        let before = std::fs::read(&file).unwrap();

        // A published intent the project layer does not decode: it
        // keys off the `.mgrready` file name only.
        let journal = root.join(".icstudio").join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        let intent = journal.join("revision-00000000000000000004.mgrready");
        std::fs::write(&intent, "placeholder\n").unwrap();

        registry.set("digital", "tech_d").unwrap();
        let error = LibraryTechnologies::save(&root, &registry).unwrap_err();
        assert!(
            matches!(error, LibraryTechnologiesError::Io(ref e) if e.kind() == io::ErrorKind::InvalidData),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("manager journal recovery pending"),
            "{error}"
        );
        assert!(error.to_string().contains("revision 4"), "{error}");
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert!(registry.save_to(&root).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // The journal-owned bypass writes the same bytes.
        registry.save_journaled_to(&root).unwrap();
        let journaled = std::fs::read(&file).unwrap();
        assert_ne!(journaled, before);

        // Once the intent clears, the gated save proceeds and is
        // byte-identical to the journaled write.
        std::fs::remove_file(&intent).unwrap();
        LibraryTechnologies::save(&root, &registry).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), journaled);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn empty_registry_round_trips() {
        let registry = LibraryTechnologies::new();
        assert_eq!(
            registry.to_json(),
            "{\n  \"schemaVersion\": 2,\n  \"libraries\": []\n}"
        );
        assert_eq!(
            LibraryTechnologies::from_json(&registry.to_json()).unwrap(),
            registry
        );
    }

    #[test]
    fn schema_v1_file_without_cell_keys_loads_as_library_entries() {
        let root = temporary("schema-v1-loads");
        std::fs::create_dir_all(root.join(".icstudio")).unwrap();
        std::fs::write(
            LibraryTechnologies::file_path(&root),
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"digital\",\"technology\":\"tech_d\"},{\"library\":\"analog\",\"technology\":\"tech_a\"}]}",
        )
        .unwrap();
        let registry = LibraryTechnologies::load(&root).unwrap();
        assert_eq!(registry.get("analog"), Some("tech_a"));
        assert_eq!(registry.get_library("digital"), Some("tech_d"));
        assert_eq!(registry.get_cell("analog", "inv"), None);
        assert_eq!(
            registry.entries(),
            vec![
                LibraryTechnologyEntry {
                    library: "analog".to_string(),
                    cell: None,
                    technology: "tech_a".to_string(),
                },
                LibraryTechnologyEntry {
                    library: "digital".to_string(),
                    cell: None,
                    technology: "tech_d".to_string(),
                },
            ]
        );
        // Re-saving upgrades the bytes to version 2, cell always present.
        assert!(registry.to_json().contains("\"schemaVersion\": 2"));
        assert!(registry.to_json().contains("\"cell\": null"));
        assert_eq!(
            LibraryTechnologies::from_json(&registry.to_json()).unwrap(),
            registry
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schema_v2_round_trip_exact_bytes_mixed_and_sorted() {
        let root = temporary("schema-v2-round-trip");
        let mut registry = LibraryTechnologies::new();
        // Insert out of order across both rungs; storage sorts by
        // (library, cell) with the library rung (None) first.
        registry.set_cell("digital", "nand", "tech_dcell").unwrap();
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        registry.set("analog", "tech_a").unwrap();
        registry.set_cell("analog", "amp", "tech_amp").unwrap();
        registry.set("digital", "tech_d").unwrap();
        registry.save_to(&root).unwrap();
        let text = std::fs::read_to_string(LibraryTechnologies::file_path(&root)).unwrap();
        let expected = "{\n  \"schemaVersion\": 2,\n  \"libraries\": [\n    {\n      \"library\": \"analog\",\n      \"cell\": null,\n      \"technology\": \"tech_a\"\n    },\n    {\n      \"library\": \"analog\",\n      \"cell\": \"amp\",\n      \"technology\": \"tech_amp\"\n    },\n    {\n      \"library\": \"analog\",\n      \"cell\": \"inv\",\n      \"technology\": \"tech_cell\"\n    },\n    {\n      \"library\": \"digital\",\n      \"cell\": null,\n      \"technology\": \"tech_d\"\n    },\n    {\n      \"library\": \"digital\",\n      \"cell\": \"nand\",\n      \"technology\": \"tech_dcell\"\n    }\n  ]\n}\n";
        assert_eq!(text, expected);
        assert_eq!(
            registry.entries(),
            vec![
                LibraryTechnologyEntry {
                    library: "analog".to_string(),
                    cell: None,
                    technology: "tech_a".to_string(),
                },
                LibraryTechnologyEntry {
                    library: "analog".to_string(),
                    cell: Some("amp".to_string()),
                    technology: "tech_amp".to_string(),
                },
                LibraryTechnologyEntry {
                    library: "analog".to_string(),
                    cell: Some("inv".to_string()),
                    technology: "tech_cell".to_string(),
                },
                LibraryTechnologyEntry {
                    library: "digital".to_string(),
                    cell: None,
                    technology: "tech_d".to_string(),
                },
                LibraryTechnologyEntry {
                    library: "digital".to_string(),
                    cell: Some("nand".to_string()),
                    technology: "tech_dcell".to_string(),
                },
            ]
        );
        assert_eq!(LibraryTechnologies::load(&root).unwrap(), registry);
        assert_eq!(
            LibraryTechnologies::from_json(&registry.to_json()).unwrap(),
            registry
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schema_v1_with_cell_field_rejected_and_v2_cell_strictness() {
        // Version discipline: `cell` is a version 2 field, so its
        // presence (string or null) in a version 1 entry is rejected
        // as an unsupported field.
        for cell in ["\"inv\"", "null"] {
            let error = LibraryTechnologies::from_json(&format!(
                "{{\"schemaVersion\":1,\"libraries\":[{{\"library\":\"analog\",\"cell\":{cell},\"technology\":\"tech_a\"}}]}}"
            ))
            .unwrap_err();
            assert!(
                error.to_string().contains("unsupported field 'cell'"),
                "{error}"
            );
        }
        // Version 2 requires the `cell` key (string or null).
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"technology\":\"tech_a\"}]}",
        )
        .unwrap_err();
        assert!(error.to_string().contains("missing 'cell'"), "{error}");
        // A non-string, non-null cell is invalid; an unsafe cell name
        // is an invalid name; unknown fields stay rejected in v2.
        assert!(LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":3,\"technology\":\"tech_a\"}]}"
        )
        .is_err());
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":\"bad/name\",\"technology\":\"tech_a\"}]}",
        )
        .unwrap_err();
        assert!(
            matches!(error, LibraryTechnologiesError::InvalidName(_)),
            "{error}"
        );
        assert!(error.to_string().contains("cell name"), "{error}");
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":null,\"technology\":\"tech_a\",\"extra\":1}]}",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("unsupported field 'extra'"),
            "{error}"
        );
    }

    #[test]
    fn duplicate_library_cell_entries_are_rejected() {
        // Duplicate (analog, inv) at the cell rung.
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":\"inv\",\"technology\":\"a\"},{\"library\":\"analog\",\"cell\":\"inv\",\"technology\":\"b\"}]}",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("duplicate cell 'analog/inv'"),
            "{error}"
        );
        // Duplicate (analog, None) at the library rung in v2 keeps
        // the original wording.
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":null,\"technology\":\"a\"},{\"library\":\"analog\",\"cell\":null,\"technology\":\"b\"}]}",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("duplicate library 'analog'"),
            "{error}"
        );
        // Same library with a cell entry, or the same cell name in
        // another library, is not a duplicate.
        assert!(LibraryTechnologies::from_json(
            "{\"schemaVersion\":2,\"libraries\":[{\"library\":\"analog\",\"cell\":null,\"technology\":\"a\"},{\"library\":\"analog\",\"cell\":\"inv\",\"technology\":\"b\"},{\"library\":\"digital\",\"cell\":\"inv\",\"technology\":\"c\"}]}"
        )
        .is_ok());
    }

    #[test]
    fn set_replaces_and_clear_removes() {
        let mut registry = LibraryTechnologies::new();
        assert_eq!(registry.set("analog", "tech_a").unwrap(), None);
        assert_eq!(
            registry.set("analog", "tech_b").unwrap(),
            Some("tech_a".to_string())
        );
        assert_eq!(registry.get("analog"), Some("tech_b"));
        assert_eq!(registry.len(), 1);

        assert_eq!(
            registry.clear("analog").unwrap(),
            Some("tech_b".to_string())
        );
        assert_eq!(registry.get("analog"), None);
        assert!(registry.is_empty());
        // Clearing again converges.
        assert_eq!(registry.clear("analog").unwrap(), None);
    }

    #[test]
    fn cell_set_get_clear_are_independent_of_library_rung() {
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_lib").unwrap();
        assert_eq!(
            registry.set_cell("analog", "inv", "tech_cell").unwrap(),
            None
        );
        assert_eq!(
            registry.set_cell("analog", "inv", "tech_cell2").unwrap(),
            Some("tech_cell".to_string())
        );
        assert_eq!(registry.get_cell("analog", "inv"), Some("tech_cell2"));
        assert_eq!(registry.get("analog"), Some("tech_lib"));
        assert_eq!(registry.get_library("analog"), Some("tech_lib"));
        assert_eq!(registry.get_cell("analog", "amp"), None);
        assert_eq!(registry.len(), 2);

        // Invalid cell/library/technology names mutate nothing.
        let before = registry.clone();
        for error in [
            registry.set_cell("analog", "bad/name", "tech_x"),
            registry.set_cell("a b", "inv", "tech_x"),
            registry.set_cell("analog", "inv", ".."),
            registry.clear_cell("analog", ""),
        ] {
            let error = error.unwrap_err();
            assert!(
                matches!(error, LibraryTechnologiesError::InvalidName(_)),
                "{error}"
            );
        }
        assert_eq!(registry, before);

        assert_eq!(
            registry.clear_cell("analog", "inv").unwrap(),
            Some("tech_cell2".to_string())
        );
        assert_eq!(registry.get_cell("analog", "inv"), None);
        // The library rung survives a cell clear.
        assert_eq!(registry.get("analog"), Some("tech_lib"));
        assert_eq!(registry.clear_cell("analog", "inv").unwrap(), None);
        // Library-rung aliases delegate to the same entry as get/set/clear.
        assert_eq!(
            registry.set_library("analog", "tech_lib2").unwrap(),
            Some("tech_lib".to_string())
        );
        assert_eq!(registry.get("analog"), Some("tech_lib2"));
        assert_eq!(
            registry.clear_library("analog").unwrap(),
            Some("tech_lib2".to_string())
        );
        assert!(registry.is_empty());
    }

    #[test]
    fn invalid_names_are_rejected_without_mutation() {
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_a").unwrap();
        for bad_library in ["", "bad/name", "a b"] {
            let error = registry.set(bad_library, "tech_x").unwrap_err();
            assert!(
                matches!(error, LibraryTechnologiesError::InvalidName(_)),
                "{error}"
            );
            assert!(error.to_string().contains("library name"), "{error}");
        }
        for bad_technology in ["", ".", "..", "a/b", "a b"] {
            let error = registry.set("digital", bad_technology).unwrap_err();
            assert!(
                matches!(error, LibraryTechnologiesError::InvalidName(_)),
                "{error}"
            );
            assert!(error.to_string().contains("technology name"), "{error}");
        }
        let too_long = "a".repeat(129);
        assert!(registry.set("digital", &too_long).is_err());
        assert!(registry.set(&too_long, "tech_x").is_err());
        assert_eq!(registry.get("analog"), Some("tech_a"));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn strict_parser_rejects_bad_files() {
        // Malformed JSON.
        let error = LibraryTechnologies::from_json("not json").unwrap_err();
        assert!(
            matches!(error, LibraryTechnologiesError::Invalid(_)),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("invalid library-technology JSON"),
            "{error}"
        );

        // Unknown top-level field.
        let error =
            LibraryTechnologies::from_json("{\"schemaVersion\":1,\"libraries\":[],\"extra\":true}")
                .unwrap_err();
        assert!(
            error.to_string().contains("unsupported field 'extra'"),
            "{error}"
        );

        // Unknown entry field.
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"analog\",\"technology\":\"tech_a\",\"extra\":1}]}",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("unsupported field 'extra'"),
            "{error}"
        );

        // Unsupported schema version, and a missing schemaVersion.
        let error =
            LibraryTechnologies::from_json("{\"schemaVersion\":9,\"libraries\":[]}").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported library-technology schema version 9"),
            "{error}"
        );
        assert!(LibraryTechnologies::from_json("{\"libraries\":[]}").is_err());

        // Duplicate library.
        let error = LibraryTechnologies::from_json(
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"analog\",\"technology\":\"a\"},{\"library\":\"analog\",\"technology\":\"b\"}]}",
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("duplicate library 'analog'"),
            "{error}"
        );

        // Bad library and technology names in the file.
        assert!(LibraryTechnologies::from_json(
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"bad/name\",\"technology\":\"a\"}]}"
        )
        .is_err());
        assert!(LibraryTechnologies::from_json(
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"analog\",\"technology\":\"..\"}]}"
        )
        .is_err());
        assert!(LibraryTechnologies::from_json(
            "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"analog\",\"technology\":\".\"}]}"
        )
        .is_err());

        // Missing fields / wrong shapes.
        assert!(
            LibraryTechnologies::from_json(
                "{\"schemaVersion\":1,\"libraries\":[{\"library\":\"analog\"}]}"
            )
            .is_err()
        );
        assert!(LibraryTechnologies::from_json("{\"schemaVersion\":1}").is_err());
        assert!(LibraryTechnologies::from_json("[]").is_err());
        assert!(
            LibraryTechnologies::from_json("{\"schemaVersion\":1,\"libraries\":[\"analog\"]}")
                .is_err()
        );
    }

    #[test]
    fn rename_drop_and_copy_fixups() {
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_a").unwrap();
        registry.set("digital", "tech_d").unwrap();

        // Rename moves the assignment.
        assert_eq!(registry.rename_library("analog", "analog2").unwrap(), 1);
        assert_eq!(registry.get("analog"), None);
        assert_eq!(registry.get("analog2"), Some("tech_a"));
        // Re-running the rename converges (no source entry).
        assert_eq!(registry.rename_library("analog", "analog2").unwrap(), 0);

        // Copy duplicates, then a re-run is an identical-destination skip.
        assert_eq!(registry.copy_library("analog2", "analog_copy").unwrap(), 1);
        assert_eq!(registry.get("analog_copy"), Some("tech_a"));
        assert_eq!(registry.copy_library("analog2", "analog_copy").unwrap(), 0);
        // Copying onto itself is also an identical skip.
        assert_eq!(registry.copy_library("analog2", "analog2").unwrap(), 0);
        // Copying an absent source is a no-op.
        assert_eq!(registry.copy_library("missing", "whatever").unwrap(), 0);

        // Drop removes exactly once.
        assert_eq!(registry.drop_library("analog_copy").unwrap(), 1);
        assert_eq!(registry.get("analog_copy"), None);
        assert_eq!(registry.drop_library("analog_copy").unwrap(), 0);
    }

    #[test]
    fn fixup_collisions_abort_without_mutation() {
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_a").unwrap();
        registry.set("digital", "tech_d").unwrap();
        let before = registry.clone();

        // Rename onto an occupied destination.
        let error = registry.rename_library("analog", "digital").unwrap_err();
        assert!(
            matches!(error, LibraryTechnologiesError::DestinationExists(_)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "library technology destination library 'digital' already exists"
        );
        assert_eq!(registry, before);

        // Rename to self.
        let error = registry.rename_library("analog", "analog").unwrap_err();
        assert_eq!(
            error.to_string(),
            "library technology destination library 'analog' already exists"
        );
        assert_eq!(registry, before);

        // Copy onto a destination holding a different technology.
        let error = registry.copy_library("analog", "digital").unwrap_err();
        assert_eq!(
            error.to_string(),
            "library technology destination library 'digital' already exists"
        );
        assert_eq!(registry, before);

        // Invalid fix-up names are rejected before anything changes.
        assert!(registry.rename_library("analog", "bad/name").is_err());
        assert!(registry.copy_library("analog", "").is_err());
        assert!(registry.drop_library("a/b").is_err());
        assert_eq!(registry, before);
    }

    #[test]
    fn cell_rename_drop_and_copy_fixups() {
        let mut registry = LibraryTechnologies::new();
        registry.set("analog", "tech_lib").unwrap();
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        registry.set_cell("analog", "amp", "tech_amp").unwrap();

        // Rename rekeys exactly the one cell entry.
        assert_eq!(
            registry.rename_cell("analog", "inv", "inverter").unwrap(),
            1
        );
        assert_eq!(registry.get_cell("analog", "inv"), None);
        assert_eq!(registry.get_cell("analog", "inverter"), Some("tech_cell"));
        assert_eq!(registry.get_cell("analog", "amp"), Some("tech_amp"));
        assert_eq!(registry.get("analog"), Some("tech_lib"));
        // Re-running the rename converges (no source entry).
        assert_eq!(
            registry.rename_cell("analog", "inv", "inverter").unwrap(),
            0
        );

        // Copy duplicates (same or another library), then a re-run
        // is an identical-destination skip; copy onto itself and
        // copy of an absent source are also skips.
        assert_eq!(
            registry
                .copy_cell("analog", "inverter", "digital", "inv_copy")
                .unwrap(),
            1
        );
        assert_eq!(registry.get_cell("digital", "inv_copy"), Some("tech_cell"));
        assert_eq!(
            registry
                .copy_cell("analog", "inverter", "digital", "inv_copy")
                .unwrap(),
            0
        );
        assert_eq!(
            registry
                .copy_cell("analog", "inverter", "analog", "inverter")
                .unwrap(),
            0
        );
        assert_eq!(
            registry
                .copy_cell("analog", "missing", "digital", "whatever")
                .unwrap(),
            0
        );

        // Drop removes exactly the one cell entry, then converges.
        assert_eq!(registry.drop_cell("digital", "inv_copy").unwrap(), 1);
        assert_eq!(registry.get_cell("digital", "inv_copy"), None);
        assert_eq!(registry.drop_cell("digital", "inv_copy").unwrap(), 0);
        assert_eq!(registry.get_cell("analog", "inverter"), Some("tech_cell"));
    }

    #[test]
    fn cell_fixup_collisions_abort_without_mutation() {
        let mut registry = LibraryTechnologies::new();
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        registry.set_cell("analog", "amp", "tech_amp").unwrap();
        registry
            .set_cell("digital", "inv_copy", "tech_other")
            .unwrap();
        let before = registry.clone();

        // Rename onto an occupied destination cell.
        let error = registry.rename_cell("analog", "inv", "amp").unwrap_err();
        assert!(
            matches!(error, LibraryTechnologiesError::DestinationExists(_)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "library technology destination cell 'analog/amp' already exists"
        );
        assert_eq!(registry, before);

        // Rename to self.
        let error = registry.rename_cell("analog", "inv", "inv").unwrap_err();
        assert_eq!(
            error.to_string(),
            "library technology destination cell 'analog/inv' already exists"
        );
        assert_eq!(registry, before);

        // Copy onto a destination cell holding a different technology.
        let error = registry
            .copy_cell("analog", "inv", "digital", "inv_copy")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "library technology destination cell 'digital/inv_copy' already exists"
        );
        assert_eq!(registry, before);

        // Invalid fix-up names are rejected before anything changes.
        assert!(registry.rename_cell("analog", "inv", "a b").is_err());
        assert!(registry.rename_cell("bad/name", "inv", "inverter").is_err());
        assert!(registry.copy_cell("analog", "inv", "digital", "").is_err());
        assert!(registry.drop_cell("analog", "../escape").is_err());
        assert_eq!(registry, before);
    }

    const LAYOUT: &str = "inv_layout";

    fn project_with_libraries(names: &[&str]) -> Project {
        let mut project =
            Project::restore(ObjectId::new(1, 2), "demo", Revision::ZERO, BTreeMap::new()).unwrap();
        for name in names {
            project = project.with_library_added(*name).unwrap();
        }
        project
    }

    fn project_with_cells(entries: &[(&str, &str)]) -> Project {
        let mut project =
            Project::restore(ObjectId::new(1, 2), "demo", Revision::ZERO, BTreeMap::new()).unwrap();
        for (library, cell) in entries {
            if !project.libraries.contains_key(*library) {
                project = project.with_library_added(*library).unwrap();
            }
            project = project.with_cell_added(library, *cell).unwrap();
        }
        project
    }

    fn registry_with(assignments: &[(&str, &str)]) -> LibraryTechnologies {
        let mut registry = LibraryTechnologies::new();
        for (library, technology) in assignments {
            registry.set(library, technology).unwrap();
        }
        registry
    }

    /// View links built from JSON (entries are library, cell, kind,
    /// artifact name; the view is always `layout`), so a stale library
    /// absent from the snapshot can be expressed exactly as a lagging
    /// persisted `view-links.json` would present it.
    fn links_with(entries: &[(&str, &str, LinkKind, &str)]) -> ViewLinks {
        let items: Vec<String> = entries
            .iter()
            .map(|(library, cell, kind, name)| {
                format!(
                    "{{\"library\":\"{library}\",\"cell\":\"{cell}\",\"view\":\"layout\",\"kind\":\"{}\",\"name\":\"{name}\"}}",
                    kind.as_str()
                )
            })
            .collect();
        ViewLinks::from_json(&format!(
            "{{\"schemaVersion\":1,\"links\":[{}]}}",
            items.join(",")
        ))
        .unwrap()
    }

    fn write_sidecar_bytes(root: &Path, layout: &str, bytes: &[u8]) {
        let path = LayoutStore::technology_path(root, layout).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
    }

    #[test]
    fn effective_sidecar_wins_over_library_and_workspace() {
        let root = temporary("effective-sidecar-wins");
        LayoutStore::set_technology(&root, LAYOUT, Some("tech_sidecar")).unwrap();
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_sidecar".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_corrupt_sidecar_errors_without_fallback() {
        let root = temporary("effective-corrupt-sidecar");
        write_sidecar_bytes(&root, LAYOUT, b"not a tech!");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        // The inner store wording, verbatim.
        let expected = LayoutStore::technology(&root, LAYOUT)
            .unwrap_err()
            .to_string();
        let error = effective_technology_for_layout(
            &root,
            LAYOUT,
            &project,
            &links,
            &registry,
            Some("tech_workspace"),
        )
        .unwrap_err();
        assert!(
            matches!(error, EffectiveTechnologyError::Sidecar(_)),
            "{error}"
        );
        assert_eq!(error.to_string(), expected);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_missing_sidecar_returns_library_technology() {
        let root = temporary("effective-missing-sidecar");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(&root, LAYOUT, &project, &links, &registry, None)
                .unwrap(),
            Some("tech_a".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_library_beats_workspace() {
        let root = temporary("effective-library-beats-workspace");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_a".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_unlinked_layout_falls_to_workspace() {
        let root = temporary("effective-unlinked");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_linked_but_registry_empty_falls_to_workspace() {
        let root = temporary("effective-registry-empty");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = LibraryTechnologies::new();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_stale_library_is_ignored() {
        let root = temporary("effective-stale-library");
        // `analog` is linked and assigned, but absent from the snapshot.
        let project = project_with_libraries(&["digital"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_two_libraries_same_technology_resolve_to_it() {
        let root = temporary("effective-same-technology");
        let project = project_with_libraries(&["analog", "digital"]);
        let links = links_with(&[
            ("analog", "inv", LinkKind::Layout, LAYOUT),
            ("digital", "nand", LinkKind::Layout, LAYOUT),
        ]);
        let registry = registry_with(&[("analog", "tech_a"), ("digital", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_a".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_two_libraries_different_technologies_are_ambiguous() {
        let root = temporary("effective-ambiguous");
        let project = project_with_libraries(&["analog", "digital"]);
        // Inserted digital-first; the report is sorted by library.
        let links = links_with(&[
            ("digital", "nand", LinkKind::Layout, LAYOUT),
            ("analog", "inv", LinkKind::Layout, LAYOUT),
        ]);
        let registry = registry_with(&[("analog", "tech_a"), ("digital", "tech_d")]);
        let error = effective_technology_for_layout(
            &root,
            LAYOUT,
            &project,
            &links,
            &registry,
            Some("tech_workspace"),
        )
        .unwrap_err();
        match &error {
            EffectiveTechnologyError::Ambiguous { layout, entries } => {
                assert_eq!(layout, LAYOUT);
                assert_eq!(
                    entries,
                    &vec!["analog=tech_a".to_string(), "digital=tech_d".to_string()]
                );
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        assert_eq!(
            error.to_string(),
            "layout 'inv_layout' is linked from multiple libraries with different \
             attached technologies: analog=tech_a, digital=tech_d"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_whitespace_workspace_is_none_and_nonblank_is_verbatim() {
        let root = temporary("effective-workspace-blank");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[]);
        let registry = LibraryTechnologies::new();
        for blank in ["", "  \t "] {
            assert_eq!(
                effective_technology_for_layout(
                    &root,
                    LAYOUT,
                    &project,
                    &links,
                    &registry,
                    Some(blank),
                )
                .unwrap(),
                None,
                "workspace {blank:?}"
            );
        }
        // A non-blank name is returned verbatim, matching the existing
        // CLI/MCP extraction and GUI filter rungs.
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some(" tech_workspace "),
            )
            .unwrap(),
            Some(" tech_workspace ".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_blank_sidecar_file_falls_through_to_library() {
        let root = temporary("effective-blank-sidecar");
        write_sidecar_bytes(&root, LAYOUT, b"  \n");
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_a".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_non_layout_links_are_ignored() {
        let root = temporary("effective-non-layout-links");
        let project = project_with_libraries(&["analog"]);
        // A schematic link to the same artifact name, and a layout
        // link to a different artifact: neither counts for rungs 2-3.
        let links = links_with(&[
            ("analog", "inv", LinkKind::Schematic, LAYOUT),
            ("analog", "amp", LinkKind::Layout, "other_layout"),
        ]);
        let registry = registry_with(&[("analog", "tech_a")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_cell_beats_library_and_workspace() {
        let root = temporary("effective-cell-beats-library");
        let project = project_with_cells(&[("analog", "inv")]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let mut registry = registry_with(&[("analog", "tech_lib")]);
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_cell".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_sidecar_beats_cell() {
        let root = temporary("effective-sidecar-beats-cell");
        LayoutStore::set_technology(&root, LAYOUT, Some("tech_sidecar")).unwrap();
        let project = project_with_cells(&[("analog", "inv")]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let mut registry = registry_with(&[("analog", "tech_lib")]);
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_sidecar".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_cell_absent_falls_through_to_library() {
        let root = temporary("effective-cell-absent");
        // The linked cell exists in the snapshot but has no cell
        // entry: the library rung supplies the technology.
        let project = project_with_cells(&[("analog", "inv")]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let registry = registry_with(&[("analog", "tech_lib")]);
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_lib".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_two_cells_different_technologies_are_ambiguous_cell_entries_only() {
        let root = temporary("effective-cell-ambiguous");
        let project = project_with_cells(&[("analog", "inv"), ("digital", "nand")]);
        // Inserted digital-first; the report is sorted by (library, cell).
        let links = links_with(&[
            ("digital", "nand", LinkKind::Layout, LAYOUT),
            ("analog", "inv", LinkKind::Layout, LAYOUT),
        ]);
        let mut registry = registry_with(&[("analog", "tech_lib_a"), ("digital", "tech_lib_d")]);
        registry.set_cell("analog", "inv", "tech_cell_a").unwrap();
        registry.set_cell("digital", "nand", "tech_cell_d").unwrap();
        let error = effective_technology_for_layout(
            &root,
            LAYOUT,
            &project,
            &links,
            &registry,
            Some("tech_workspace"),
        )
        .unwrap_err();
        match &error {
            EffectiveTechnologyError::Ambiguous { layout, entries } => {
                assert_eq!(layout, LAYOUT);
                assert_eq!(
                    entries,
                    &vec![
                        "analog/inv=tech_cell_a".to_string(),
                        "digital/nand=tech_cell_d".to_string(),
                    ]
                );
            }
            other => panic!("expected Ambiguous, got {other:?}"),
        }
        // Only cell-rung entries are listed — never the library rung.
        assert_eq!(
            error.to_string(),
            "layout 'inv_layout' is linked from multiple libraries with different \
             attached technologies: analog/inv=tech_cell_a, digital/nand=tech_cell_d"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_two_cells_same_technology_resolve_to_it() {
        let root = temporary("effective-cells-same-technology");
        let project = project_with_cells(&[("analog", "inv"), ("digital", "nand")]);
        let links = links_with(&[
            ("analog", "inv", LinkKind::Layout, LAYOUT),
            ("digital", "nand", LinkKind::Layout, LAYOUT),
        ]);
        // The library rung disagrees with itself, but the cell rung
        // resolves first and is never ambiguous with it.
        let mut registry = registry_with(&[("analog", "tech_lib_a"), ("digital", "tech_lib_d")]);
        registry.set_cell("analog", "inv", "tech_same").unwrap();
        registry.set_cell("digital", "nand", "tech_same").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_same".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_stale_cell_is_ignored_and_falls_to_library() {
        let root = temporary("effective-stale-cell");
        // `analog` exists but has no `inv` cell in the snapshot: the
        // cell entry for (analog, inv) is stale and ignored, while
        // the (live) library rung still supplies tech_lib.
        let project = project_with_libraries(&["analog"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let mut registry = registry_with(&[("analog", "tech_lib")]);
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_lib".to_string())
        );

        // A stale cell also never manufactures cell-rung ambiguity
        // against a live cell with a different technology.
        let project = project_with_cells(&[("analog", "amp")]);
        let links = links_with(&[
            ("analog", "inv", LinkKind::Layout, LAYOUT),
            ("analog", "amp", LinkKind::Layout, LAYOUT),
        ]);
        registry.set_cell("analog", "amp", "tech_amp").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_amp".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_stale_library_cell_entries_are_ignored() {
        let root = temporary("effective-stale-library-cell");
        // `analog` (and its `inv` cell entry) is absent from the
        // snapshot entirely: both registry rungs are ignored.
        let project = project_with_libraries(&["digital"]);
        let links = links_with(&[("analog", "inv", LinkKind::Layout, LAYOUT)]);
        let mut registry = registry_with(&[("analog", "tech_lib")]);
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn effective_unlinked_layout_with_cell_entries_falls_to_workspace() {
        let root = temporary("effective-unlinked-cell-entries");
        // Cell (and library) entries exist, but nothing links to
        // this layout: both registry rungs are skipped silently.
        let project = project_with_cells(&[("analog", "inv")]);
        let links = links_with(&[]);
        let mut registry = registry_with(&[("analog", "tech_lib")]);
        registry.set_cell("analog", "inv", "tech_cell").unwrap();
        assert_eq!(
            effective_technology_for_layout(
                &root,
                LAYOUT,
                &project,
                &links,
                &registry,
                Some("tech_workspace"),
            )
            .unwrap(),
            Some("tech_workspace".to_string())
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
