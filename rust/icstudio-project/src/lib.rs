//! ICStudio authoritative project model + deterministic native format (`.icst`).
//!
//! Rust port of `dev.icstudio.project` (+ `dev.icstudio.core` `ObjectId`/`Revision`)
//! per ADR-0002, conformance-first against the same `schemas/project-v1.txt`
//! contract and the `oracle` fixture corpus. No `unsafe`.
//! `ProjectCodec` is pure `String <-> Project`; `ProjectStore` reads/writes the
//! durable `.icstudio/project.icst` snapshot; the write-ahead **journal** lives
//! in `icstudio-command::Journal` (mirroring the Java module split).

use std::collections::BTreeMap;

mod codec;
mod ids;
mod names;

pub use codec::ProjectCodec;
pub use ids::{PROJECT_FORMAT_VERSION, ProjectIds};
pub use names::{ProjectNames, ProjectNamesError};

mod branch;
pub use branch::{BRANCHES_DIRECTORY, ProjectBranch, ProjectBranchError, validate_branch_name};
mod diff;
pub use diff::ProjectDiff;
mod review;
pub use review::{REVIEWS_DIRECTORY, ReviewManifest, ReviewPackage, ReviewPackageError};

pub mod gds;
pub mod layout;
pub mod lefdef;
pub mod oasis;
pub mod router;
pub mod tapeout;
pub use layout::{
    Geometry, Instance, Layout, LayoutCell, LayoutError, LayoutShape, Rect, Transform, read_gds,
    write_gds,
};
pub use lefdef::{
    DEFAULT_DBU_PER_MICRON, DEFAULT_ROUTE_WIDTH_DBU, DefComponent, DefConnection, DefDesign,
    DefError, DefNet, DefRoutePoint, LefDefError, LefError, LefLayer, LefLayerType, LefLibrary,
    LefMacro, LefObsRect, LefVia, LefViaRect, Technology, TechnologyLayer, layout_dbu_per_micron,
    parse_def, parse_lef, write_def, write_lef,
};
pub use oasis::{read_oasis, write_oasis};
pub use router::{
    PreferredDirection, RouteBatchResult, RouteResult, RouterError, RouterOptions, RoutingLayer,
    UnroutedNet, ViaSpec, route_net, route_nets,
};

mod layout_store;
pub use layout_store::{
    GDS_EXTENSION, LAYOUTS_DIRECTORY, LayoutStore, LayoutStoreError, TECHNOLOGY_EXTENSION,
};

mod tech_store;
pub use tech_store::{
    LEF_EXTENSION, TECHNOLOGIES_DIRECTORY, TechnologyStore, TechnologyStoreError,
};

mod experiment_store;
pub use experiment_store::{
    EXPERIMENT_EXTENSION, EXPERIMENT_HISTORY_FILE, EXPERIMENT_MODEL_PACKAGES,
    EXPERIMENT_SETUP_KINDS, EXPERIMENTS_DIRECTORY, ExperimentHistoryRecord,
    ExperimentHistoryVariation, ExperimentStore, ExperimentStoreError, MAX_EXPERIMENT_SETUP_BYTES,
    StoredExperiment, experiment_array_value, experiment_bool_value, experiment_canonical_json,
    experiment_history_corners_descriptor, experiment_history_input_hash,
    experiment_history_montecarlo_descriptor, experiment_history_number,
    experiment_history_optimize_descriptor, experiment_history_sensitivity_descriptor,
    experiment_history_variations_json, experiment_history_yield_descriptor,
    experiment_integer_value, experiment_number_value, experiment_optional_bool,
    experiment_ordered_json, experiment_required, experiment_spec_array, experiment_spec_integer,
    experiment_spec_number, experiment_spec_string, experiment_string_value,
    experiment_validate_spec,
};

mod view_links;
pub use view_links::{
    LinkKind, VIEW_LINKS_FILE, VIEW_LINKS_SCHEMA_VERSION, VIEW_LINKS_TEMP_FILE, ViewLink,
    ViewLinkEntry, ViewLinkError, ViewLinkKey, ViewLinks, ViewLinksError,
};

mod store;
pub use store::{
    ProjectStore, ProjectStoreError, SNAPSHOT_FILE, SNAPSHOT_TEMP_FILE, STATE_DIRECTORY,
};

/// Magic header of the `.icst` format (`ProjectCodec.FORMAT_MAGIC`).
pub const FORMAT_MAGIC: &str = "ICSTUDIO_PROJECT";
/// Format version (`Project.FORMAT_VERSION`).
pub const FORMAT_VERSION: u32 = PROJECT_FORMAT_VERSION;

/// Stable unsigned 128-bit identity (`dev.icstudio.core.ObjectId`).
///
/// `high`/`low` are two unsigned 64-bit words; hex form is lowercase 32 chars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct ObjectId {
    pub high: u64,
    pub low: u64,
}

impl ObjectId {
    pub const ZERO: ObjectId = ObjectId { high: 0, low: 0 };

    pub const fn new(high: u64, low: u64) -> Self {
        Self { high, low }
    }

    /// `ObjectId.parseHex`: exactly 32 hex chars, case-insensitive.
    pub fn parse_hex(value: &str) -> Result<Self, ObjectIdError> {
        if value.len() != 32 {
            return Err(ObjectIdError::Length);
        }
        if !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ObjectIdError::NonHex);
        }
        let high = u64::from_str_radix(&value[0..16], 16).map_err(|_| ObjectIdError::NonHex)?;
        let low = u64::from_str_radix(&value[16..32], 16).map_err(|_| ObjectIdError::NonHex)?;
        Ok(Self { high, low })
    }

    /// `ObjectId.toHex`: lowercase 32 hex chars.
    pub fn to_hex(self) -> String {
        format!("{:016x}{:016x}", self.high, self.low)
    }
}

/// `ObjectId` parsing error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectIdError {
    Length,
    NonHex,
}

impl std::fmt::Display for ObjectIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ObjectIdError::Length => {
                write!(f, "ObjectId must contain exactly 32 hexadecimal characters")
            }
            ObjectIdError::NonHex => write!(f, "ObjectId contains non-hexadecimal characters"),
        }
    }
}

impl std::error::Error for ObjectIdError {}

/// Unsigned 64-bit project revision (`dev.icstudio.core.Revision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Revision(pub u64);

impl Revision {
    pub const ZERO: Revision = Revision(0);

    /// `Revision.parseUnsigned`.
    pub fn parse_unsigned(value: &str) -> Result<Self, RevisionError> {
        if value.is_empty() {
            return Err(RevisionError::Blank);
        }
        value
            .parse::<u64>()
            .map(Revision)
            .map_err(|_| RevisionError::NotUnsigned64)
    }

    /// `Revision.toUnsignedString`.
    pub fn to_unsigned_string(self) -> String {
        self.0.to_string()
    }

    /// `Revision.next` with overflow check.
    pub fn next(self) -> Result<Self, RevisionError> {
        self.0
            .checked_add(1)
            .map(Revision)
            .ok_or(RevisionError::Overflow)
    }
}

/// `Revision` parsing/increment error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionError {
    Blank,
    NotUnsigned64,
    Overflow,
}

impl std::fmt::Display for RevisionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RevisionError::Blank => write!(f, "Revision must not be blank"),
            RevisionError::NotUnsigned64 => {
                write!(f, "Revision must be an unsigned 64-bit integer")
            }
            RevisionError::Overflow => write!(f, "project revision overflow"),
        }
    }
}

impl std::error::Error for RevisionError {}

/// `dev.icstudio.project.View`: identity + kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub id: ObjectId,
    pub name: String,
    pub kind: String,
}

/// `dev.icstudio.project.Cell`: identity + deterministically ordered views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub id: ObjectId,
    pub name: String,
    pub views: BTreeMap<String, View>,
}

/// `dev.icstudio.project.Library`: identity + deterministically ordered cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    pub id: ObjectId,
    pub name: String,
    pub cells: BTreeMap<String, Cell>,
}

/// Immutable authoritative project hierarchy (`dev.icstudio.project.Project`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ObjectId,
    pub name: String,
    pub revision: Revision,
    pub libraries: BTreeMap<String, Library>,
}

/// Counts exposed by `ProjectSnapshot.hierarchyCounts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HierarchyCounts {
    pub libraries: usize,
    pub cells: usize,
    pub views: usize,
}

/// Immutable, revision-addressed project state (`dev.icstudio.project.ProjectSnapshot`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSnapshot {
    pub schema_version: u32,
    pub project_id: ObjectId,
    pub name: String,
    pub revision: Revision,
    pub libraries: BTreeMap<String, Library>,
}

/// Error type for project model + codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError(pub String);

impl ProjectError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        ProjectError(message.into())
    }
}

impl std::fmt::Display for ProjectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProjectError {}

impl From<ProjectNamesError> for ProjectError {
    fn from(e: ProjectNamesError) -> Self {
        ProjectError::new(e.to_string())
    }
}

impl From<ObjectIdError> for ProjectError {
    fn from(e: ObjectIdError) -> Self {
        ProjectError::new(e.to_string())
    }
}

impl From<RevisionError> for ProjectError {
    fn from(e: RevisionError) -> Self {
        ProjectError::new(e.to_string())
    }
}

impl View {
    /// `new View` with `ProjectNames` validation.
    pub fn new(
        id: ObjectId,
        name: impl Into<String>,
        kind: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let name = ProjectNames::component("view", name.into())?;
        let kind = ProjectNames::component("view kind", kind.into())?;
        Ok(View { id, name, kind })
    }
}

impl Cell {
    /// `new Cell`; empty views; `ProjectNames` validation.
    pub fn new(id: ObjectId, name: impl Into<String>) -> Result<Self, ProjectError> {
        let name = ProjectNames::component("cell", name.into())?;
        Ok(Cell {
            id,
            name,
            views: BTreeMap::new(),
        })
    }

    /// `Cell.withView`: deterministic id `ProjectIds.derive(cell.id, "view/<name>/<kind>")`.
    pub fn with_view(
        &self,
        view_name: impl Into<String>,
        kind: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let view_name = ProjectNames::component("view", view_name.into())?;
        let kind = ProjectNames::component("view kind", kind.into())?;
        if self.views.contains_key(&view_name) {
            return Err(ProjectError::new(format!(
                "view '{}/{view_name}' already exists",
                self.name
            )));
        }
        let id = ProjectIds::derive(self.id, &format!("view/{view_name}/{kind}"));
        let mut next = self.clone();
        next.views.insert(
            view_name.clone(),
            View {
                id,
                name: view_name,
                kind,
            },
        );
        Ok(next)
    }
}

impl Library {
    /// `new Library`; empty cells; `ProjectNames` validation.
    pub fn new(id: ObjectId, name: impl Into<String>) -> Result<Self, ProjectError> {
        let name = ProjectNames::component("library", name.into())?;
        Ok(Library {
            id,
            name,
            cells: BTreeMap::new(),
        })
    }

    /// `Library.withCell`: deterministic id `ProjectIds.derive(library.id, "cell/<name>")`.
    pub fn with_cell(&self, cell_name: impl Into<String>) -> Result<Self, ProjectError> {
        let cell_name = ProjectNames::component("cell", cell_name.into())?;
        if self.cells.contains_key(&cell_name) {
            return Err(ProjectError::new(format!(
                "cell '{}/{cell_name}' already exists",
                self.name
            )));
        }
        let id = ProjectIds::derive(self.id, &format!("cell/{cell_name}"));
        let mut next = self.clone();
        next.cells.insert(
            cell_name.clone(),
            Cell {
                id,
                name: cell_name,
                views: BTreeMap::new(),
            },
        );
        Ok(next)
    }

    /// `Library.withView`.
    pub fn with_view(
        &self,
        cell_name: &str,
        view_name: impl Into<String>,
        kind: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let view_name = ProjectNames::component("view", view_name.into())?;
        let kind = ProjectNames::component("view kind", kind.into())?;
        let cell = self.cells.get(cell_name).ok_or_else(|| {
            ProjectError::new(format!("cell '{}/{cell_name}' does not exist", self.name))
        })?;
        let mut next = self.clone();
        let cell = cell.with_view(view_name, kind)?;
        next.cells.insert(cell_name.to_string(), cell);
        Ok(next)
    }
}

impl Project {
    /// `Project.FORMAT_VERSION`.
    pub const FORMAT_VERSION: u32 = PROJECT_FORMAT_VERSION;

    /// `Project.restore`. Validates names; checks map key == name; sorts.
    pub fn restore(
        id: ObjectId,
        name: impl Into<String>,
        revision: Revision,
        libraries: BTreeMap<String, Library>,
    ) -> Result<Self, ProjectError> {
        let name = ProjectNames::component("project", name.into())?;
        let mut sorted = BTreeMap::new();
        for (key, value) in libraries {
            if key != value.name {
                return Err(ProjectError::new("library map key must equal library name"));
            }
            sorted.insert(key, value);
        }
        Ok(Project {
            id,
            name,
            revision,
            libraries: sorted,
        })
    }

    /// `Project.withRevision`.
    pub fn with_revision(&self, next_revision: Revision) -> Self {
        Project {
            revision: next_revision,
            ..self.clone()
        }
    }

    /// `Project.withLibraryAdded`: deterministic id `ProjectIds.derive(id, "library/<name>")`.
    pub fn with_library_added(
        &self,
        library_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.into())?;
        if self.libraries.contains_key(&library_name) {
            return Err(ProjectError::new(format!(
                "library '{library_name}' already exists"
            )));
        }
        let id = ProjectIds::derive(self.id, &format!("library/{library_name}"));
        let mut next = self.clone();
        next.libraries.insert(
            library_name.clone(),
            Library {
                id,
                name: library_name,
                cells: BTreeMap::new(),
            },
        );
        Ok(next)
    }

    /// `Project.withCellAdded`.
    pub fn with_cell_added(
        &self,
        library_name: &str,
        cell_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let library_name_checked = ProjectNames::component("library", library_name.to_string())?;
        let cell_name = ProjectNames::component("cell", cell_name.into())?;
        let library = self
            .libraries
            .get(library_name_checked.as_str())
            .ok_or_else(|| {
                ProjectError::new(format!("library '{library_name_checked}' does not exist"))
            })?;
        let mut next = self.clone();
        let library = library.with_cell(cell_name)?;
        next.libraries.insert(library_name_checked.clone(), library);
        Ok(next)
    }

    /// `Project.withViewAdded`.
    pub fn with_view_added(
        &self,
        library_name: &str,
        cell_name: &str,
        view_name: impl Into<String>,
        kind: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let library_name_checked = ProjectNames::component("library", library_name.to_string())?;
        let cell_name_checked = ProjectNames::component("cell", cell_name.to_string())?;
        let view_name = ProjectNames::component("view", view_name.into())?;
        let kind = ProjectNames::component("view kind", kind.into())?;
        let library = self
            .libraries
            .get(library_name_checked.as_str())
            .ok_or_else(|| {
                ProjectError::new(format!("library '{library_name_checked}' does not exist"))
            })?;
        let mut next = self.clone();
        let library = library.with_view(cell_name_checked.as_str(), view_name, kind)?;
        next.libraries.insert(library_name_checked.clone(), library);
        Ok(next)
    }

    /// `Project.snapshot`.
    pub fn snapshot(&self) -> ProjectSnapshot {
        ProjectSnapshot {
            schema_version: Self::FORMAT_VERSION,
            project_id: self.id,
            name: self.name.clone(),
            revision: self.revision,
            libraries: self.libraries.clone(),
        }
    }
}

impl ProjectSnapshot {
    /// Construct, validating schema version (`ProjectSnapshot` compact constructor).
    pub fn new(
        schema_version: u32,
        project_id: ObjectId,
        name: String,
        revision: Revision,
        libraries: BTreeMap<String, Library>,
    ) -> Result<Self, ProjectError> {
        if schema_version != PROJECT_FORMAT_VERSION {
            return Err(ProjectError::new(format!(
                "unsupported project schema version {schema_version}"
            )));
        }
        let name = ProjectNames::component("project", name)?;
        Ok(ProjectSnapshot {
            schema_version,
            project_id,
            name,
            revision,
            libraries,
        })
    }

    /// `ProjectSnapshot.hierarchyCounts`.
    pub fn hierarchy_counts(&self) -> HierarchyCounts {
        let mut counts = HierarchyCounts {
            libraries: self.libraries.len(),
            ..HierarchyCounts::default()
        };
        for library in self.libraries.values() {
            counts.cells += library.cells.len();
            for cell in library.cells.values() {
                counts.views += cell.views.len();
            }
        }
        counts
    }

    /// `ProjectSnapshot.summaryJson`. Stable key order; project id lowercase 32-hex.
    pub fn summary_json(&self) -> String {
        let c = self.hierarchy_counts();
        format!(
            "{{\"schemaVersion\":{},\"projectId\":\"{}\",\"name\":\"{}\",\"revision\":{},\"libraries\":{},\"cells\":{},\"views\":{}}}",
            self.schema_version,
            self.project_id.to_hex(),
            escape_json(&self.name),
            self.revision.to_unsigned_string(),
            c.libraries,
            c.cells,
            c.views,
        )
    }

    /// Human-readable status line for the workbench status bar.
    pub fn status_line(&self) -> String {
        let c = self.hierarchy_counts();
        format!(
            "{} \u{00b7} rev {} \u{00b7} {} libraries \u{00b7} {} cells \u{00b7} {} views",
            self.name,
            self.revision.to_unsigned_string(),
            c.libraries,
            c.cells,
            c.views
        )
    }
}

/// Stable 64-bit FNV-1a digest of `bytes`, as 16 lowercase hex characters.
///
/// FNV-1a is documented and platform independent (unlike `DefaultHasher`), so
/// the digest is reproducible across runs, machines, and toolchains. It is used
/// for persisted layout history digests and review-package content hashes.
pub fn content_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// `ProjectSnapshot.escapeJson`.
pub(crate) fn escape_json(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            c if is_iso_control(c) => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output
}

/// `Character.isISOControl`: C0 0x00-0x1F + C1 0x7F-0x9F.
fn is_iso_control(c: char) -> bool {
    let n = c as u32;
    n < 0x20 || (0x7f..=0x9f).contains(&n)
}
