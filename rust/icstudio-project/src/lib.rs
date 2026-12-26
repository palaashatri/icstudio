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
    GDS_DEFAULT_USER_UNIT_METERS, Geometry, Instance, Layout, LayoutCell, LayoutError, LayoutLabel,
    LayoutShape, Rect, Transform, read_gds, write_gds, write_gds_with_units,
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

mod library_technology;
pub use library_technology::{
    EffectiveTechnologyError, LIBRARY_TECHNOLOGY_FILE, LIBRARY_TECHNOLOGY_SCHEMA_VERSION,
    LIBRARY_TECHNOLOGY_TEMP_FILE, LibraryTechnologies, LibraryTechnologiesError,
    LibraryTechnologyEntry, LibraryTechnologyError, LibraryTechnologyKey,
    effective_technology_for_layout,
};

mod store;
pub use store::{
    ProjectStore, ProjectStoreError, SNAPSHOT_FILE, SNAPSHOT_TEMP_FILE, STATE_DIRECTORY,
    replace_atomic,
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

    /// Removes the view `view_name` from the cell `cell_name` in the
    /// library `library_name`.
    ///
    /// Views are leaves, so unlike cells and libraries there is no
    /// cascade concept: removing an existing view is always allowed and
    /// simply drops it from its cell (an emptied cell remains). View-link
    /// entries for the removed view are the caller's concern
    /// (`ViewLinks::drop_view`); the model does not refuse because a link
    /// exists. An unknown library is `library '<name>' does not exist`, an
    /// unknown cell is `cell '<library>/<cell>' does not exist`, and an
    /// unknown view is `view '<library>/<cell>/<view>' does not exist`.
    pub fn with_view_removed(
        &self,
        library_name: &str,
        cell_name: &str,
        view_name: &str,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.to_string())?;
        let cell_name = ProjectNames::component("cell", cell_name.to_string())?;
        let view_name = ProjectNames::component("view", view_name.to_string())?;
        let library = self
            .libraries
            .get(&library_name)
            .ok_or_else(|| ProjectError::new(format!("library '{library_name}' does not exist")))?;
        let cell = library.cells.get(&cell_name).ok_or_else(|| {
            ProjectError::new(format!("cell '{library_name}/{cell_name}' does not exist"))
        })?;
        if !cell.views.contains_key(&view_name) {
            return Err(ProjectError::new(format!(
                "view '{library_name}/{cell_name}/{view_name}' does not exist"
            )));
        }
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&library_name)
            && let Some(cell) = library.cells.get_mut(&cell_name)
        {
            cell.views.remove(&view_name);
        }
        Ok(next)
    }

    /// Renames the view `old_name` in `library_name`/`cell_name` to
    /// `new_name`, keeping its identity and kind.
    ///
    /// The view keeps its [`ObjectId`] and `kind` (see
    /// [`Project::with_library_renamed`] for why id and name can diverge
    /// after a rename). Renaming only the name is deliberate: renaming a
    /// view's *kind* is a non-goal, because kind participates in the
    /// derived id (`view/<view>/<kind>`), so a kind change would
    /// effectively create a new view rather than rename the existing one.
    /// An unknown library is `library '<name>' does not exist`, an unknown
    /// cell is `cell '<library>/<cell>' does not exist`, an unknown view
    /// is `view '<library>/<old>' does not exist`, and a `new_name`
    /// already in the cell (including renaming to itself) is
    /// `view '<library>/<cell>/<new>' already exists`.
    pub fn with_view_renamed(
        &self,
        library_name: &str,
        cell_name: &str,
        old_name: &str,
        new_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.to_string())?;
        let cell_name = ProjectNames::component("cell", cell_name.to_string())?;
        let old_name = ProjectNames::component("view", old_name.to_string())?;
        let new_name = ProjectNames::component("view", new_name.into())?;
        let library = self
            .libraries
            .get(&library_name)
            .ok_or_else(|| ProjectError::new(format!("library '{library_name}' does not exist")))?;
        let cell = library.cells.get(&cell_name).ok_or_else(|| {
            ProjectError::new(format!("cell '{library_name}/{cell_name}' does not exist"))
        })?;
        if !cell.views.contains_key(&old_name) {
            return Err(ProjectError::new(format!(
                "view '{library_name}/{cell_name}/{old_name}' does not exist"
            )));
        }
        if cell.views.contains_key(&new_name) {
            return Err(ProjectError::new(format!(
                "view '{library_name}/{cell_name}/{new_name}' already exists"
            )));
        }
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&library_name)
            && let Some(cell) = library.cells.get_mut(&cell_name)
            && let Some(mut view) = cell.views.remove(&old_name)
        {
            view.name = new_name.clone();
            cell.views.insert(new_name, view);
        }
        Ok(next)
    }

    /// Copies the view `source_view_name` of the cell
    /// `source_cell_name` in `source_library_name` to `dest_view_name` in
    /// the cell `dest_cell_name` of `dest_library_name`, re-deriving the
    /// view id and preserving its kind.
    ///
    /// The copied view id is derived from the destination cell id as
    /// `view/<dest_view>/<kind>` (the same derivation as
    /// [`Project::with_view_added`]), with the source view's kind copied
    /// unchanged. The destination may be the source cell (under a new
    /// view name) or another library/cell. The copy is independent:
    /// later edits to either view do not affect the other. An unknown
    /// source library/cell/view or destination library/cell is named
    /// like the rename operations; an existing destination view
    /// (including copying onto itself) is
    /// `view '<dest_library>/<dest_cell>/<dest_view>' already exists`.
    pub fn with_view_copied(
        &self,
        source_library_name: &str,
        source_cell_name: &str,
        source_view_name: &str,
        dest_library_name: &str,
        dest_cell_name: &str,
        dest_view_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let source_library_name =
            ProjectNames::component("library", source_library_name.to_string())?;
        let source_cell_name = ProjectNames::component("cell", source_cell_name.to_string())?;
        let source_view_name = ProjectNames::component("view", source_view_name.to_string())?;
        let dest_library_name = ProjectNames::component("library", dest_library_name.to_string())?;
        let dest_cell_name = ProjectNames::component("cell", dest_cell_name.to_string())?;
        let dest_view_name = ProjectNames::component("view", dest_view_name.into())?;
        let source_library = self.libraries.get(&source_library_name).ok_or_else(|| {
            ProjectError::new(format!("library '{source_library_name}' does not exist"))
        })?;
        let source_cell = source_library.cells.get(&source_cell_name).ok_or_else(|| {
            ProjectError::new(format!(
                "cell '{source_library_name}/{source_cell_name}' does not exist"
            ))
        })?;
        let source_view = source_cell.views.get(&source_view_name).ok_or_else(|| {
            ProjectError::new(format!(
                "view '{source_library_name}/{source_cell_name}/{source_view_name}' does not exist"
            ))
        })?;
        let dest_library = self.libraries.get(&dest_library_name).ok_or_else(|| {
            ProjectError::new(format!("library '{dest_library_name}' does not exist"))
        })?;
        let dest_cell = dest_library.cells.get(&dest_cell_name).ok_or_else(|| {
            ProjectError::new(format!(
                "cell '{dest_library_name}/{dest_cell_name}' does not exist"
            ))
        })?;
        if dest_cell.views.contains_key(&dest_view_name) {
            return Err(ProjectError::new(format!(
                "view '{dest_library_name}/{dest_cell_name}/{dest_view_name}' already exists"
            )));
        }
        let view_id = ProjectIds::derive(
            dest_cell.id,
            &format!("view/{dest_view_name}/{}", source_view.kind),
        );
        let copied = View {
            id: view_id,
            name: dest_view_name.clone(),
            kind: source_view.kind.clone(),
        };
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&dest_library_name)
            && let Some(cell) = library.cells.get_mut(&dest_cell_name)
        {
            cell.views.insert(dest_view_name, copied);
        }
        Ok(next)
    }

    /// Removes the library `library_name`, returning the new project.
    ///
    /// An unknown library is `library '<name>' does not exist`. A library
    /// with cells requires `cascade`; without it the error is
    /// `cannot delete library '<name>': <k> cells (use cascade)` where
    /// `<k>` is the cell count, and nothing changes (the receiver is
    /// immutable in any case). With `cascade` the whole subtree is
    /// removed.
    pub fn with_library_removed(
        &self,
        library_name: &str,
        cascade: bool,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.to_string())?;
        let library = self
            .libraries
            .get(&library_name)
            .ok_or_else(|| ProjectError::new(format!("library '{library_name}' does not exist")))?;
        if !cascade && !library.cells.is_empty() {
            return Err(ProjectError::new(format!(
                "cannot delete library '{library_name}': {} cells (use cascade)",
                library.cells.len()
            )));
        }
        let mut next = self.clone();
        next.libraries.remove(&library_name);
        Ok(next)
    }

    /// Renames the library `old_name` to `new_name`, keeping its identity.
    ///
    /// The library keeps its [`ObjectId`] and every cell and view below it
    /// keeps its id, so after a rename the library id is in general *not*
    /// `ProjectIds::derive(project.id, "library/<new_name>")`; id and name
    /// are recorded separately and decoding does not validate the derive
    /// formula. An unknown source is `library '<old>' does not exist`; a
    /// `new_name` already present (including renaming to itself) is
    /// `library '<new>' already exists`. There is no silent merge.
    pub fn with_library_renamed(
        &self,
        old_name: &str,
        new_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let old_name = ProjectNames::component("library", old_name.to_string())?;
        let new_name = ProjectNames::component("library", new_name.into())?;
        if !self.libraries.contains_key(&old_name) {
            return Err(ProjectError::new(format!(
                "library '{old_name}' does not exist"
            )));
        }
        if self.libraries.contains_key(&new_name) {
            return Err(ProjectError::new(format!(
                "library '{new_name}' already exists"
            )));
        }
        let mut next = self.clone();
        let mut library = next
            .libraries
            .remove(&old_name)
            .expect("library existence checked above");
        library.name = new_name.clone();
        next.libraries.insert(new_name, library);
        Ok(next)
    }

    /// Copies the library `source_name` to `new_name`, re-deriving all ids.
    ///
    /// The copied library id is
    /// `ProjectIds::derive(self.id, "library/<new_name>")`, each copied
    /// cell id is derived from the copied library id as `cell/<cell>`, and
    /// each copied view id is derived from its copied cell id as
    /// `view/<view>/<kind>` (the same derivations as the `with_*_added`
    /// operations). The copy is a deep, independent subtree: later edits
    /// to either side do not affect the other. An unknown source is
    /// `library '<source>' does not exist`; an existing `new_name` is
    /// `library '<new>' already exists`.
    pub fn with_library_copied(
        &self,
        source_name: &str,
        new_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let source_name = ProjectNames::component("library", source_name.to_string())?;
        let new_name = ProjectNames::component("library", new_name.into())?;
        let source = self
            .libraries
            .get(&source_name)
            .ok_or_else(|| ProjectError::new(format!("library '{source_name}' does not exist")))?;
        if self.libraries.contains_key(&new_name) {
            return Err(ProjectError::new(format!(
                "library '{new_name}' already exists"
            )));
        }
        let new_id = ProjectIds::derive(self.id, &format!("library/{new_name}"));
        let mut cells = BTreeMap::new();
        for (cell_name, cell) in &source.cells {
            let cell_id = ProjectIds::derive(new_id, &format!("cell/{cell_name}"));
            let mut views = BTreeMap::new();
            for (view_name, view) in &cell.views {
                let view_id =
                    ProjectIds::derive(cell_id, &format!("view/{view_name}/{}", view.kind));
                views.insert(
                    view_name.clone(),
                    View {
                        id: view_id,
                        name: view.name.clone(),
                        kind: view.kind.clone(),
                    },
                );
            }
            cells.insert(
                cell_name.clone(),
                Cell {
                    id: cell_id,
                    name: cell.name.clone(),
                    views,
                },
            );
        }
        let mut next = self.clone();
        next.libraries.insert(
            new_name.clone(),
            Library {
                id: new_id,
                name: new_name,
                cells,
            },
        );
        Ok(next)
    }

    /// Removes the cell `cell_name` from the library `library_name`.
    ///
    /// An unknown library is `library '<name>' does not exist` and an
    /// unknown cell is `cell '<library>/<cell>' does not exist`. A cell
    /// with views requires `cascade`; without it the error is
    /// `cannot delete cell '<library>/<cell>': <k> views (use cascade)`.
    /// With `cascade` the cell and its views are removed.
    pub fn with_cell_removed(
        &self,
        library_name: &str,
        cell_name: &str,
        cascade: bool,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.to_string())?;
        let cell_name = ProjectNames::component("cell", cell_name.to_string())?;
        let library = self
            .libraries
            .get(&library_name)
            .ok_or_else(|| ProjectError::new(format!("library '{library_name}' does not exist")))?;
        let cell = library.cells.get(&cell_name).ok_or_else(|| {
            ProjectError::new(format!("cell '{library_name}/{cell_name}' does not exist"))
        })?;
        if !cascade && !cell.views.is_empty() {
            return Err(ProjectError::new(format!(
                "cannot delete cell '{library_name}/{cell_name}': {} views (use cascade)",
                cell.views.len()
            )));
        }
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&library_name) {
            library.cells.remove(&cell_name);
        }
        Ok(next)
    }

    /// Renames the cell `old_name` in `library_name` to `new_name`, keeping
    /// its identity and every view id below it.
    ///
    /// The cell keeps its [`ObjectId`] (see [`Project::with_library_renamed`]
    /// for why id and name can diverge after a rename). An unknown library
    /// is `library '<name>' does not exist`, an unknown cell is
    /// `cell '<library>/<old>' does not exist`, and a `new_name` already in
    /// the library (including renaming to itself) is
    /// `cell '<library>/<new>' already exists`.
    pub fn with_cell_renamed(
        &self,
        library_name: &str,
        old_name: &str,
        new_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let library_name = ProjectNames::component("library", library_name.to_string())?;
        let old_name = ProjectNames::component("cell", old_name.to_string())?;
        let new_name = ProjectNames::component("cell", new_name.into())?;
        let library = self
            .libraries
            .get(&library_name)
            .ok_or_else(|| ProjectError::new(format!("library '{library_name}' does not exist")))?;
        if !library.cells.contains_key(&old_name) {
            return Err(ProjectError::new(format!(
                "cell '{library_name}/{old_name}' does not exist"
            )));
        }
        if library.cells.contains_key(&new_name) {
            return Err(ProjectError::new(format!(
                "cell '{library_name}/{new_name}' already exists"
            )));
        }
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&library_name)
            && let Some(mut cell) = library.cells.remove(&old_name)
        {
            cell.name = new_name.clone();
            library.cells.insert(new_name, cell);
        }
        Ok(next)
    }

    /// Copies the cell `source_cell` of `source_library` to `dest_cell` in
    /// `dest_library`, re-deriving the cell and view ids.
    ///
    /// The copied cell id is derived from the destination library id as
    /// `cell/<dest_cell>`, and each copied view id is derived from the
    /// copied cell id as `view/<view>/<kind>`. The destination may be the
    /// source library (under a new cell name) or another library. An
    /// unknown source library/cell or destination library is named like
    /// the rename operations; an existing destination cell (including
    /// copying onto itself) is `cell '<dest_library>/<dest_cell>' already
    /// exists`.
    pub fn with_cell_copied(
        &self,
        source_library_name: &str,
        source_cell_name: &str,
        dest_library_name: &str,
        dest_cell_name: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        let source_library_name =
            ProjectNames::component("library", source_library_name.to_string())?;
        let source_cell_name = ProjectNames::component("cell", source_cell_name.to_string())?;
        let dest_library_name = ProjectNames::component("library", dest_library_name.to_string())?;
        let dest_cell_name = ProjectNames::component("cell", dest_cell_name.into())?;
        let source_library = self.libraries.get(&source_library_name).ok_or_else(|| {
            ProjectError::new(format!("library '{source_library_name}' does not exist"))
        })?;
        let source_cell = source_library.cells.get(&source_cell_name).ok_or_else(|| {
            ProjectError::new(format!(
                "cell '{source_library_name}/{source_cell_name}' does not exist"
            ))
        })?;
        let dest_library = self.libraries.get(&dest_library_name).ok_or_else(|| {
            ProjectError::new(format!("library '{dest_library_name}' does not exist"))
        })?;
        if dest_library.cells.contains_key(&dest_cell_name) {
            return Err(ProjectError::new(format!(
                "cell '{dest_library_name}/{dest_cell_name}' already exists"
            )));
        }
        let cell_id = ProjectIds::derive(dest_library.id, &format!("cell/{dest_cell_name}"));
        let mut views = BTreeMap::new();
        for (view_name, view) in &source_cell.views {
            let view_id = ProjectIds::derive(cell_id, &format!("view/{view_name}/{}", view.kind));
            views.insert(
                view_name.clone(),
                View {
                    id: view_id,
                    name: view.name.clone(),
                    kind: view.kind.clone(),
                },
            );
        }
        let copied = Cell {
            id: cell_id,
            name: dest_cell_name.clone(),
            views,
        };
        let mut next = self.clone();
        if let Some(library) = next.libraries.get_mut(&dest_library_name) {
            library.cells.insert(dest_cell_name, copied);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// `analog/{inv/{schematic,schematic;layout,layout},amp/{schematic,schematic}}`
    /// plus an empty `digital` library.
    fn sample_project() -> Project {
        Project::restore(ObjectId::new(1, 2), "demo", Revision::ZERO, BTreeMap::new())
            .unwrap()
            .with_library_added("analog")
            .unwrap()
            .with_library_added("digital")
            .unwrap()
            .with_cell_added("analog", "inv")
            .unwrap()
            .with_cell_added("analog", "amp")
            .unwrap()
            .with_view_added("analog", "inv", "schematic", "schematic")
            .unwrap()
            .with_view_added("analog", "inv", "layout", "layout")
            .unwrap()
            .with_view_added("analog", "amp", "schematic", "schematic")
            .unwrap()
    }

    fn assert_codec_round_trip(project: &Project) {
        assert_eq!(
            ProjectCodec::decode(&ProjectCodec::encode(project)).unwrap(),
            *project
        );
    }

    #[test]
    fn rename_library_keeps_every_id() {
        let project = sample_project();
        let library_id = project.libraries["analog"].id;
        let inv_id = project.libraries["analog"].cells["inv"].id;
        let view_id = project.libraries["analog"].cells["inv"].views["schematic"].id;

        let renamed = project.with_library_renamed("analog", "analog2").unwrap();
        assert_codec_round_trip(&renamed);
        assert!(!renamed.libraries.contains_key("analog"));
        let library = &renamed.libraries["analog2"];
        assert_eq!(library.id, library_id);
        assert_eq!(library.name, "analog2");
        assert_eq!(library.cells["inv"].id, inv_id);
        assert_eq!(library.cells["inv"].views["schematic"].id, view_id);
        // The kept id is not the derive of the new name.
        assert_ne!(
            library_id,
            ProjectIds::derive(project.id, "library/analog2")
        );
        // The receiver is unchanged.
        assert!(project.libraries.contains_key("analog"));
    }

    #[test]
    fn rename_cell_keeps_every_id() {
        let project = sample_project();
        let cell_id = project.libraries["analog"].cells["inv"].id;
        let view_id = project.libraries["analog"].cells["inv"].views["layout"].id;

        let renamed = project
            .with_cell_renamed("analog", "inv", "inverter")
            .unwrap();
        assert_codec_round_trip(&renamed);
        let cell = &renamed.libraries["analog"].cells["inverter"];
        assert_eq!(cell.id, cell_id);
        assert_eq!(cell.name, "inverter");
        assert_eq!(cell.views["layout"].id, view_id);
        assert!(!renamed.libraries["analog"].cells.contains_key("inv"));
    }

    #[test]
    fn copy_library_re_derives_all_ids_and_is_independent() {
        let project = sample_project();
        let copied = project
            .with_library_copied("analog", "analog_copy")
            .unwrap();
        assert_codec_round_trip(&copied);

        let new_library = &copied.libraries["analog_copy"];
        let expected_library_id = ProjectIds::derive(project.id, "library/analog_copy");
        assert_eq!(new_library.id, expected_library_id);
        assert_ne!(new_library.id, project.libraries["analog"].id);
        for (cell_name, cell) in &new_library.cells {
            assert_eq!(
                cell.id,
                ProjectIds::derive(expected_library_id, &format!("cell/{cell_name}"))
            );
            assert_ne!(cell.id, project.libraries["analog"].cells[cell_name].id);
            for (view_name, view) in &cell.views {
                assert_eq!(
                    view.id,
                    ProjectIds::derive(cell.id, &format!("view/{view_name}/{}", view.kind))
                );
                assert_ne!(
                    view.id,
                    project.libraries["analog"].cells[cell_name].views[view_name].id
                );
            }
        }

        // Mutation independence: editing the copy's subtree leaves the
        // source untouched, and vice versa.
        let mut mutated = copied.clone();
        mutated
            .libraries
            .get_mut("analog_copy")
            .unwrap()
            .cells
            .get_mut("inv")
            .unwrap()
            .views
            .get_mut("schematic")
            .unwrap()
            .kind = "edited".to_string();
        assert_eq!(
            project.libraries["analog"].cells["inv"].views["schematic"].kind,
            "schematic"
        );
        assert_eq!(
            copied.libraries["analog_copy"].cells["inv"].views["schematic"].kind,
            "schematic"
        );
        let extended = copied
            .with_view_added("analog_copy", "inv", "symbol", "symbol")
            .unwrap();
        assert!(
            !project.libraries["analog"].cells["inv"]
                .views
                .contains_key("symbol")
        );
        assert!(
            !copied.libraries["analog_copy"].cells["inv"]
                .views
                .contains_key("symbol")
        );
        assert!(
            extended.libraries["analog_copy"].cells["inv"]
                .views
                .contains_key("symbol")
        );
    }

    #[test]
    fn copy_cell_re_derives_ids_across_and_within_libraries() {
        let project = sample_project();
        let dest_library_id = project.libraries["digital"].id;
        let copied = project
            .with_cell_copied("analog", "inv", "digital", "inv_copy")
            .unwrap();
        assert_codec_round_trip(&copied);
        let cell = &copied.libraries["digital"].cells["inv_copy"];
        assert_eq!(
            cell.id,
            ProjectIds::derive(dest_library_id, "cell/inv_copy")
        );
        assert_ne!(cell.id, project.libraries["analog"].cells["inv"].id);
        for (view_name, view) in &cell.views {
            assert_eq!(
                view.id,
                ProjectIds::derive(cell.id, &format!("view/{view_name}/{}", view.kind))
            );
        }
        assert_eq!(cell.views.len(), 2);

        // Same-library copy under a new name.
        let same_lib = project
            .with_cell_copied("analog", "amp", "analog", "amp_copy")
            .unwrap();
        assert_codec_round_trip(&same_lib);
        assert!(same_lib.libraries["analog"].cells.contains_key("amp_copy"));
        assert!(same_lib.libraries["analog"].cells.contains_key("amp"));
    }

    #[test]
    fn delete_refuses_non_empty_without_cascade_with_counts() {
        let project = sample_project();
        let error = project.with_library_removed("analog", false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot delete library 'analog': 2 cells (use cascade)"
        );
        let error = project
            .with_cell_removed("analog", "inv", false)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot delete cell 'analog/inv': 2 views (use cascade)"
        );
        let error = project
            .with_cell_removed("analog", "amp", false)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot delete cell 'analog/amp': 1 views (use cascade)"
        );
    }

    #[test]
    fn delete_empty_and_cascade_remove_subtrees() {
        let project = sample_project();

        // Empty library needs no cascade.
        let next = project.with_library_removed("digital", false).unwrap();
        assert_codec_round_trip(&next);
        assert!(!next.libraries.contains_key("digital"));

        // Cascade removes the whole library subtree.
        let next = project.with_library_removed("analog", true).unwrap();
        assert_codec_round_trip(&next);
        assert!(!next.libraries.contains_key("analog"));
        assert!(next.libraries.contains_key("digital"));

        // Empty cell needs no cascade; cascade removes a cell's views.
        let empty_cell = project.with_cell_added("digital", "empty").unwrap();
        let next = empty_cell
            .with_cell_removed("digital", "empty", false)
            .unwrap();
        assert_codec_round_trip(&next);
        assert!(!next.libraries["digital"].cells.contains_key("empty"));

        let next = project.with_cell_removed("analog", "inv", true).unwrap();
        assert_codec_round_trip(&next);
        assert!(!next.libraries["analog"].cells.contains_key("inv"));
        assert!(next.libraries["analog"].cells.contains_key("amp"));
    }

    #[test]
    fn rename_and_copy_errors_match_the_added_op_voice() {
        let project = sample_project();

        // Rename-to-self and rename/copy onto an existing name.
        assert_eq!(
            project
                .with_library_renamed("analog", "analog")
                .unwrap_err()
                .to_string(),
            "library 'analog' already exists"
        );
        assert_eq!(
            project
                .with_library_renamed("analog", "digital")
                .unwrap_err()
                .to_string(),
            "library 'digital' already exists"
        );
        assert_eq!(
            project
                .with_library_copied("analog", "digital")
                .unwrap_err()
                .to_string(),
            "library 'digital' already exists"
        );
        assert_eq!(
            project
                .with_cell_renamed("analog", "inv", "inv")
                .unwrap_err()
                .to_string(),
            "cell 'analog/inv' already exists"
        );
        assert_eq!(
            project
                .with_cell_renamed("analog", "inv", "amp")
                .unwrap_err()
                .to_string(),
            "cell 'analog/amp' already exists"
        );
        assert_eq!(
            project
                .with_cell_copied("analog", "inv", "analog", "amp")
                .unwrap_err()
                .to_string(),
            "cell 'analog/amp' already exists"
        );
        assert_eq!(
            project
                .with_cell_copied("analog", "inv", "analog", "inv")
                .unwrap_err()
                .to_string(),
            "cell 'analog/inv' already exists"
        );

        // Unknown sources.
        for error in [
            project.with_library_removed("nope", true).unwrap_err(),
            project.with_library_renamed("nope", "other").unwrap_err(),
            project.with_library_copied("nope", "other").unwrap_err(),
            project.with_cell_removed("nope", "inv", true).unwrap_err(),
            project
                .with_cell_renamed("nope", "inv", "other")
                .unwrap_err(),
            project
                .with_cell_copied("nope", "inv", "digital", "inv")
                .unwrap_err(),
            project
                .with_cell_copied("analog", "inv", "nope", "inv")
                .unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "library 'nope' does not exist");
        }
        assert_eq!(
            project
                .with_cell_removed("analog", "nope", true)
                .unwrap_err()
                .to_string(),
            "cell 'analog/nope' does not exist"
        );
        assert_eq!(
            project
                .with_cell_renamed("analog", "nope", "other")
                .unwrap_err()
                .to_string(),
            "cell 'analog/nope' does not exist"
        );
        assert_eq!(
            project
                .with_cell_copied("analog", "nope", "digital", "inv")
                .unwrap_err()
                .to_string(),
            "cell 'analog/nope' does not exist"
        );

        // Invalid names go through ProjectNames validation.
        assert!(
            project
                .with_library_renamed("analog", "bad/name")
                .unwrap_err()
                .to_string()
                .contains("library name")
        );
        assert!(
            project
                .with_library_renamed("bad/name", "other")
                .unwrap_err()
                .to_string()
                .contains("library name")
        );
        assert!(
            project
                .with_cell_renamed("analog", "inv", "bad/name")
                .unwrap_err()
                .to_string()
                .contains("cell name")
        );
        assert!(
            project
                .with_library_copied("analog", "")
                .unwrap_err()
                .to_string()
                .contains("library name")
        );
        assert!(
            project
                .with_cell_copied("analog", "inv", "digital", "a b")
                .unwrap_err()
                .to_string()
                .contains("cell name")
        );
        assert!(
            project
                .with_library_removed("bad/name", true)
                .unwrap_err()
                .to_string()
                .contains("library name")
        );
    }

    #[test]
    fn rename_view_keeps_id_and_kind() {
        let project = sample_project();
        let cell_id = project.libraries["analog"].cells["inv"].id;
        let view_id = project.libraries["analog"].cells["inv"].views["schematic"].id;

        let renamed = project
            .with_view_renamed("analog", "inv", "schematic", "sch")
            .unwrap();
        assert_codec_round_trip(&renamed);
        let cell = &renamed.libraries["analog"].cells["inv"];
        let view = &cell.views["sch"];
        assert_eq!(view.id, view_id);
        assert_eq!(view.name, "sch");
        assert_eq!(view.kind, "schematic");
        assert!(!cell.views.contains_key("schematic"));
        // The kept id is not the derive of the new name.
        assert_ne!(
            view_id,
            ProjectIds::derive(cell_id, &format!("view/sch/{}", view.kind))
        );
        // The receiver is unchanged.
        assert!(
            project.libraries["analog"].cells["inv"]
                .views
                .contains_key("schematic")
        );
    }

    #[test]
    fn copy_view_re_derives_id_and_is_independent() {
        let project = sample_project();
        let source = &project.libraries["analog"].cells["inv"].views["layout"];
        let dest_cell_id = project.libraries["analog"].cells["amp"].id;

        // A different cell (and a different view name).
        let copied = project
            .with_view_copied("analog", "inv", "layout", "analog", "amp", "layout_copy")
            .unwrap();
        assert_codec_round_trip(&copied);
        let cell = &copied.libraries["analog"].cells["amp"];
        let view = &cell.views["layout_copy"];
        assert_eq!(
            view.id,
            ProjectIds::derive(dest_cell_id, &format!("view/layout_copy/{}", view.kind))
        );
        assert_eq!(view.name, "layout_copy");
        assert_eq!(view.kind, source.kind);
        assert_ne!(view.id, source.id);
        assert_eq!(cell.id, dest_cell_id);

        // Same-cell copy under a new name re-derives from that cell too.
        let same_cell = project
            .with_view_copied(
                "analog",
                "inv",
                "schematic",
                "analog",
                "inv",
                "schematic_copy",
            )
            .unwrap();
        assert_codec_round_trip(&same_cell);
        let inv = &same_cell.libraries["analog"].cells["inv"];
        assert_eq!(
            inv.views["schematic_copy"].id,
            ProjectIds::derive(inv.id, "view/schematic_copy/schematic")
        );
        assert_ne!(inv.views["schematic_copy"].id, inv.views["schematic"].id);

        // Mutation independence: editing the copy leaves the source
        // untouched, and extending the copy leaves the receiver alone.
        let mut mutated = copied.clone();
        mutated
            .libraries
            .get_mut("analog")
            .unwrap()
            .cells
            .get_mut("amp")
            .unwrap()
            .views
            .get_mut("layout_copy")
            .unwrap()
            .kind = "edited".to_string();
        assert_eq!(
            project.libraries["analog"].cells["inv"].views["layout"].kind,
            "layout"
        );
        assert_eq!(
            copied.libraries["analog"].cells["amp"].views["layout_copy"].kind,
            "layout"
        );
        let extended = copied
            .with_view_renamed("analog", "amp", "schematic", "sch")
            .unwrap();
        assert!(
            extended.libraries["analog"].cells["amp"]
                .views
                .contains_key("sch")
        );
        assert!(
            !project.libraries["analog"].cells["amp"]
                .views
                .contains_key("sch")
        );
        assert!(
            copied.libraries["analog"].cells["amp"]
                .views
                .contains_key("schematic")
        );
    }

    #[test]
    fn remove_view_is_a_leaf_and_always_allowed() {
        let project = sample_project();

        let next = project
            .with_view_removed("analog", "inv", "layout")
            .unwrap();
        assert_codec_round_trip(&next);
        let cell = &next.libraries["analog"].cells["inv"];
        assert!(!cell.views.contains_key("layout"));
        assert!(cell.views.contains_key("schematic"));
        assert_eq!(cell.views.len(), 1);
        // The receiver is unchanged.
        assert!(
            project.libraries["analog"].cells["inv"]
                .views
                .contains_key("layout")
        );

        // Removing the last view leaves an empty cell: no cascade needed.
        let emptied = project
            .with_view_removed("analog", "amp", "schematic")
            .unwrap();
        assert_codec_round_trip(&emptied);
        assert_eq!(emptied.libraries["analog"].cells["amp"].views.len(), 0);
        assert!(emptied.libraries["analog"].cells.contains_key("amp"));
    }

    #[test]
    fn view_rename_copy_and_remove_errors_match_the_added_op_voice() {
        let project = sample_project();

        // Rename-to-self and rename/copy onto an existing view.
        assert_eq!(
            project
                .with_view_renamed("analog", "inv", "schematic", "schematic")
                .unwrap_err()
                .to_string(),
            "view 'analog/inv/schematic' already exists"
        );
        assert_eq!(
            project
                .with_view_renamed("analog", "inv", "schematic", "layout")
                .unwrap_err()
                .to_string(),
            "view 'analog/inv/layout' already exists"
        );
        assert_eq!(
            project
                .with_view_copied("analog", "inv", "schematic", "analog", "inv", "layout")
                .unwrap_err()
                .to_string(),
            "view 'analog/inv/layout' already exists"
        );
        assert_eq!(
            project
                .with_view_copied("analog", "inv", "schematic", "analog", "inv", "schematic",)
                .unwrap_err()
                .to_string(),
            "view 'analog/inv/schematic' already exists"
        );

        // Unknown library / cell / view (source side, every op).
        for error in [
            project
                .with_view_removed("nope", "inv", "schematic")
                .unwrap_err(),
            project
                .with_view_renamed("nope", "inv", "schematic", "sch")
                .unwrap_err(),
            project
                .with_view_copied("nope", "inv", "schematic", "analog", "amp", "sch")
                .unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "library 'nope' does not exist");
        }
        for error in [
            project
                .with_view_removed("analog", "nope", "schematic")
                .unwrap_err(),
            project
                .with_view_renamed("analog", "nope", "schematic", "sch")
                .unwrap_err(),
            project
                .with_view_copied("analog", "nope", "schematic", "analog", "amp", "sch")
                .unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "cell 'analog/nope' does not exist");
        }
        for error in [
            project
                .with_view_removed("analog", "inv", "nope")
                .unwrap_err(),
            project
                .with_view_renamed("analog", "inv", "nope", "sch")
                .unwrap_err(),
            project
                .with_view_copied("analog", "inv", "nope", "analog", "amp", "sch")
                .unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "view 'analog/inv/nope' does not exist");
        }

        // Unknown destination library/cell for a copy.
        assert_eq!(
            project
                .with_view_copied("analog", "inv", "schematic", "nope", "amp", "sch")
                .unwrap_err()
                .to_string(),
            "library 'nope' does not exist"
        );
        assert_eq!(
            project
                .with_view_copied("analog", "inv", "schematic", "analog", "nope", "sch")
                .unwrap_err()
                .to_string(),
            "cell 'analog/nope' does not exist"
        );

        // Invalid names go through ProjectNames validation.
        for (error, needle) in [
            (
                project
                    .with_view_removed("bad/name", "inv", "schematic")
                    .unwrap_err(),
                "library name",
            ),
            (
                project
                    .with_view_removed("analog", "bad/name", "schematic")
                    .unwrap_err(),
                "cell name",
            ),
            (
                project.with_view_removed("analog", "inv", "").unwrap_err(),
                "view name",
            ),
            (
                project
                    .with_view_renamed("analog", "inv", "schematic", "a b")
                    .unwrap_err(),
                "view name",
            ),
            (
                project
                    .with_view_renamed("analog", "inv", "bad/name", "sch")
                    .unwrap_err(),
                "view name",
            ),
            (
                project
                    .with_view_copied("analog", "inv", "schematic", "analog", "amp", "")
                    .unwrap_err(),
                "view name",
            ),
            (
                project
                    .with_view_copied("analog", "inv", "schematic", "bad/name", "amp", "sch")
                    .unwrap_err(),
                "library name",
            ),
            (
                project
                    .with_view_copied("analog", "inv", "schematic", "analog", "bad/name", "sch")
                    .unwrap_err(),
                "cell name",
            ),
        ] {
            assert!(
                error.to_string().contains(needle),
                "{error} should contain {needle:?}"
            );
        }
    }
}
