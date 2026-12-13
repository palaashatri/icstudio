//! Links from project hierarchy views to stored schematics, layouts, and
//! symbols.
//!
//! A view link binds one hierarchy view — identified by
//! `(library, cell, view)` — to a named artifact in one of the typed stores
//! (`SchematicStore`, `LayoutStore`, or `SymbolStore`). The stored files
//! themselves stay in their own stores; this module only records *which*
//! stored artifact backs which view, and only in memory until saved.
//!
//! Links persist deterministically to `<root>/.icstudio/view-links.json`:
//! a `schemaVersion` plus one entry per link, sorted by
//! `(library, cell, view)` because the backing store is a `BTreeMap`.
//! Saves write a temporary file, fsync it, and rename it over the
//! destination, so a reader never observes a partial file. Loading uses
//! the strict platform JSON reader (duplicate keys and trailing data are
//! rejected); a missing file loads as an empty set of links.
//!
//! Linking validates that the hierarchy view exists in the supplied
//! [`ProjectSnapshot`] and that every name is a safe component under
//! [`ProjectNames`](crate::ProjectNames). Linking a view that already has
//! a link *replaces* that link; there is at most one link per view.
//!
//! Direct saves ([`ViewLinks::save`]) refuse with a named error
//! while a manager-journal intent (`revision-*.mgrready` under
//! `.icstudio/journal`, published by `icstudio-command`'s manager
//! commits) is pending recovery, mirroring the manager-commit
//! recovery gate: a direct write must never land on registries a
//! committed manager operation has not finished updating, only for
//! the intent's roll-forward to silently overwrite it. The
//! journal-owned after-image saves (manager commit step 4 and
//! recovery roll-forward) use [`ViewLinks::save_journaled`]
//! instead; see its documentation.
//!
//! The `rename_*`/`drop_*`/`copy_*` fix-ups rekey this file after a
//! project-model rename, delete, or copy. They are not transactional
//! with the authoritative project snapshot: a crash between saving the
//! snapshot and saving these links can leave stale entries behind.
//! Stale entries are ignored at resolve time (the snapshot decides
//! which `(library, cell, view)` exist), and the fix-ups are safe to
//! re-run — copies skip destinations that already hold the identical
//! link, and renames/drops with no source entries affect nothing — so
//! a re-run converges. Like the snapshot file itself this registry is
//! not branch-scoped: branches carry only `project.icst`, while
//! `view-links.json` stays with the working project.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::store::{ProjectStore, ensure_no_pending_manager_intent, replace_atomic};
use crate::{ProjectNames, ProjectSnapshot};

/// File name of the persisted view links inside `.icstudio`.
pub const VIEW_LINKS_FILE: &str = "view-links.json";
/// Temporary file name used for atomic view-link writes.
pub const VIEW_LINKS_TEMP_FILE: &str = "view-links.json.tmp";
/// Schema version of `view-links.json`.
pub const VIEW_LINKS_SCHEMA_VERSION: u32 = 1;

/// Key identifying one hierarchy view: `(library, cell, view)`.
pub type ViewLinkKey = (String, String, String);

/// The typed store a view link points into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkKind {
    Schematic,
    Layout,
    Symbol,
}

impl LinkKind {
    /// Stable lowercase name of this kind (`schematic`, `layout`, `symbol`).
    pub fn as_str(self) -> &'static str {
        match self {
            LinkKind::Schematic => "schematic",
            LinkKind::Layout => "layout",
            LinkKind::Symbol => "symbol",
        }
    }

    /// Parses a kind name as written in `view-links.json` and on the CLI.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "schematic" => Some(LinkKind::Schematic),
            "layout" => Some(LinkKind::Layout),
            "symbol" => Some(LinkKind::Symbol),
            _ => None,
        }
    }
}

impl std::fmt::Display for LinkKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for LinkKind {
    type Err = ViewLinksError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        LinkKind::parse(value).ok_or_else(|| {
            ViewLinksError::Invalid(format!(
                "unknown link kind '{value}'; expected 'schematic', 'layout', or 'symbol'"
            ))
        })
    }
}

/// One stored artifact backing a hierarchy view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewLink {
    pub kind: LinkKind,
    pub name: String,
}

impl ViewLink {
    /// A link to the stored artifact `name` of `kind`, validating `name`
    /// with the project name rules (and rejecting `.`/`..`, which are not
    /// safe stored-artifact names).
    pub fn new(kind: LinkKind, name: impl Into<String>) -> Result<Self, ViewLinksError> {
        let name = validate_link_name(kind, name.into())?;
        Ok(ViewLink { kind, name })
    }

    /// Compact JSON rendering: `{"kind":"schematic","name":"inv"}`.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"kind\":\"{}\",\"name\":\"{}\"}}",
            self.kind.as_str(),
            escape(&self.name)
        )
    }
}

/// One view link together with the hierarchy view it binds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewLinkEntry {
    pub library: String,
    pub cell: String,
    pub view: String,
    pub link: ViewLink,
}

impl ViewLinkEntry {
    /// Kind of the linked stored artifact.
    pub fn kind(&self) -> LinkKind {
        self.link.kind
    }

    /// Name of the linked stored artifact.
    pub fn name(&self) -> &str {
        &self.link.name
    }

    /// Compact JSON rendering with the full `(library, cell, view)` key.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"library\":\"{}\",\"cell\":\"{}\",\"view\":\"{}\",\"kind\":\"{}\",\"name\":\"{}\"}}",
            escape(&self.library),
            escape(&self.cell),
            escape(&self.view),
            escape(self.link.kind.as_str()),
            escape(&self.link.name)
        )
    }
}

/// Error linking, unlinking, loading, or saving view links.
#[derive(Debug)]
pub enum ViewLinksError {
    /// Filesystem failure reading or writing `view-links.json`.
    Io(io::Error),
    /// The persisted file is malformed, has an unsupported schema version,
    /// or names an unknown link kind.
    Invalid(String),
    /// A library, cell, view, or target name is not a safe component.
    InvalidName(String),
    /// The snapshot has no library with this name.
    UnknownLibrary { library: String },
    /// The named library has no cell with this name.
    UnknownCell { library: String, cell: String },
    /// The named cell has no view with this name.
    UnknownView {
        library: String,
        cell: String,
        view: String,
    },
    /// No link is stored for this view.
    NoLink {
        library: String,
        cell: String,
        view: String,
    },
    /// A rename/copy destination already holds a link that would be
    /// clobbered or merged. The message names the destination scope or
    /// view; fix-up operations check this before mutating, so the map is
    /// unchanged when this error is returned.
    DestinationExists(String),
}

impl std::fmt::Display for ViewLinksError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ViewLinksError::Io(error) => write!(f, "view-links file error: {error}"),
            ViewLinksError::Invalid(message) => f.write_str(message),
            ViewLinksError::InvalidName(message) => f.write_str(message),
            ViewLinksError::UnknownLibrary { library } => {
                write!(f, "unknown library '{library}'")
            }
            ViewLinksError::UnknownCell { library, cell } => {
                write!(f, "unknown cell '{library}/{cell}'")
            }
            ViewLinksError::UnknownView {
                library,
                cell,
                view,
            } => write!(f, "unknown view '{library}/{cell}/{view}'"),
            ViewLinksError::NoLink {
                library,
                cell,
                view,
            } => write!(f, "no view link for '{library}/{cell}/{view}'"),
            ViewLinksError::DestinationExists(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ViewLinksError {}

/// Singular alias for [`ViewLinksError`].
pub type ViewLinkError = ViewLinksError;

impl From<io::Error> for ViewLinksError {
    fn from(error: io::Error) -> Self {
        ViewLinksError::Io(error)
    }
}

impl From<crate::ProjectNamesError> for ViewLinksError {
    fn from(error: crate::ProjectNamesError) -> Self {
        ViewLinksError::InvalidName(error.to_string())
    }
}

/// The stored-artifact name checked against the project name rules for
/// `kind` (`schematic`, `layout`, or `symbol`), plus the file-name safety
/// the typed stores require (never `.` or `..`).
fn validate_link_name(kind: LinkKind, name: String) -> Result<String, ViewLinksError> {
    let checked = ProjectNames::component(kind.as_str(), name)?;
    if checked == "." || checked == ".." {
        return Err(ViewLinksError::InvalidName(format!(
            "{} name '{checked}' is not a safe file name",
            kind.as_str()
        )));
    }
    Ok(checked)
}

/// Validates one hierarchy component (`library`, `cell`, or `view`).
fn validate_view_component(kind: &str, value: &str) -> Result<String, ViewLinksError> {
    Ok(ProjectNames::component(kind, value.to_string())?)
}

/// All view links of one project, keyed by `(library, cell, view)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewLinks {
    links: BTreeMap<ViewLinkKey, ViewLink>,
}

impl ViewLinks {
    /// An empty set of links.
    pub fn new() -> Self {
        ViewLinks {
            links: BTreeMap::new(),
        }
    }

    /// `<root>/.icstudio/view-links.json`.
    pub fn file_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(VIEW_LINKS_FILE)
    }

    /// Alias for [`ViewLinks::file_path`].
    pub fn path(root: &Path) -> PathBuf {
        Self::file_path(root)
    }

    /// Temporary sibling used for atomic saves.
    pub fn temp_path(root: &Path) -> PathBuf {
        ProjectStore::state_path(root).join(VIEW_LINKS_TEMP_FILE)
    }

    /// Loads the links stored under `root`; a missing file is empty.
    pub fn load(root: &Path) -> Result<Self, ViewLinksError> {
        let path = Self::file_path(root);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::from_json(&text),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ViewLinks::new()),
            Err(error) => Err(ViewLinksError::Io(error)),
        }
    }

    /// Persists `links` to `<root>/.icstudio/view-links.json` atomically
    /// (temporary file, fsync, rename), creating `.icstudio` if needed.
    ///
    /// This is the direct-writer entry point (CLI/MCP/UI link and
    /// unlink flows): it refuses with a named
    /// [`ViewLinksError::Io`] (`InvalidData`, "manager journal
    /// recovery pending: manager intent revision <n> …") before
    /// touching anything when a manager-journal intent is pending
    /// recovery under `root`, mirroring the manager-commit gate in
    /// `icstudio-command`. The destination file is left
    /// byte-identical and the intent is retained for the next
    /// recovery (project open), after which the same save proceeds.
    /// With no intent pending the write is byte-identical to the
    /// legacy atomic save. Callers should hold the project commit
    /// lock across their load-modify-save, as the surfaces do, so
    /// the pending check cannot race a manager commit publishing
    /// its intent.
    pub fn save(root: &Path, links: &Self) -> Result<(), ViewLinksError> {
        ensure_no_pending_manager_intent(root)?;
        Self::save_inner(root, links)
    }

    /// Instance form of [`ViewLinks::save`]: `links.save_to(root)`.
    /// Same pending-intent refusal as [`ViewLinks::save`].
    pub fn save_to(&self, root: &Path) -> Result<(), ViewLinksError> {
        Self::save(root, self)
    }

    /// Journal-owned counterpart of [`ViewLinks::save`] (and
    /// [`ViewLinks::save_journaled_to`] of [`ViewLinks::save_to`]):
    /// the same atomic write with *no* pending-intent check.
    ///
    /// Only for the journal owners in `icstudio-command`: the
    /// manager-commit step-4 fix-up save and recovery roll-forward.
    /// Both hold the project commit lock, have passed the recovery
    /// gate (or are the recovery), and persist the exact
    /// after-images of the intent they own — refusing there would
    /// deadlock the roll-forward against its own intent. Direct
    /// writers must use [`ViewLinks::save`] /
    /// [`ViewLinks::save_to`].
    pub fn save_journaled(root: &Path, links: &Self) -> Result<(), ViewLinksError> {
        Self::save_inner(root, links)
    }

    /// Instance form of [`ViewLinks::save_journaled`]:
    /// `links.save_journaled_to(root)`. See that method's
    /// documentation for who may call this.
    pub fn save_journaled_to(&self, root: &Path) -> Result<(), ViewLinksError> {
        Self::save_journaled(root, self)
    }

    /// The legacy atomic save body shared by the gated and
    /// journal-owned entry points.
    fn save_inner(root: &Path, links: &Self) -> Result<(), ViewLinksError> {
        let state = ProjectStore::state_path(root);
        std::fs::create_dir_all(&state)?;
        let temporary = Self::temp_path(root);
        let destination = Self::file_path(root);
        let text = format!("{}\n", links.to_json());
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.flush()?;
            file.sync_all()?;
        }
        if let Err(error) = replace_atomic(&temporary, &destination) {
            let _ = std::fs::remove_file(&temporary);
            return Err(ViewLinksError::Io(error));
        }
        Ok(())
    }

    /// Deterministic JSON rendering of the persisted file (2-space indent,
    /// entries sorted by `(library, cell, view)`).
    pub fn to_json(&self) -> String {
        if self.links.is_empty() {
            return format!(
                "{{\n  \"schemaVersion\": {VIEW_LINKS_SCHEMA_VERSION},\n  \"links\": []\n}}"
            );
        }
        let entries = self
            .links
            .iter()
            .map(|((library, cell, view), link)| {
                format!(
                    "    {{\n      \"library\": \"{}\",\n      \"cell\": \"{}\",\n      \"view\": \"{}\",\n      \"kind\": \"{}\",\n      \"name\": \"{}\"\n    }}",
                    escape(library),
                    escape(cell),
                    escape(view),
                    link.kind.as_str(),
                    escape(&link.name)
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        format!(
            "{{\n  \"schemaVersion\": {VIEW_LINKS_SCHEMA_VERSION},\n  \"links\": [\n{entries}\n  ]\n}}"
        )
    }

    /// Parses a file written by [`ViewLinks::to_json`] with the strict
    /// platform JSON reader. Unknown fields, duplicate links, invalid
    /// names, and unsupported schema versions are rejected. The legacy
    /// `schema_version` spelling is accepted for `schemaVersion`.
    pub fn from_json(text: &str) -> Result<Self, ViewLinksError> {
        let root = parse(text).map_err(|error| {
            ViewLinksError::Invalid(format!("invalid view-links JSON: {error}"))
        })?;
        let object = match &root {
            JsonValue::Object(object) => object,
            _ => {
                return Err(ViewLinksError::Invalid(
                    "view-links file is not a JSON object".to_string(),
                ));
            }
        };
        for (key, _) in object.iter() {
            if !matches!(key, "schemaVersion" | "schema_version" | "links") {
                return Err(ViewLinksError::Invalid(format!(
                    "view-links file has unsupported field '{key}'"
                )));
            }
        }
        let version = object
            .get("schemaVersion")
            .or_else(|| object.get("schema_version"))
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| {
                ViewLinksError::Invalid("view-links file is missing 'schemaVersion'".to_string())
            })?;
        if version != i64::from(VIEW_LINKS_SCHEMA_VERSION) {
            return Err(ViewLinksError::Invalid(format!(
                "unsupported view-links schema version {version}"
            )));
        }
        let items = object
            .get("links")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| {
                ViewLinksError::Invalid("view-links file is missing 'links'".to_string())
            })?;
        let mut links = ViewLinks::new();
        for item in items {
            let entry = match item {
                JsonValue::Object(entry) => entry,
                _ => {
                    return Err(ViewLinksError::Invalid(
                        "view-links entry is not an object".to_string(),
                    ));
                }
            };
            for (key, _) in entry.iter() {
                if !matches!(key, "library" | "cell" | "view" | "kind" | "name") {
                    return Err(ViewLinksError::Invalid(format!(
                        "view-links entry has unsupported field '{key}'"
                    )));
                }
            }
            let field = |key: &str| -> Result<String, ViewLinksError> {
                entry
                    .get(key)
                    .and_then(JsonValue::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| {
                        ViewLinksError::Invalid(format!("view-links entry is missing '{key}'"))
                    })
            };
            let library = validate_view_component("library", &field("library")?)?;
            let cell = validate_view_component("cell", &field("cell")?)?;
            let view = validate_view_component("view", &field("view")?)?;
            let kind_text = field("kind")?;
            let kind = LinkKind::parse(&kind_text).ok_or_else(|| {
                ViewLinksError::Invalid(format!(
                    "unknown link kind '{kind_text}'; expected 'schematic', 'layout', or 'symbol'"
                ))
            })?;
            let link = ViewLink::new(kind, field("name")?)?;
            let key = (library, cell, view);
            if links.links.contains_key(&key) {
                return Err(ViewLinksError::Invalid(format!(
                    "duplicate view link for '{}/{}/{}'",
                    key.0, key.1, key.2
                )));
            }
            links.links.insert(key, link);
        }
        Ok(links)
    }

    /// Links `link` to the hierarchy view `(library, cell, view)`.
    ///
    /// The library, cell, and view must exist in `snapshot` (the error
    /// names the first missing component), and the target name must be a
    /// safe component. If the view already has a link it is *replaced*;
    /// the previous link, if any, is returned.
    pub fn link(
        &mut self,
        snapshot: &ProjectSnapshot,
        library: &str,
        cell: &str,
        view: &str,
        link: ViewLink,
    ) -> Result<Option<ViewLink>, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let cell = validate_view_component("cell", cell)?;
        let view = validate_view_component("view", view)?;
        let link = ViewLink {
            kind: link.kind,
            name: validate_link_name(link.kind, link.name)?,
        };
        let library_entry =
            snapshot
                .libraries
                .get(&library)
                .ok_or_else(|| ViewLinksError::UnknownLibrary {
                    library: library.clone(),
                })?;
        let cell_entry =
            library_entry
                .cells
                .get(&cell)
                .ok_or_else(|| ViewLinksError::UnknownCell {
                    library: library.clone(),
                    cell: cell.clone(),
                })?;
        if !cell_entry.views.contains_key(&view) {
            return Err(ViewLinksError::UnknownView {
                library,
                cell,
                view,
            });
        }
        Ok(self.links.insert((library, cell, view), link))
    }

    /// Removes the link for `(library, cell, view)` and returns it.
    /// Errors with [`ViewLinksError::NoLink`] when no link is stored.
    pub fn unlink(
        &mut self,
        library: &str,
        cell: &str,
        view: &str,
    ) -> Result<ViewLink, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let cell = validate_view_component("cell", cell)?;
        let view = validate_view_component("view", view)?;
        self.links
            .remove(&(library.clone(), cell.clone(), view.clone()))
            .ok_or(ViewLinksError::NoLink {
                library,
                cell,
                view,
            })
    }

    /// Rekeys every link of `old_library` to `new_library`; returns the
    /// number of links rekeyed.
    ///
    /// Destination collision is checked before any mutation: if the
    /// source has links and any link already sits under `new_library`
    /// (including `new_library == old_library` with source links, i.e.
    /// rename-to-self), this errors with
    /// `view link destination library '<new>' already exists` and the
    /// map is unchanged. No silent merge. With no source links this is
    /// a no-op returning `0`, so a re-run after an already-applied
    /// rename converges instead of erroring.
    pub fn rename_library(
        &mut self,
        old_library: &str,
        new_library: &str,
    ) -> Result<usize, ViewLinksError> {
        let old_library = validate_view_component("library", old_library)?;
        let new_library = validate_view_component("library", new_library)?;
        let has_source = self.links.keys().any(|key| key.0 == old_library);
        if !has_source {
            return Ok(0);
        }
        if self.links.keys().any(|key| key.0 == new_library) {
            return Err(ViewLinksError::DestinationExists(format!(
                "view link destination library '{new_library}' already exists"
            )));
        }
        let mut rebuilt = BTreeMap::new();
        let mut affected = 0;
        for ((library, cell, view), link) in std::mem::take(&mut self.links) {
            let library = if library == old_library {
                affected += 1;
                new_library.clone()
            } else {
                library
            };
            rebuilt.insert((library, cell, view), link);
        }
        self.links = rebuilt;
        Ok(affected)
    }

    /// Rekeys every link of the cell `(library, old_cell)` to `new_cell`;
    /// returns the number of links rekeyed. The cell analogue of
    /// [`ViewLinks::rename_library`]: a destination collision (including
    /// rename-to-self with source links) is
    /// `view link destination cell '<library>/<new>' already exists`,
    /// checked before mutation; no source links is a no-op returning `0`.
    pub fn rename_cell(
        &mut self,
        library: &str,
        old_cell: &str,
        new_cell: &str,
    ) -> Result<usize, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let old_cell = validate_view_component("cell", old_cell)?;
        let new_cell = validate_view_component("cell", new_cell)?;
        let has_source = self
            .links
            .keys()
            .any(|key| key.0 == library && key.1 == old_cell);
        if !has_source {
            return Ok(0);
        }
        if self
            .links
            .keys()
            .any(|key| key.0 == library && key.1 == new_cell)
        {
            return Err(ViewLinksError::DestinationExists(format!(
                "view link destination cell '{library}/{new_cell}' already exists"
            )));
        }
        let mut rebuilt = BTreeMap::new();
        let mut affected = 0;
        for ((lib, cell, view), link) in std::mem::take(&mut self.links) {
            let cell = if lib == library && cell == old_cell {
                affected += 1;
                new_cell.clone()
            } else {
                cell
            };
            rebuilt.insert((lib, cell, view), link);
        }
        self.links = rebuilt;
        Ok(affected)
    }

    /// Rekeys the link of the view `(library, cell, old_view)` to
    /// `new_view`; returns the number of links rekeyed (at most `1`, since
    /// a view has at most one link). The view analogue of
    /// [`ViewLinks::rename_cell`]: a destination collision (including
    /// rename-to-self with a source link) is
    /// `view link destination view '<library>/<cell>/<new>' already exists`,
    /// checked before mutation; no source link is a no-op returning `0`,
    /// so a re-run after an already-applied rename converges.
    pub fn rename_view(
        &mut self,
        library: &str,
        cell: &str,
        old_view: &str,
        new_view: &str,
    ) -> Result<usize, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let cell = validate_view_component("cell", cell)?;
        let old_view = validate_view_component("view", old_view)?;
        let new_view = validate_view_component("view", new_view)?;
        let has_source = self
            .links
            .keys()
            .any(|key| key.0 == library && key.1 == cell && key.2 == old_view);
        if !has_source {
            return Ok(0);
        }
        if self
            .links
            .keys()
            .any(|key| key.0 == library && key.1 == cell && key.2 == new_view)
        {
            return Err(ViewLinksError::DestinationExists(format!(
                "view link destination view '{library}/{cell}/{new_view}' already exists"
            )));
        }
        let mut rebuilt = BTreeMap::new();
        let mut affected = 0;
        for ((lib, cell_name, view), link) in std::mem::take(&mut self.links) {
            let view = if lib == library && cell_name == cell && view == old_view {
                affected += 1;
                new_view.clone()
            } else {
                view
            };
            rebuilt.insert((lib, cell_name, view), link);
        }
        self.links = rebuilt;
        Ok(affected)
    }

    /// Drops every link of `library`; returns the number dropped. A
    /// library with no links drops `0`, so re-runs converge.
    pub fn drop_library(&mut self, library: &str) -> Result<usize, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let before = self.links.len();
        self.links.retain(|key, _| key.0 != library);
        Ok(before - self.links.len())
    }

    /// Drops every link of the cell `(library, cell)`; returns the number
    /// dropped. A cell with no links drops `0`.
    pub fn drop_cell(&mut self, library: &str, cell: &str) -> Result<usize, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let cell = validate_view_component("cell", cell)?;
        let before = self.links.len();
        self.links
            .retain(|key, _| !(key.0 == library && key.1 == cell));
        Ok(before - self.links.len())
    }

    /// Drops the link of the view `(library, cell, view)`; returns the
    /// number dropped (`1` if a link was stored, else `0`). A view with
    /// no link drops `0`, so re-runs converge.
    pub fn drop_view(
        &mut self,
        library: &str,
        cell: &str,
        view: &str,
    ) -> Result<usize, ViewLinksError> {
        let library = validate_view_component("library", library)?;
        let cell = validate_view_component("cell", cell)?;
        let view = validate_view_component("view", view)?;
        let before = self.links.len();
        self.links
            .retain(|key, _| !(key.0 == library && key.1 == cell && key.2 == view));
        Ok(before - self.links.len())
    }

    /// Duplicates every link of `source_library` under `new_library`,
    /// pointing at the *same* stored artifacts; returns the number of
    /// links newly inserted.
    ///
    /// Collision is checked for every source entry before any mutation:
    /// a destination view holding a *different* link errors with
    /// `view link destination '<new>/<cell>/<view>' already exists` and
    /// the map is unchanged. A destination view already holding the
    /// identical link is skipped (not counted), so a crash re-run after
    /// a partial copy converges: identical destinations stay, missing
    /// ones are inserted. Copying a library onto itself therefore
    /// inserts `0`.
    pub fn copy_library(
        &mut self,
        source_library: &str,
        new_library: &str,
    ) -> Result<usize, ViewLinksError> {
        let source_library = validate_view_component("library", source_library)?;
        let new_library = validate_view_component("library", new_library)?;
        let sources: Vec<(String, String, ViewLink)> = self
            .links
            .iter()
            .filter(|((library, _, _), _)| library == &source_library)
            .map(|((_, cell, view), link)| (cell.clone(), view.clone(), link.clone()))
            .collect();
        for (cell, view, link) in &sources {
            if let Some(existing) =
                self.links
                    .get(&(new_library.clone(), cell.clone(), view.clone()))
                && existing != link
            {
                return Err(ViewLinksError::DestinationExists(format!(
                    "view link destination '{new_library}/{cell}/{view}' already exists"
                )));
            }
        }
        let mut affected = 0;
        for (cell, view, link) in sources {
            let key = (new_library.clone(), cell, view);
            if !self.links.contains_key(&key) {
                affected += 1;
            }
            self.links.insert(key, link);
        }
        Ok(affected)
    }

    /// Duplicates every link of the cell `(source_library, source_cell)`
    /// under `(dest_library, dest_cell)`, pointing at the same stored
    /// artifacts; returns the number of links newly inserted. The cell
    /// analogue of [`ViewLinks::copy_library`], with the same
    /// pre-mutation differing-destination check and identical-destination
    /// skip (copying a cell onto itself inserts `0`).
    pub fn copy_cell(
        &mut self,
        source_library: &str,
        source_cell: &str,
        dest_library: &str,
        dest_cell: &str,
    ) -> Result<usize, ViewLinksError> {
        let source_library = validate_view_component("library", source_library)?;
        let source_cell = validate_view_component("cell", source_cell)?;
        let dest_library = validate_view_component("library", dest_library)?;
        let dest_cell = validate_view_component("cell", dest_cell)?;
        let sources: Vec<(String, ViewLink)> = self
            .links
            .iter()
            .filter(|((library, cell, _), _)| library == &source_library && cell == &source_cell)
            .map(|((_, _, view), link)| (view.clone(), link.clone()))
            .collect();
        for (view, link) in &sources {
            if let Some(existing) =
                self.links
                    .get(&(dest_library.clone(), dest_cell.clone(), view.clone()))
                && existing != link
            {
                return Err(ViewLinksError::DestinationExists(format!(
                    "view link destination '{dest_library}/{dest_cell}/{view}' already exists"
                )));
            }
        }
        let mut affected = 0;
        for (view, link) in sources {
            let key = (dest_library.clone(), dest_cell.clone(), view);
            if !self.links.contains_key(&key) {
                affected += 1;
            }
            self.links.insert(key, link);
        }
        Ok(affected)
    }

    /// Duplicates the link of the view
    /// `(source_library, source_cell, source_view)` under
    /// `(dest_library, dest_cell, dest_view)`, pointing at the same
    /// stored artifact; returns the number of links newly inserted
    /// (at most `1`). The view analogue of [`ViewLinks::copy_cell`],
    /// with the same pre-mutation differing-destination check
    /// (`view link destination '<dest>/<cell>/<view>' already exists`)
    /// and identical-destination skip, so copying a view onto itself —
    /// or re-running after a partial copy — inserts `0`. With no
    /// source link this is a no-op returning `0`.
    pub fn copy_view(
        &mut self,
        source_library: &str,
        source_cell: &str,
        source_view: &str,
        dest_library: &str,
        dest_cell: &str,
        dest_view: &str,
    ) -> Result<usize, ViewLinksError> {
        let source_library = validate_view_component("library", source_library)?;
        let source_cell = validate_view_component("cell", source_cell)?;
        let source_view = validate_view_component("view", source_view)?;
        let dest_library = validate_view_component("library", dest_library)?;
        let dest_cell = validate_view_component("cell", dest_cell)?;
        let dest_view = validate_view_component("view", dest_view)?;
        let sources: Vec<ViewLink> = self
            .links
            .iter()
            .filter(|((library, cell, view), _)| {
                library == &source_library && cell == &source_cell && view == &source_view
            })
            .map(|(_, link)| link.clone())
            .collect();
        for link in &sources {
            if let Some(existing) =
                self.links
                    .get(&(dest_library.clone(), dest_cell.clone(), dest_view.clone()))
                && existing != link
            {
                return Err(ViewLinksError::DestinationExists(format!(
                    "view link destination '{dest_library}/{dest_cell}/{dest_view}' already exists"
                )));
            }
        }
        let mut affected = 0;
        for link in sources {
            let key = (dest_library.clone(), dest_cell.clone(), dest_view.clone());
            if !self.links.contains_key(&key) {
                affected += 1;
            }
            self.links.insert(key, link);
        }
        Ok(affected)
    }

    /// The link stored for `(library, cell, view)`, if any.
    pub fn get(&self, library: &str, cell: &str, view: &str) -> Option<&ViewLink> {
        self.links
            .get(&(library.to_string(), cell.to_string(), view.to_string()))
    }

    /// The link stored for the hierarchy view, if any (alias of
    /// [`ViewLinks::get`]).
    pub fn for_view(&self, library: &str, cell: &str, view: &str) -> Option<&ViewLink> {
        self.get(library, cell, view)
    }

    /// Every link with its hierarchy key, sorted by `(library, cell, view)`.
    pub fn list(&self) -> Vec<ViewLinkEntry> {
        self.links
            .iter()
            .map(|((library, cell, view), link)| ViewLinkEntry {
                library: library.clone(),
                cell: cell.clone(),
                view: view.clone(),
                link: link.clone(),
            })
            .collect()
    }

    /// The backing map, keyed by `(library, cell, view)`.
    pub fn links(&self) -> &BTreeMap<ViewLinkKey, ViewLink> {
        &self.links
    }

    /// Number of stored links.
    pub fn len(&self) -> usize {
        self.links.len()
    }

    /// Whether no links are stored.
    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ObjectId, Project, Revision};

    static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn temporary(label: &str) -> PathBuf {
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-view-links-{label}-{}-{}-{sequence}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// A snapshot holding `analog/inv/{layout,schematic,symbol}`.
    fn snapshot() -> ProjectSnapshot {
        let project =
            Project::restore(ObjectId::new(1, 2), "demo", Revision::ZERO, BTreeMap::new())
                .unwrap()
                .with_library_added("analog")
                .unwrap()
                .with_cell_added("analog", "inv")
                .unwrap()
                .with_view_added("analog", "inv", "schematic", "schematic")
                .unwrap()
                .with_view_added("analog", "inv", "layout", "layout")
                .unwrap()
                .with_view_added("analog", "inv", "symbol", "symbol")
                .unwrap();
        project.snapshot()
    }

    fn schematic_link(name: &str) -> ViewLink {
        ViewLink {
            kind: LinkKind::Schematic,
            name: name.to_string(),
        }
    }

    #[test]
    fn kind_names_round_trip() {
        for (kind, text) in [
            (LinkKind::Schematic, "schematic"),
            (LinkKind::Layout, "layout"),
            (LinkKind::Symbol, "symbol"),
        ] {
            assert_eq!(kind.as_str(), text);
            assert_eq!(LinkKind::parse(text), Some(kind));
            assert_eq!(text.parse::<LinkKind>().unwrap(), kind);
        }
        assert_eq!(LinkKind::parse("bogus"), None);
        assert!(ViewLink::new(LinkKind::Schematic, "inv").is_ok());
        assert!(ViewLink::new(LinkKind::Schematic, "../escape").is_err());
        assert!(ViewLink::new(LinkKind::Layout, "..").is_err());
    }

    #[test]
    fn round_trip_persists_sorted_and_deterministically() {
        let root = temporary("round-trip");
        // A missing file loads as empty.
        let mut links = ViewLinks::load(&root).unwrap();
        assert!(links.is_empty());

        let snapshot = snapshot();
        // Insert out of order; storage and listing are sorted by view.
        links
            .link(
                &snapshot,
                "analog",
                "inv",
                "symbol",
                ViewLink {
                    kind: LinkKind::Symbol,
                    name: "inv_sym".to_string(),
                },
            )
            .unwrap();
        links
            .link(
                &snapshot,
                "analog",
                "inv",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap();

        ViewLinks::save(&root, &links).unwrap();
        let file = ViewLinks::file_path(&root);
        assert_eq!(file, root.join(".icstudio/view-links.json"));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"schemaVersion\": 1"), "{text}");
        // No temporary file is left behind by the atomic write.
        assert!(!ViewLinks::temp_path(&root).exists());

        let loaded = ViewLinks::load(&root).unwrap();
        assert_eq!(loaded, links);
        let views: Vec<String> = loaded.list().into_iter().map(|entry| entry.view).collect();
        assert_eq!(views, ["schematic", "symbol"]);

        // Saving the same links again is byte-identical.
        ViewLinks::save(&root, &loaded).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

        // to_json/from_json agree with the persisted form.
        assert_eq!(ViewLinks::from_json(&links.to_json()).unwrap(), links);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn save_refuses_while_manager_intent_pending_and_journaled_save_bypasses() {
        let root = temporary("pending-intent-gate");
        let snapshot = snapshot();
        let mut links = ViewLinks::new();
        links
            .link(
                &snapshot,
                "analog",
                "inv",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap();
        // No journal directory at all: the gated save is the legacy
        // atomic write.
        ViewLinks::save(&root, &links).unwrap();
        let file = ViewLinks::file_path(&root);
        let before = std::fs::read(&file).unwrap();

        // A published intent the project layer does not decode: it
        // keys off the `.mgrready` file name only.
        let journal = root.join(".icstudio").join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        let intent = journal.join("revision-00000000000000000004.mgrready");
        std::fs::write(&intent, "placeholder\n").unwrap();

        links
            .link(
                &snapshot,
                "analog",
                "inv",
                "symbol",
                ViewLink {
                    kind: LinkKind::Symbol,
                    name: "inv_sym".to_string(),
                },
            )
            .unwrap();
        let error = ViewLinks::save(&root, &links).unwrap_err();
        assert!(
            matches!(error, ViewLinksError::Io(ref e) if e.kind() == io::ErrorKind::InvalidData),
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
        // The instance form refuses identically.
        assert!(links.save_to(&root).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // The journal-owned bypass writes the same bytes.
        links.save_journaled_to(&root).unwrap();
        let journaled = std::fs::read(&file).unwrap();
        assert_ne!(journaled, before);

        // Once the intent clears, the gated save proceeds and is
        // byte-identical to the journaled write.
        std::fs::remove_file(&intent).unwrap();
        ViewLinks::save(&root, &links).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), journaled);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hierarchy_validation_names_the_missing_component() {
        let snapshot = snapshot();
        let mut links = ViewLinks::new();

        let error = links
            .link(
                &snapshot,
                "digital",
                "inv",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap_err();
        assert!(
            matches!(error, ViewLinksError::UnknownLibrary { .. }),
            "{error}"
        );
        assert_eq!(error.to_string(), "unknown library 'digital'");

        let error = links
            .link(
                &snapshot,
                "analog",
                "amp",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap_err();
        assert!(
            matches!(error, ViewLinksError::UnknownCell { .. }),
            "{error}"
        );
        assert_eq!(error.to_string(), "unknown cell 'analog/amp'");

        let error = links
            .link(
                &snapshot,
                "analog",
                "inv",
                "verilog",
                schematic_link("inv_sch"),
            )
            .unwrap_err();
        assert!(
            matches!(error, ViewLinksError::UnknownView { .. }),
            "{error}"
        );
        assert_eq!(error.to_string(), "unknown view 'analog/inv/verilog'");

        // Failed links store nothing.
        assert!(links.is_empty());
    }

    #[test]
    fn unsafe_names_are_rejected() {
        let snapshot = snapshot();
        let mut links = ViewLinks::new();

        let error = links
            .link(
                &snapshot,
                "analog",
                "inv",
                "schematic",
                schematic_link("../escape"),
            )
            .unwrap_err();
        assert!(matches!(error, ViewLinksError::InvalidName(_)), "{error}");
        assert!(error.to_string().contains("schematic name"), "{error}");

        let error = links
            .link(
                &snapshot,
                "bad/name",
                "inv",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap_err();
        assert!(matches!(error, ViewLinksError::InvalidName(_)), "{error}");
        assert!(links.is_empty());
    }

    #[test]
    fn linking_a_view_replaces_its_existing_link() {
        let snapshot = snapshot();
        let mut links = ViewLinks::new();

        let previous = links
            .link(
                &snapshot,
                "analog",
                "inv",
                "schematic",
                schematic_link("inv_sch"),
            )
            .unwrap();
        assert_eq!(previous, None);

        let previous = links
            .link(
                &snapshot,
                "analog",
                "inv",
                "schematic",
                ViewLink {
                    kind: LinkKind::Layout,
                    name: "inv_layout".to_string(),
                },
            )
            .unwrap();
        assert_eq!(previous, Some(schematic_link("inv_sch")));
        assert_eq!(links.len(), 1);
        let stored = links.get("analog", "inv", "schematic").unwrap();
        assert_eq!(stored.kind, LinkKind::Layout);
        assert_eq!(stored.name, "inv_layout");
        assert_eq!(
            links.for_view("analog", "inv", "schematic"),
            links.get("analog", "inv", "schematic")
        );
        assert_eq!(links.for_view("analog", "inv", "layout"), None);

        let removed = links.unlink("analog", "inv", "schematic").unwrap();
        assert_eq!(removed.name, "inv_layout");
        assert!(links.is_empty());

        let error = links.unlink("analog", "inv", "schematic").unwrap_err();
        assert!(matches!(error, ViewLinksError::NoLink { .. }), "{error}");
        assert_eq!(error.to_string(), "no view link for 'analog/inv/schematic'");
    }

    #[test]
    fn corrupt_and_unsupported_files_are_errors() {
        let root = temporary("corrupt");
        std::fs::create_dir_all(root.join(".icstudio")).unwrap();

        std::fs::write(ViewLinks::file_path(&root), "not json").unwrap();
        let error = ViewLinks::load(&root).unwrap_err();
        assert!(matches!(error, ViewLinksError::Invalid(_)), "{error}");
        assert!(
            error.to_string().contains("invalid view-links JSON"),
            "{error}"
        );

        std::fs::write(
            ViewLinks::file_path(&root),
            "{\"schemaVersion\":9,\"links\":[]}",
        )
        .unwrap();
        let error = ViewLinks::load(&root).unwrap_err();
        assert!(error.to_string().contains("schema version 9"), "{error}");

        // Duplicate links for one view are rejected.
        std::fs::write(
            ViewLinks::file_path(&root),
            "{\"schemaVersion\":1,\"links\":[\
             {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"schematic\",\"name\":\"a\"},\
             {\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"layout\",\"name\":\"b\"}]}",
        )
        .unwrap();
        let error = ViewLinks::load(&root).unwrap_err();
        assert!(error.to_string().contains("duplicate view link"), "{error}");

        // Unknown link kinds are rejected.
        assert!(ViewLinks::from_json(
            "{\"schemaVersion\":1,\"links\":[{\"library\":\"analog\",\"cell\":\"inv\",\"view\":\"schematic\",\"kind\":\"bogus\",\"name\":\"a\"}]}"
        )
        .is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Links built directly (no snapshot needed for fix-up tests):
    /// `analog/inv/{schematic,symbol}`, `analog/amp/layout`,
    /// `digital/nand/schematic`.
    fn fixup_links() -> ViewLinks {
        let mut links = ViewLinks::new();
        links.links.insert(
            ("analog".into(), "inv".into(), "schematic".into()),
            schematic_link("inv_sch"),
        );
        links.links.insert(
            ("analog".into(), "inv".into(), "symbol".into()),
            ViewLink {
                kind: LinkKind::Symbol,
                name: "inv_sym".into(),
            },
        );
        links.links.insert(
            ("analog".into(), "amp".into(), "layout".into()),
            ViewLink {
                kind: LinkKind::Layout,
                name: "amp_layout".into(),
            },
        );
        links.links.insert(
            ("digital".into(), "nand".into(), "schematic".into()),
            schematic_link("nand_sch"),
        );
        links
    }

    #[test]
    fn rename_fixups_rekey_and_count() {
        let mut links = fixup_links();
        assert_eq!(links.rename_library("analog", "analog2").unwrap(), 3);
        assert_eq!(
            links
                .get("analog2", "inv", "schematic")
                .map(|link| link.name.as_str()),
            Some("inv_sch")
        );
        assert_eq!(links.get("analog", "inv", "schematic"), None);
        assert_eq!(
            links
                .get("digital", "nand", "schematic")
                .map(|link| link.name.as_str()),
            Some("nand_sch")
        );
        assert_eq!(links.len(), 4);
        // Re-running a rename with no source entries converges.
        assert_eq!(links.rename_library("analog", "analog2").unwrap(), 0);

        assert_eq!(links.rename_cell("analog2", "inv", "inverter").unwrap(), 2);
        assert_eq!(
            links
                .get("analog2", "inverter", "symbol")
                .map(|link| link.name.as_str()),
            Some("inv_sym")
        );
        assert_eq!(links.get("analog2", "inv", "symbol"), None);
        assert_eq!(links.rename_cell("analog2", "inv", "inverter").unwrap(), 0);
        assert_eq!(links.len(), 4);
    }

    #[test]
    fn drop_fixups_remove_scopes_and_converge() {
        let mut links = fixup_links();
        assert_eq!(links.drop_cell("analog", "inv").unwrap(), 2);
        assert_eq!(links.len(), 2);
        assert_eq!(links.get("analog", "inv", "schematic"), None);
        assert_eq!(links.drop_cell("analog", "inv").unwrap(), 0);

        assert_eq!(links.drop_library("analog").unwrap(), 1);
        assert_eq!(links.len(), 1);
        assert_eq!(links.drop_library("analog").unwrap(), 0);
        assert_eq!(links.drop_library("digital").unwrap(), 1);
        assert!(links.is_empty());
    }

    #[test]
    fn copy_fixups_duplicate_same_artifacts_and_are_idempotent() {
        let mut links = fixup_links();

        // Library copy points at the same stored artifacts.
        assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 3);
        assert_eq!(
            links.get("analog_copy", "inv", "schematic"),
            links.get("analog", "inv", "schematic")
        );
        assert_eq!(
            links.get("analog_copy", "amp", "layout"),
            links.get("analog", "amp", "layout")
        );
        assert_eq!(links.len(), 7);
        // Crash re-run: identical destinations are skipped.
        assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 0);
        assert_eq!(links.len(), 7);
        // Copying onto itself also inserts nothing.
        assert_eq!(links.copy_library("analog", "analog").unwrap(), 0);
        assert_eq!(links.len(), 7);

        // Cell copy across libraries.
        assert_eq!(
            links
                .copy_cell("analog", "inv", "digital", "inv_copy")
                .unwrap(),
            2
        );
        assert_eq!(
            links.get("digital", "inv_copy", "symbol"),
            links.get("analog", "inv", "symbol")
        );
        assert_eq!(
            links
                .copy_cell("analog", "inv", "digital", "inv_copy")
                .unwrap(),
            0
        );
        assert_eq!(
            links.copy_cell("analog", "inv", "analog", "inv").unwrap(),
            0
        );
        assert_eq!(links.len(), 9);
    }

    #[test]
    fn copy_fixup_converges_from_a_partial_copy() {
        let mut links = fixup_links();
        // One destination entry already copied (identical) before a crash.
        links.links.insert(
            ("analog_copy".into(), "inv".into(), "schematic".into()),
            schematic_link("inv_sch"),
        );
        assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 2);
        assert_eq!(links.len(), 7);
        assert_eq!(links.copy_library("analog", "analog_copy").unwrap(), 0);
    }

    #[test]
    fn fixup_collisions_abort_before_mutation() {
        // rename_library onto a library that already has links.
        let mut links = fixup_links();
        let before = links.clone();
        let error = links.rename_library("analog", "digital").unwrap_err();
        assert!(
            matches!(error, ViewLinksError::DestinationExists(_)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "view link destination library 'digital' already exists"
        );
        assert_eq!(links, before);

        // rename_library to itself (with source links present).
        let error = links.rename_library("analog", "analog").unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination library 'analog' already exists"
        );
        assert_eq!(links, before);

        // rename_cell onto an existing cell.
        let error = links.rename_cell("analog", "inv", "amp").unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination cell 'analog/amp' already exists"
        );
        assert_eq!(links, before);

        // rename_cell to itself.
        let error = links.rename_cell("analog", "inv", "inv").unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination cell 'analog/inv' already exists"
        );
        assert_eq!(links, before);

        // copy_library where a destination view holds a different link:
        // nothing at all is inserted, not even the non-colliding entries.
        let mut links = fixup_links();
        links.links.insert(
            ("analog_copy".into(), "amp".into(), "layout".into()),
            ViewLink {
                kind: LinkKind::Layout,
                name: "other_layout".into(),
            },
        );
        let before = links.clone();
        let error = links.copy_library("analog", "analog_copy").unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination 'analog_copy/amp/layout' already exists"
        );
        assert_eq!(links, before);

        // copy_cell with a differing destination link likewise aborts.
        links.links.insert(
            ("digital".into(), "inv_copy".into(), "symbol".into()),
            schematic_link("other_sch"),
        );
        let before = links.clone();
        let error = links
            .copy_cell("analog", "inv", "digital", "inv_copy")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination 'digital/inv_copy/symbol' already exists"
        );
        assert_eq!(links, before);
    }

    #[test]
    fn fixups_reject_invalid_names_without_mutation() {
        let mut links = fixup_links();
        let before = links.clone();
        assert!(links.rename_library("analog", "bad/name").is_err());
        assert!(links.rename_library("bad/name", "other").is_err());
        assert!(links.rename_cell("analog", "inv", "a b").is_err());
        assert!(links.drop_library("").is_err());
        assert!(links.drop_cell("analog", "../escape").is_err());
        assert!(links.copy_library("analog", "").is_err());
        assert!(links.copy_cell("analog", "inv", "digital", "a/b").is_err());
        assert_eq!(links, before);
    }

    #[test]
    fn rename_view_fixup_rekeys_counts_and_converges() {
        let mut links = fixup_links();
        assert_eq!(
            links
                .rename_view("analog", "inv", "schematic", "sch")
                .unwrap(),
            1
        );
        assert_eq!(
            links
                .get("analog", "inv", "sch")
                .map(|link| link.name.as_str()),
            Some("inv_sch")
        );
        assert_eq!(links.get("analog", "inv", "schematic"), None);
        // Sibling views and other cells are untouched.
        assert_eq!(
            links
                .get("analog", "inv", "symbol")
                .map(|link| link.name.as_str()),
            Some("inv_sym")
        );
        assert_eq!(links.len(), 4);
        // Re-running with no source entries converges.
        assert_eq!(
            links
                .rename_view("analog", "inv", "schematic", "sch")
                .unwrap(),
            0
        );
        // An absent source view is also Ok(0).
        assert_eq!(
            links.rename_view("analog", "inv", "nope", "other").unwrap(),
            0
        );
        assert_eq!(links.len(), 4);
    }

    #[test]
    fn drop_view_fixup_removes_one_and_converges() {
        let mut links = fixup_links();
        assert_eq!(links.drop_view("analog", "inv", "symbol").unwrap(), 1);
        assert_eq!(links.get("analog", "inv", "symbol"), None);
        assert_eq!(
            links
                .get("analog", "inv", "schematic")
                .map(|link| link.name.as_str()),
            Some("inv_sch")
        );
        assert_eq!(links.len(), 3);
        // Re-runs and absent sources drop 0.
        assert_eq!(links.drop_view("analog", "inv", "symbol").unwrap(), 0);
        assert_eq!(links.drop_view("analog", "inv", "nope").unwrap(), 0);
        assert_eq!(links.drop_view("nope", "inv", "schematic").unwrap(), 0);
        assert_eq!(links.len(), 3);
    }

    #[test]
    fn copy_view_fixup_duplicates_same_artifact_and_is_idempotent() {
        let mut links = fixup_links();

        // Copy across libraries/cells under a new view name.
        assert_eq!(
            links
                .copy_view(
                    "analog",
                    "inv",
                    "schematic",
                    "digital",
                    "nand",
                    "schematic_copy",
                )
                .unwrap(),
            1
        );
        assert_eq!(
            links.get("digital", "nand", "schematic_copy"),
            links.get("analog", "inv", "schematic")
        );
        assert_eq!(links.len(), 5);
        // Crash re-run: identical destination is skipped.
        assert_eq!(
            links
                .copy_view(
                    "analog",
                    "inv",
                    "schematic",
                    "digital",
                    "nand",
                    "schematic_copy",
                )
                .unwrap(),
            0
        );
        assert_eq!(links.len(), 5);
        // Copying a view onto itself inserts nothing.
        assert_eq!(
            links
                .copy_view("analog", "inv", "schematic", "analog", "inv", "schematic")
                .unwrap(),
            0
        );
        assert_eq!(links.len(), 5);
        // No source link is a no-op.
        assert_eq!(
            links
                .copy_view("analog", "inv", "nope", "digital", "nand", "layout_copy")
                .unwrap(),
            0
        );
        assert_eq!(links.len(), 5);
    }

    #[test]
    fn view_fixup_collisions_abort_before_mutation() {
        // rename_view onto a view that already has a link.
        let mut links = fixup_links();
        let before = links.clone();
        let error = links
            .rename_view("analog", "inv", "schematic", "symbol")
            .unwrap_err();
        assert!(
            matches!(error, ViewLinksError::DestinationExists(_)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "view link destination view 'analog/inv/symbol' already exists"
        );
        assert_eq!(links, before);

        // rename_view to itself (with a source link present).
        let error = links
            .rename_view("analog", "inv", "schematic", "schematic")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "view link destination view 'analog/inv/schematic' already exists"
        );
        assert_eq!(links, before);

        // copy_view where the destination holds a different link:
        // nothing is inserted and the map is unchanged.
        links.links.insert(
            ("digital".into(), "nand".into(), "layout_copy".into()),
            ViewLink {
                kind: LinkKind::Layout,
                name: "other_layout".into(),
            },
        );
        let before = links.clone();
        let error = links
            .copy_view(
                "analog",
                "inv",
                "schematic",
                "digital",
                "nand",
                "layout_copy",
            )
            .unwrap_err();
        assert!(
            matches!(error, ViewLinksError::DestinationExists(_)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "view link destination 'digital/nand/layout_copy' already exists"
        );
        assert_eq!(links, before);
    }

    #[test]
    fn view_fixups_reject_invalid_names_without_mutation() {
        let mut links = fixup_links();
        let before = links.clone();
        assert!(
            links
                .rename_view("analog", "inv", "schematic", "bad/name")
                .is_err()
        );
        assert!(links.rename_view("analog", "inv", "", "sch").is_err());
        assert!(
            links
                .rename_view("bad/name", "inv", "schematic", "sch")
                .is_err()
        );
        assert!(links.drop_view("analog", "a b", "schematic").is_err());
        assert!(links.drop_view("analog", "inv", "../escape").is_err());
        assert!(
            links
                .copy_view("analog", "inv", "schematic", "digital", "nand", "")
                .is_err()
        );
        assert!(
            links
                .copy_view("analog", "inv", "schematic", "digital", "a/b", "x")
                .is_err()
        );
        assert!(
            links
                .copy_view("", "inv", "schematic", "digital", "nand", "x")
                .is_err()
        );
        assert_eq!(links, before);
    }
}
