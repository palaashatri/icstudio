//! Per-library technology assignment: which stored technology name each
//! project library uses.
//!
//! The registry binds one library name to one technology name. Technology
//! names are the names under which [`crate::TechnologyStore`] stores LEF
//! libraries; this module only records *which* name a library uses, and
//! only in memory until saved. Whether a named technology actually
//! exists in the store is checked at resolve time by the caller, not
//! here.
//!
//! Assignments persist deterministically to
//! `<root>/.icstudio/library-technology.json`:
//! `{"schemaVersion":1,"libraries":[{"library":"<name>","technology":"<name>"}]}`
//! rendered with 2-space indent like `view-links.json`, entries sorted
//! by library because the backing store is a `BTreeMap`. Saves write a
//! temporary file, fsync it, and rename it over the destination, so a
//! reader never observes a partial file. Loading uses the strict
//! platform JSON reader (duplicate keys and trailing data are
//! rejected); a missing file loads as an empty registry.
//!
//! Library names validate with [`ProjectNames`](crate::ProjectNames);
//! technology names use the stored-technology rule
//! ([`crate::TechnologyStore`]): `[A-Za-z0-9_.-]`, 1..=128 bytes, never
//! `.` or `..`.
//!
//! [`effective_technology_for_layout`] resolves a stored layout's
//! effective technology by the precedence sidecar > per-library
//! registry (via reverse view-link lookup) > workspace name; see its
//! documentation for the full chain, the no-fallback-on-a-broken-rung
//! rule, and the ambiguity policy. **An unlinked layout — the common
//! case — has no library rung at all and falls silently through to
//! the workspace name.**
//!
//! # Crash window and branch semantics
//!
//! This registry is **not transactional** with the authoritative project
//! snapshot (`project.icst`): it is a separate file, saved separately.
//! A crash between saving the snapshot and saving this registry can
//! leave stale entries (for a library that was renamed/deleted/copied
//! in the snapshot but not yet here) or miss a new entry. The snapshot
//! is authoritative — entries naming libraries the snapshot does not
//! contain are ignored at resolve time — and the `rename_library` /
//! `drop_library` / `copy_library` fix-ups are idempotent and
//! self-healing, so re-running them after a crash converges (a copy
//! onto an identical destination is skipped; a rename/drop with no
//! source entry affects nothing). Like `view-links.json` this registry
//! is not branch-scoped: branches carry only `project.icst`, while
//! `library-technology.json` stays with the working project.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::store::{ProjectStore, replace_atomic};
use crate::{LayoutStore, LayoutStoreError, LinkKind, Project, ProjectNames, ViewLinks};

/// File name of the persisted library-technology registry inside `.icstudio`.
pub const LIBRARY_TECHNOLOGY_FILE: &str = "library-technology.json";
/// Temporary file name used for atomic registry writes.
pub const LIBRARY_TECHNOLOGY_TEMP_FILE: &str = "library-technology.json.tmp";
/// Schema version of `library-technology.json`.
pub const LIBRARY_TECHNOLOGY_SCHEMA_VERSION: u32 = 1;

/// Error loading, saving, or fixing up the library-technology registry.
#[derive(Debug)]
pub enum LibraryTechnologiesError {
    /// Filesystem failure reading or writing `library-technology.json`.
    Io(io::Error),
    /// The persisted file is malformed or has an unsupported schema
    /// version or a duplicate library entry.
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

/// Per-library technology assignments, keyed by library name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryTechnologies {
    entries: BTreeMap<String, String>,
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
    pub fn save(root: &Path, registry: &Self) -> Result<(), LibraryTechnologiesError> {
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

    /// Instance form of [`LibraryTechnologies::save`]: `registry.save_to(root)`.
    pub fn save_to(&self, root: &Path) -> Result<(), LibraryTechnologiesError> {
        Self::save(root, self)
    }

    /// Deterministic JSON rendering of the persisted file (2-space
    /// indent, entries sorted by library).
    pub fn to_json(&self) -> String {
        if self.entries.is_empty() {
            return format!(
                "{{\n  \"schemaVersion\": {LIBRARY_TECHNOLOGY_SCHEMA_VERSION},\n  \"libraries\": []\n}}"
            );
        }
        let entries = self
            .entries
            .iter()
            .map(|(library, technology)| {
                format!(
                    "    {{\n      \"library\": \"{}\",\n      \"technology\": \"{}\"\n    }}",
                    escape(library),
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
    /// the strict platform JSON reader. Unknown top-level and entry
    /// fields, duplicate libraries, invalid names, and unsupported
    /// schema versions are rejected.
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
        if version != i64::from(LIBRARY_TECHNOLOGY_SCHEMA_VERSION) {
            return Err(LibraryTechnologiesError::Invalid(format!(
                "unsupported library-technology schema version {version}"
            )));
        }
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
                if !matches!(key, "library" | "technology") {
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
            if registry.entries.contains_key(&library) {
                return Err(LibraryTechnologiesError::Invalid(format!(
                    "duplicate library '{library}' in library-technology file"
                )));
            }
            registry.entries.insert(library, technology);
        }
        Ok(registry)
    }

    /// The technology assigned to `library`, if any.
    pub fn get(&self, library: &str) -> Option<&str> {
        self.entries.get(library).map(String::as_str)
    }

    /// Assigns `technology` to `library`, validating both names and
    /// returning the previously assigned technology, if any.
    pub fn set(
        &mut self,
        library: &str,
        technology: &str,
    ) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        let technology = validate_technology(technology)?;
        Ok(self.entries.insert(library, technology))
    }

    /// Clears the assignment of `library`, validating the name and
    /// returning the cleared technology, if any. Clearing a library
    /// with no assignment returns `None`; re-runs converge.
    pub fn clear(&mut self, library: &str) -> Result<Option<String>, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        Ok(self.entries.remove(&library))
    }

    /// The backing map, keyed by library name.
    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    /// Number of assignments.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no assignments are stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Moves the assignment of `old_library` to `new_library`; returns
    /// `1` if an assignment was moved, `0` otherwise.
    ///
    /// Destination collision is checked before any mutation: if the
    /// source has an assignment and `new_library` already has one
    /// (including rename-to-self), this errors with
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
        let Some(technology) = self.entries.get(&old_library).cloned() else {
            return Ok(0);
        };
        if self.entries.contains_key(&new_library) {
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination library '{new_library}' already exists"
            )));
        }
        self.entries.remove(&old_library);
        self.entries.insert(new_library, technology);
        Ok(1)
    }

    /// Drops the assignment of `library`; returns `1` if one was
    /// dropped, `0` otherwise, so re-runs converge.
    pub fn drop_library(&mut self, library: &str) -> Result<usize, LibraryTechnologiesError> {
        let library = validate_library(library)?;
        Ok(if self.entries.remove(&library).is_some() {
            1
        } else {
            0
        })
    }

    /// Copies the assignment of `source_library` to `new_library`;
    /// returns `1` if an assignment was inserted, `0` otherwise.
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
        let Some(technology) = self.entries.get(&source_library).cloned() else {
            return Ok(0);
        };
        if let Some(existing) = self.entries.get(&new_library) {
            if existing == &technology {
                return Ok(0);
            }
            return Err(LibraryTechnologiesError::DestinationExists(format!(
                "library technology destination library '{new_library}' already exists"
            )));
        }
        self.entries.insert(new_library, technology);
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
    /// back past a broken sidecar: neither the library rung nor the
    /// workspace name is consulted on this path.
    Sidecar(LayoutStoreError),
    /// The layout is linked (kind `layout`) from two or more libraries
    /// in `project` whose registry assignments name *different*
    /// technologies, so no single effective technology exists.
    /// Resolution never falls back to the workspace name (or picks a
    /// winner) on this path either.
    ///
    /// `libraries` holds one `<library>=<technology>` entry per
    /// conflicting assignment, sorted by library. `Display` is
    /// exactly:
    /// `layout '<layout>' is linked from multiple libraries with different attached technologies: <lib1>=<tech1>, <lib2>=<tech2>`
    /// with the entries joined by `, `.
    Ambiguous {
        layout: String,
        libraries: Vec<String>,
    },
}

impl std::fmt::Display for EffectiveTechnologyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EffectiveTechnologyError::Sidecar(error) => write!(f, "{error}"),
            EffectiveTechnologyError::Ambiguous { layout, libraries } => write!(
                f,
                "layout '{layout}' is linked from multiple libraries with different \
                 attached technologies: {}",
                libraries.join(", ")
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
/// sidecar > workspace, now with the per-library rung inserted:
///
/// 1. **Layout sidecar** — [`LayoutStore::technology`]
///    (`<project_root>/.icstudio/layouts/<layout_name>.tech`). A
///    present name wins outright. Only syntax is checked: whether
///    the named technology exists is the caller's open-time concern,
///    exactly as before this helper existed.
/// 2. **Per-library registry, via reverse view-link lookup** —
///    entries of `view_links` with kind `layout` whose artifact name
///    is exactly `layout_name` are reverse-looked-up: each distinct
///    linked library that exists in `project` contributes its
///    [`LibraryTechnologies::get`] assignment, if any. Exactly one
///    distinct assigned technology wins (several libraries sharing
///    it still resolve to it); zero falls through to rung 3; more
///    than one distinct technology is
///    [`EffectiveTechnologyError::Ambiguous`].
/// 3. **Workspace name** — the caller-supplied `workspace_name`,
///    already extracted from the workspace session by the caller.
///
/// **Unlinked layouts are the common case and skip rung 2 silently.**
/// A layout no view links to (or whose linked libraries are all
/// stale, absent from `project`, or unassigned in `registry`) simply
/// falls through to the workspace name: no error, no ambiguity, and
/// no record of which rung supplied the result.
///
/// # No fallback past a broken rung
///
/// Resolution is strictly first-hit. A corrupt sidecar (non-UTF-8,
/// or content that is not a valid technology name) is
/// [`EffectiveTechnologyError::Sidecar`] with the store's wording
/// verbatim, and neither rung below is consulted — mirroring the
/// pre-existing surfaces, where a present-but-broken sidecar naming
/// a deleted technology likewise never fell back. Ambiguity on rung
/// 2 is likewise an error, never a silent pick and never a fallback
/// to the workspace name. Only a sidecar that reads as *absent*
/// (missing file, or blank/whitespace-only content, which
/// [`LayoutStore::technology`] reports as `None`) falls through.
///
/// # Stale entries
///
/// View links naming libraries the authoritative `project` snapshot
/// does not contain are ignored on rung 2 (the snapshot decides
/// which libraries exist; the separate, non-transactional
/// `view-links.json` / `library-technology.json` files can lag it
/// after a crash). Stale libraries therefore never manufacture an
/// ambiguity and never supply a technology.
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
/// any view link can point at it, so there is nothing for rung 2 to
/// reverse-look-up on that path. This resolver is for resolving
/// already-stored (and possibly linked) layouts; the DEF-import
/// fallback keeps its existing sidecar > workspace behaviour and
/// does not use the library rung.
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

    // Rung 2: per-library registry via reverse view-link lookup.
    // Keyed by library (a `BTreeMap`, so sorted by library): distinct
    // libraries only, stale libraries (absent from the snapshot)
    // ignored, libraries with no assignment contributing nothing.
    let mut assigned: BTreeMap<String, String> = BTreeMap::new();
    for entry in view_links.list() {
        if entry.kind() != LinkKind::Layout || entry.name() != layout_name {
            continue;
        }
        if !project.libraries.contains_key(&entry.library) {
            continue;
        }
        if let Some(technology) = registry.get(&entry.library) {
            assigned
                .entry(entry.library.clone())
                .or_insert_with(|| technology.to_string());
        }
    }
    let distinct: BTreeSet<&str> = assigned.values().map(String::as_str).collect();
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
                libraries: assigned
                    .iter()
                    .map(|(library, technology)| format!("{library}={technology}"))
                    .collect(),
            });
        }
    }

    // Rung 3: the workspace name passed in. Whitespace-only counts as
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
        let expected = "{\n  \"schemaVersion\": 1,\n  \"libraries\": [\n    {\n      \"library\": \"analog\",\n      \"technology\": \"tech_a\"\n    },\n    {\n      \"library\": \"digital\",\n      \"technology\": \"tech_d\"\n    }\n  ]\n}\n";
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
    fn empty_registry_round_trips() {
        let registry = LibraryTechnologies::new();
        assert_eq!(
            registry.to_json(),
            "{\n  \"schemaVersion\": 1,\n  \"libraries\": []\n}"
        );
        assert_eq!(
            LibraryTechnologies::from_json(&registry.to_json()).unwrap(),
            registry
        );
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

    const LAYOUT: &str = "inv_layout";

    fn project_with_libraries(names: &[&str]) -> Project {
        let mut project =
            Project::restore(ObjectId::new(1, 2), "demo", Revision::ZERO, BTreeMap::new()).unwrap();
        for name in names {
            project = project.with_library_added(*name).unwrap();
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
            EffectiveTechnologyError::Ambiguous { layout, libraries } => {
                assert_eq!(layout, LAYOUT);
                assert_eq!(
                    libraries,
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
        // link to a different artifact: neither counts for rung 2.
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
}
