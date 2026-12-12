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

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::ProjectNames;
use crate::store::{ProjectStore, replace_atomic};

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
