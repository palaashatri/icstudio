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

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::store::{ProjectStore, replace_atomic};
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
    pub fn save(root: &Path, links: &Self) -> Result<(), ViewLinksError> {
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

    /// Instance form of [`ViewLinks::save`]: `links.save_to(root)`.
    pub fn save_to(&self, root: &Path) -> Result<(), ViewLinksError> {
        Self::save(root, self)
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
}
