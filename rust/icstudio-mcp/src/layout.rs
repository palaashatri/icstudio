//! Layout tools: creation, bounded inspection, revision-checked semantic
//! patches, and OASIS/GDSII/DEF file import and export.
//!
//! `layout.create` persists a new empty layout (one top cell) at revision 1
//! without clobbering an existing layout of the same name. `layout.inspect`
//! summarizes a stored GDSII layout without modifying it. `layout.patch`
//! applies an ordered, all-or-nothing operation list to a clone of the stored
//! layout and commits it through [`LayoutStore::save_at`], so a stale
//! `expectedRevision` is rejected before anything is written.
//! `layout.route` routes one named net (`net`) or every associated
//! candidate net (`all:true`) of a stored schematic against a stored
//! layout with the project maze router and commits the segments to the
//! layout's top cell as exactly one revision, mirroring the CLI
//! `layout route` semantics (including its stack derivation: the
//! optional `layer` argument selects `stack[0]` under the GUI rules,
//! else the workspace session's `lswActiveLayer` pair does when
//! present, and the documented divergence from the GUI remains only
//! when both are absent; when an effective technology is present (per-layout
//! sidecar, else the per-library registry assignment for a library
//! the layout is linked from, else the workspace-session
//! attachment), its LEF preferred
//! directions, CUT-derived via sizes, and per-layer widths/clearances
//! refine the derived stack — or, only when no LEF is stored under
//! the effective name, the canonical `<effective-name>.ictech`
//! sibling in the same technology-store directory refines
//! directions and per-layer widths/clearances instead (via sizes
//! stay synthesized: the canonical type carries no CUT geometry;
//! a corrupt `.ictech` is a named error, never a fallback; no
//! writer for `.ictech` exists on this surface) — and with no
//! effective technology routing is exactly the legacy behaviour).
//! The full refinement precedence is: explicit `layer`/typed
//! options > workspace-session `routerOptions`/`lswActiveLayer` >
//! attached-LEF refinement > attached-canonical refinement > the
//! legacy synthesized stack.
//! `layout.attachTechnology`/`layout.detachTechnology`
//! write and clear that per-layout sidecar. `layout.export` serializes a stored layout
//! to a project-relative OASIS,
//! GDSII or DEF file (creating parent directories and truncating/replacing
//! any existing file, mirroring the CLI `layout export` / `results export`
//! overwrite policy; DEF export goes through
//! [`icstudio_project::DefDesign::from_layout`] and
//! [`icstudio_project::write_def`]). `layout.import` reads an OASIS, GDSII
//! or DEF file (DEF import resolves its LEF library from an explicit
//! `lef` path, else the workspace-attached stored technology, else an
//! error: converting a DEF design to a layout needs a LEF library),
//! renames the parsed layout to the
//! requested name (the top cell is unchanged; for DEF the top stays the
//! DEF design name), and stores it at revision 1 without clobbering an
//! existing layout of the same name, mirroring the CLI `layout import`
//! semantics.
//!
//! Every response is bounded: at most [`MAX_CELLS`] cell rows and
//! [`MAX_LAYERS`] layer entries are listed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use icstudio_command::TransactionalProjectService;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    DefDesign, Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, LayoutStoreError,
    LefLibrary, LibraryTechnologies, ObjectId, PreferredDirection, Project, ProjectStore, Rect,
    Revision, RouterOptions, RoutingLayer, TechnologyStore, Transform, ViaSpec, ViewLinks,
    effective_technology_for_layout, layout_dbu_per_micron, parse_def, parse_lef, read_gds,
    read_oasis, route_nets, write_def, write_gds, write_oasis,
};
use icstudio_schematic::{Schematic, SchematicStore};

use crate::technology::attached_technology_name;
use crate::tools::{
    json_array, json_string, optional_bool, optional_number, optional_string,
    reject_unknown_fields, required_string, required_u64, tool_result,
};
use crate::{McpServer, error_response};

/// Maximum cell rows in one layout summary.
pub(crate) const MAX_CELLS: usize = 64;
/// Maximum layer entries in one layout summary.
pub(crate) const MAX_LAYERS: usize = 64;
/// Default database unit for a newly created layout, in meters.
const DEFAULT_LAYOUT_DBU_IN_METERS: f64 = 1e-9;
/// Default routing wire width for `layout.route`, in database units: the
/// CLI/GUI default (`--width`).
const ROUTE_DEFAULT_WIDTH_DBU: i64 = 20;
/// Default edge-to-edge routing clearance for `layout.route`, in
/// database units: the CLI/GUI default (`--clearance`).
const ROUTE_DEFAULT_CLEARANCE_DBU: i64 = 20;
/// Default routing lattice pitch for `layout.route`, in database units:
/// the CLI/GUI default (`--grid`).
const ROUTE_DEFAULT_GRID_DBU: i64 = 50;
/// Default A* cost of one via transition for `layout.route`, in grid
/// steps: the CLI/GUI default (`--via-cost`).
const ROUTE_DEFAULT_VIA_COST: i64 = 50;
/// Default maximum rip-up iterations for `layout.route`: no rip-up,
/// exactly the CLI/GUI default (`--ripup`).
const ROUTE_DEFAULT_RIPUP_ITERATIONS: usize = 0;
/// A* cost of one direction change while routing, in grid steps: the
/// CLI/GUI value.
const ROUTE_BEND_PENALTY: i64 = 1;
/// Maximum A* states expanded per routed leg by `layout.route`: the
/// CLI/GUI cap.
const ROUTE_MAX_EXPANSIONS: usize = 100_000;
/// Maximum number of layers in the `layout.route` routing stack,
/// including its first (terminal) layer: the CLI/GUI cap.
const ROUTE_MAX_STACK_LAYERS: usize = 4;
/// Maximum cell nesting depth flattened by `layout.route` (the top
/// cell is depth 0): the CLI/GUI flatten cap. 16 (raised from 8 for
/// deep XL hierarchies, issue #35). Depth alone leaves the flattened
/// output exponential in depth in the worst case (branching factor
/// `b`, `s` shapes per cell: at most `s * (b^17 - 1) / (b - 1)` shapes
/// for `b > 1`); that residual blow-up risk is now bounded by
/// [`ROUTE_FLATTEN_MAX_SHAPES`], which separately caps considered
/// shape occurrences and cell visits, so both the walk's work and
/// the shapes emitted by `flatten_route_shapes` stay at or below
/// the cap. Shapes below the depth cap are silently not descended
/// into (no truncated signal on this surface), exactly as at
/// depth 8.
const ROUTE_FLATTEN_MAX_DEPTH: usize = 16;
/// Maximum flattened-shape work walked by one `layout.route`
/// flatten walk: 1_000_000, the same cap value coordinated for the
/// GUI layout-scene walker (`MAX_FLATTENED_SHAPES` in `icstudio-ui`'s
/// `layout_scene`), so the GUI and MCP flatten bounds stay
/// numerically aligned. The budget is counted on two bases, each
/// separately capped at this value, mirroring the GUI's
/// considered-shape counter and its separate cell-visit/row
/// counter:
///
/// * shape occurrences considered — every shape of every visited
///   cell, in walk order (source order, then instances
///   depth-first);
/// * cell visits — every visited cell occurrence, including
///   shape-less cells, so an all-empty branching hierarchy cannot
///   expand without bound either.
///
/// The walker checks both budgets at walk entry and before each
/// descent, and checks the shape budget before counting each
/// shape; when either budget is exhausted it silently stops
/// emitting and stops descending (mirroring the depth cap, with
/// no truncated signal on this surface), leaving the deterministic
/// walk-order prefix emitted before the cut. Shapes at or beyond
/// the cut are simply absent.
///
/// Remaining divergence from the GUI: the GUI counts a shape
/// occurrence before viewport clipping, so shapes that clipping
/// drops still count against its budget even though they are not
/// emitted. This walker has no viewport and no clipping, so
/// considered shapes and emitted shapes coincide here; visit
/// counting is aligned as described above.
const ROUTE_FLATTEN_MAX_SHAPES: usize = 1_000_000;
/// Maximum failed net names spelled out in the zero-success
/// `layout.route` with `all:true` error summary: the rest are counted
/// as `+N more`, mirroring the CLI bound.
const MAX_ROUTE_ALL_FAILED_NAMES: usize = 3;
/// Maximum `failed` entries in one successful `layout.route` response:
/// the CLI cap (`MAX_SUMMARY_ENTRIES`).
const ROUTE_MAX_FAILED_ENTRIES: usize = 64;

/// Selected `stack[0]` for one `layout.route` invocation (`layer`).
///
/// The grammar is `N` or `N/D` with non-negative integer layer and
/// datatype (each a `u16`, the model's layer/datatype range). A bare
/// layer number selects that layer number; its datatype is resolved
/// against the layout when the stack is built (the smallest datatype
/// present for the layer — the pair that layer contributes under the
/// GUI dedupe rule). An explicit pair selects that exact
/// `(layer, datatype)` pair, mirroring a GUI LSW row pick. A
/// workspace-session pair (`lswActiveLayer` in
/// `<active>/.icstudio/workspace.json`, see
/// [`workspace_lsw_active_layer`]) likewise selects that exact pair,
/// but only when no explicit `layer` argument is given, and an
/// absent session pair is reported with its session provenance
/// rather than as an explicit selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutRouteLayerSelection {
    Layer(u16),
    Pair(u16, u16),
    SessionPair(u16, u16),
}

/// Parses one `layer` value (`N` or `N/D`, non-negative integers):
/// an error for anything else (empty or non-digit components, extra
/// `/` separators, negatives, or numbers outside the `u16` range).
fn parse_layout_route_layer(text: &str) -> Result<LayoutRouteLayerSelection, ()> {
    fn parse_part(part: &str) -> Result<u16, ()> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(());
        }
        part.parse::<u16>().map_err(|_| ())
    }
    match text.split_once('/') {
        None => parse_part(text).map(LayoutRouteLayerSelection::Layer),
        Some((layer, datatype)) => Ok(LayoutRouteLayerSelection::Pair(
            parse_part(layer)?,
            parse_part(datatype)?,
        )),
    }
}

/// Typed routing options of one `layout.route` invocation.
///
/// Bounds mirror the CLI `layout route` options (and the GUI Routing
/// fields): width, clearance and grid are positive integers; via cost
/// and rip-up iterations are non-negative. Defaults are the CLI/GUI
/// defaults above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LayoutRouteOptions {
    width: i64,
    clearance: i64,
    grid: i64,
    via_cost: i64,
    ripup_iterations: usize,
}

/// Outcome of one successful `layout.route` commit: the routed and
/// failed net names (in attempted order), the skipped net names, the
/// new store revision, and how many shapes the commit appended.
struct LayoutRouteOutcome {
    routed: Vec<String>,
    failed: Vec<(String, String)>,
    skipped: Vec<String>,
    revision: u64,
    shapes_added: usize,
}

/// Interchange format selected by `format` for `layout.export` and
/// `layout.import` (the OASIS/GDS subsets of `icstudio-project`, plus DEF
/// in both directions).
///
/// DEF export: `layout.export` with format `"def"` converts the stored
/// layout with [`DefDesign::from_layout`] and writes it with [`write_def`].
///
/// DEF import: `layout.import` with format `"def"` resolves the LEF
/// library from the `lef` argument when given, else from the
/// workspace-attached stored technology (the handler rejects `lef`
/// for `oasis|gds` and never consults the attachment there), parses
/// the DEF with [`parse_def`], the LEF with [`parse_lef`] (or opens
/// the attached technology with [`TechnologyStore::open`]), and
/// converts with [`DefDesign::to_layout`], which needs the LEF
/// library. See the `layout.import` handler for exactly what
/// `to_layout` produces and what renaming the layout to `name` changes.
/// This mirrors the CLI `LayoutFormat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutFormat {
    Oasis,
    Gds,
    Def,
}

impl LayoutFormat {
    fn as_str(self) -> &'static str {
        match self {
            LayoutFormat::Oasis => "oasis",
            LayoutFormat::Gds => "gds",
            LayoutFormat::Def => "def",
        }
    }

    /// Parse a `layout.export` `format` value: `oasis|gds|def`.
    fn parse_export(text: &str) -> Result<Self, String> {
        match text {
            "oasis" => Ok(LayoutFormat::Oasis),
            "gds" => Ok(LayoutFormat::Gds),
            "def" => Ok(LayoutFormat::Def),
            other => Err(format!(
                "unknown layout format '{other}'; expected 'oasis|gds|def'"
            )),
        }
    }

    /// Parse a `layout.import` `format` value: `oasis|gds|def`. `def`
    /// is accepted here; the `layout.import` handler additionally
    /// resolves a LEF library for it (explicit `lef`, else the
    /// workspace-attached technology, else the requires-`lef` error;
    /// `lef` is rejected for the other formats).
    fn parse_import(text: &str) -> Result<Self, String> {
        match text {
            "oasis" => Ok(LayoutFormat::Oasis),
            "gds" => Ok(LayoutFormat::Gds),
            "def" => Ok(LayoutFormat::Def),
            other => Err(format!(
                "unknown layout format '{other}'; expected 'oasis|gds|def'"
            )),
        }
    }

    /// Serialize `layout` for `layout.export`. DEF goes through the reverse
    /// mapping ([`DefDesign::from_layout`]) and [`write_def`]; its text is
    /// the export bytes. The error text is returned for the caller, which
    /// names the layout in `cannot export layout '<name>' as <format>: ...`.
    fn write(self, layout: &Layout) -> Result<Vec<u8>, String> {
        match self {
            LayoutFormat::Oasis => write_oasis(layout).map_err(|error| error.0.to_string()),
            LayoutFormat::Gds => write_gds(layout).map_err(|error| error.0.to_string()),
            LayoutFormat::Def => {
                let design = DefDesign::from_layout(layout).map_err(|error| error.to_string())?;
                let text = write_def(&design).map_err(|error| error.to_string())?;
                Ok(text.into_bytes())
            }
        }
    }

    /// Bytes-only reader for `oasis|gds` import. DEF import does not go
    /// through this reader: it needs the parsed LEF library, so the
    /// `layout.import` handler handles `def` via
    /// [`def_layout_from_texts`]/[`def_layout_from_library`].
    /// The `Def` arm is therefore unreachable from `layout.import`
    /// dispatch and stays an error rather than a silent mis-read.
    fn read(self, bytes: &[u8]) -> Result<Layout, icstudio_project::LayoutError> {
        match self {
            LayoutFormat::Oasis => read_oasis(bytes),
            LayoutFormat::Gds => read_gds(bytes),
            LayoutFormat::Def => Err(icstudio_project::LayoutError(
                "DEF layout import needs a LEF library and is handled by \
                 `layout.import --format def` with a \"lef\" path or the \
                 workspace-attached technology, not by the bytes reader"
                    .to_string(),
            )),
        }
    }
}

/// Converts DEF text against LEF text for `layout.import` with format
/// `"def"`.
///
/// Parse failures name the file as given (`invalid def layout '<path>'`
/// / `invalid lef library '<lef>'`); a conversion failure (unknown
/// macro, layer, or via in the DEF against the LEF, per
/// [`DefDesign::to_layout`]) names both files and carries the conversion
/// error verbatim. The returned message is complete: the caller reports
/// it as the `-32001` message. Nothing is written by this helper: the
/// caller stores only on success.
fn def_layout_from_texts(
    def_text: &str,
    lef_text: &str,
    path: &str,
    lef: &str,
) -> Result<Layout, String> {
    let design =
        parse_def(def_text).map_err(|error| format!("invalid def layout '{path}': {error}"))?;
    let library =
        parse_lef(lef_text).map_err(|error| format!("invalid lef library '{lef}': {error}"))?;
    design.to_layout(&library).map_err(|error| {
        format!("invalid def layout '{path}': cannot convert using lef library '{lef}': {error}")
    })
}

/// The requires-`lef` invalid-parameter message for `layout.import`
/// with format `"def"`, no explicit `lef`, and nothing attached. Kept
/// in one place so every guard (no active project, nothing attached,
/// the unreachable fallback guard) reports it byte-identically, as
/// before the attached-technology fallback existed.
const DEF_REQUIRES_LEF_MESSAGE: &str = "layout.import --format def requires --lef: format \"def\" requires a \
     \"lef\" path (the LEF library DefDesign::to_layout converts against)";

/// Converts DEF text against an already-open LEF library for
/// `layout.import` with format `"def"` and no explicit `lef` (the
/// workspace-attached stored technology, opened by the caller with
/// [`TechnologyStore::open`]).
///
/// This is the library counterpart of [`def_layout_from_texts`]: the
/// DEF is parsed and converted with [`DefDesign::to_layout`] exactly
/// as there, so the result is identical to an explicit `lef` pointing
/// at the same stored file. `lef` is the label named on a conversion
/// failure; the caller passes the stored technology's
/// project-relative path (`.icstudio/technology/<name>.lef`), the
/// same string an explicit `lef` argument naming that file would
/// carry. Parse failures name the DEF as given (`invalid def layout
/// '<path>'`); a conversion failure carries the conversion error
/// verbatim. Nothing is written by this helper: the caller stores
/// only on success.
fn def_layout_from_library(
    def_text: &str,
    library: &LefLibrary,
    path: &str,
    lef: &str,
) -> Result<Layout, String> {
    let design =
        parse_def(def_text).map_err(|error| format!("invalid def layout '{path}': {error}"))?;
    design.to_layout(library).map_err(|error| {
        format!("invalid def layout '{path}': cannot convert using lef library '{lef}': {error}")
    })
}

/// Validates a `layout.export`/`layout.import` `path` argument (and the
/// `layout.import` `lef` argument, with the same rules): a non-empty
/// path relative to the active project, with no `..` component escaping it.
/// Mirrors `validate_vcd_path` in `tools.rs`.
fn validate_layout_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("layout path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "layout path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "layout path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "layout path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "layout path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// One semantic layout edit, addressed by cell name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LayoutPatchOp {
    /// Append an axis-aligned rectangle to a cell.
    AddRectangle {
        cell: String,
        layer: u16,
        datatype: u16,
        x: i64,
        y: i64,
        w: i64,
        h: i64,
    },
    /// Remove one shape by its index in the cell's shape list.
    RemoveShape { cell: String, index: usize },
    /// Translate one shape by `(dx, dy)` database units.
    MoveShape {
        cell: String,
        index: usize,
        dx: i64,
        dy: i64,
    },
}

impl LayoutPatchOp {
    /// Stable operation name used by [`LayoutPatch::describe`].
    fn kind(&self) -> &'static str {
        match self {
            LayoutPatchOp::AddRectangle { .. } => "add_rectangle",
            LayoutPatchOp::RemoveShape { .. } => "remove_shape",
            LayoutPatchOp::MoveShape { .. } => "move_shape",
        }
    }

    fn apply(&self, layout: &mut Layout) -> Result<(), String> {
        match self {
            LayoutPatchOp::AddRectangle {
                cell,
                layer,
                datatype,
                x,
                y,
                w,
                h,
            } => {
                let max_x = x.checked_add(*w).ok_or("x + w overflows i64")?;
                let max_y = y.checked_add(*h).ok_or("y + h overflows i64")?;
                let shape = LayoutShape {
                    layer: *layer,
                    datatype: *datatype,
                    geometry: Geometry::Rectangle(
                        Rect::new(*x, *y, max_x, max_y).map_err(|error| error.0)?,
                    ),
                };
                shape.validate().map_err(|error| error.0)?;
                cell_mut(layout, cell)?.shapes.push(shape);
            }
            LayoutPatchOp::RemoveShape { cell, index } => {
                let target = cell_mut(layout, cell)?;
                if *index >= target.shapes.len() {
                    return Err(format!(
                        "shape index {index} does not exist in cell '{cell}' ({} shapes)",
                        target.shapes.len()
                    ));
                }
                target.shapes.remove(*index);
            }
            LayoutPatchOp::MoveShape {
                cell,
                index,
                dx,
                dy,
            } => {
                let target = cell_mut(layout, cell)?;
                let count = target.shapes.len();
                let shape = target.shapes.get_mut(*index).ok_or_else(|| {
                    format!("shape index {index} does not exist in cell '{cell}' ({count} shapes)")
                })?;
                shape.geometry = translate(&shape.geometry, *dx, *dy)?;
            }
        }
        Ok(())
    }
}

/// An ordered, all-or-nothing list of [`LayoutPatchOp`]s.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LayoutPatch {
    operations: Vec<LayoutPatchOp>,
}

impl LayoutPatch {
    /// Applies every operation in order; any failure discards all of them.
    pub(crate) fn apply(&self, layout: &Layout) -> Result<Layout, String> {
        let mut next = layout.clone();
        for (index, operation) in self.operations.iter().enumerate() {
            operation
                .apply(&mut next)
                .map_err(|message| format!("operation {index}: {message}"))?;
        }
        next.validate()
            .map_err(|error| format!("patched layout is invalid: {}", error.0))?;
        Ok(next)
    }

    /// Compact summary such as `2 operations: add_rectangle x1, move_shape x1`.
    pub(crate) fn describe(&self) -> String {
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for operation in &self.operations {
            match counts
                .iter_mut()
                .find(|(kind, _)| *kind == operation.kind())
            {
                Some((_, count)) => *count += 1,
                None => counts.push((operation.kind(), 1)),
            }
        }
        let detail = counts
            .iter()
            .map(|(kind, count)| format!("{kind} x{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        if detail.is_empty() {
            "0 operations".to_string()
        } else {
            format!("{} operations: {detail}", self.operations.len())
        }
    }
}

/// Mutable cell by name, reporting a missing cell with the layout name.
fn cell_mut<'a>(layout: &'a mut Layout, cell: &str) -> Result<&'a mut LayoutCell, String> {
    if !layout.cells.contains_key(cell) {
        return Err(format!(
            "cell '{cell}' does not exist in layout '{}'",
            layout.name
        ));
    }
    Ok(layout.cells.get_mut(cell).expect("cell checked above"))
}

/// Translates geometry with checked coordinate arithmetic.
fn translate(geometry: &Geometry, dx: i64, dy: i64) -> Result<Geometry, String> {
    fn shift(value: i64, delta: i64, axis: &str) -> Result<i64, String> {
        value
            .checked_add(delta)
            .ok_or_else(|| format!("coordinate overflow: {axis}={value} cannot move by {delta}"))
    }
    let point = |x: i64, y: i64| -> Result<(i64, i64), String> {
        Ok((shift(x, dx, "x")?, shift(y, dy, "y")?))
    };
    Ok(match geometry {
        Geometry::Rectangle(rect) => {
            let (min_x, min_y) = point(rect.min_x, rect.min_y)?;
            let (max_x, max_y) = point(rect.max_x, rect.max_y)?;
            Geometry::Rectangle(Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            })
        }
        Geometry::Path { points, width } => Geometry::Path {
            points: points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
            width: *width,
        },
        Geometry::Polygon(points) => Geometry::Polygon(
            points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
        ),
    })
}

/// Bounded summary of a stored layout: identity, revision, cells, layers.
pub(crate) fn layout_summary(layout: &Layout, revision: u64) -> String {
    format!(
        "{{\"name\":{},\"revision\":{revision},\"top\":{},\"cells\":{},\"layers\":{}}}",
        json_string(&layout.name),
        json_string(&layout.top),
        cells_json(layout),
        layers_json(layout)
    )
}

fn cells_json(layout: &Layout) -> String {
    json_array(layout.cells.values().take(MAX_CELLS).map(|cell| {
        format!(
            "{{\"name\":{},\"shapes\":{},\"instances\":{}}}",
            json_string(&cell.name),
            cell.shapes.len(),
            cell.instances.len()
        )
    }))
}

fn layers_json(layout: &Layout) -> String {
    let layers: BTreeSet<(u16, u16)> = layout
        .cells
        .values()
        .flat_map(|cell| &cell.shapes)
        .map(|shape| (shape.layer, shape.datatype))
        .collect();
    json_array(
        layers
            .iter()
            .take(MAX_LAYERS)
            .map(|(layer, datatype)| format!("{{\"layer\":{layer},\"datatype\":{datatype}}}")),
    )
}

/// Names kept from a list for a `layout.route` error message, bounded
/// at 64 entries (the MCP `bounded_names` rule in `tools.rs`; the CLI
/// walker this mirrors uses its own summary bound, which agrees for
/// lists of at most 16 names — the bound only shows in the tail).
fn route_bounded_names(names: &[String]) -> String {
    if names.is_empty() {
        return "none".to_string();
    }
    let mut shown: Vec<&str> = names.iter().take(64).map(String::as_str).collect();
    if names.len() > shown.len() {
        shown.push("...");
    }
    shown.join(", ")
}

/// Parses one optional positive-integer routing option (`width`,
/// `clearance`, `grid`): `None` when absent (the caller resolves the
/// workspace/default fallback, see [`resolve_layout_route_options`]),
/// an invalid-parameter message naming the field when the JSON value
/// is not an integer or not positive. Floats and strings are not
/// integers here.
fn layout_route_positive_option(arguments: &JsonValue, key: &str) -> Result<Option<i64>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(value) => match value.as_i64() {
            Some(number) if number > 0 => Ok(Some(number)),
            Some(number) => Err(format!(
                "layout.route '{key}' must be positive, found {number}"
            )),
            None => Err(format!("layout.route '{key}' requires a positive integer")),
        },
    }
}

/// Parses one optional non-negative-integer routing option (`viaCost`,
/// `ripup`): `None` when absent (the caller resolves the
/// workspace/default fallback, see [`resolve_layout_route_options`]),
/// an invalid-parameter message naming the field when the JSON value
/// is not an integer or is negative. Floats and strings are not
/// integers here.
fn layout_route_non_negative_option(
    arguments: &JsonValue,
    key: &str,
) -> Result<Option<i64>, String> {
    match arguments.get(key) {
        None => Ok(None),
        Some(value) => match value.as_i64() {
            Some(number) if number >= 0 => Ok(Some(number)),
            Some(number) => Err(format!(
                "layout.route '{key}' must be non-negative, found {number}"
            )),
            None => Err(format!(
                "layout.route '{key}' requires a non-negative integer"
            )),
        },
    }
}

/// One non-negative integer field of a workspace `routerOptions`
/// object, mirroring the GUI workspace parser's `router_option_u64`
/// wordings (prefixed with the workspace file path, as the GUI loader
/// and `technology.attached` name the file): a missing key is
/// `routerOptions is missing <key>`; a present value that is not a
/// non-negative integer (wrong type, float, negative, or beyond the
/// `i64` range the parser reads through) is
/// `routerOptions.<key> is not a non-negative integer`.
fn workspace_router_option_u64(value: &JsonValue, key: &str, path: &Path) -> Result<u64, String> {
    let field = value
        .get(key)
        .ok_or_else(|| format!("{}: routerOptions is missing {key}", path.display()))?;
    field
        .as_i64()
        .and_then(|number| u64::try_from(number).ok())
        .ok_or_else(|| {
            format!(
                "{}: routerOptions.{key} is not a non-negative integer",
                path.display()
            )
        })
}

/// Parses one workspace `routerOptions` object into typed routing
/// options, mirroring the GUI workspace parser's
/// `StoredRouterOptions::from_json` semantics and wordings (path
/// prefixed, as above):
///
/// * `width`, `clearance`, `viaCost` and `maxRipupIterations` are
///   required keys; a missing key is a named error.
/// * `grid` is the one exception: an absent `grid` key loads as the
///   documented default grid 50 (`DEFAULT_ROUTER_GRID` in the GUI
///   workspace parser; here [`ROUTE_DEFAULT_GRID_DBU`], the same
///   value), while a present-but-invalid `grid` is a named error
///   exactly like its siblings.
/// * Width, clearance and grid must be positive; via cost and rip-up
///   may be zero.
///
/// A non-object `routerOptions` value is `routerOptions is not an
/// object`. The key names are the workspace file's (`viaCost`,
/// `maxRipupIterations`), not the MCP argument names (`ripup`).
fn workspace_stored_router_options(
    value: &JsonValue,
    path: &Path,
) -> Result<LayoutRouteOptions, String> {
    if !matches!(value, JsonValue::Object(_)) {
        return Err(format!(
            "{}: routerOptions is not an object",
            path.display()
        ));
    }
    let width = workspace_router_option_u64(value, "width", path)?;
    let clearance = workspace_router_option_u64(value, "clearance", path)?;
    let grid = match value.get("grid") {
        None => ROUTE_DEFAULT_GRID_DBU as u64,
        Some(_) => workspace_router_option_u64(value, "grid", path)?,
    };
    let via_cost = workspace_router_option_u64(value, "viaCost", path)?;
    let ripup_iterations = workspace_router_option_u64(value, "maxRipupIterations", path)?;
    if width == 0 {
        return Err(format!(
            "{}: routerOptions.width must be positive",
            path.display()
        ));
    }
    if clearance == 0 {
        return Err(format!(
            "{}: routerOptions.clearance must be positive",
            path.display()
        ));
    }
    if grid == 0 {
        return Err(format!(
            "{}: routerOptions.grid must be positive",
            path.display()
        ));
    }
    // Values came through `as_i64`, so each fits an `i64`; the
    // conversions below can only fail on a platform where `usize` is
    // narrower than the parsed `u64`, reported with the same
    // not-a-non-negative-integer wording rather than truncating.
    let to_i64 = |key: &str, number: u64| -> Result<i64, String> {
        i64::try_from(number).map_err(|_| {
            format!(
                "{}: routerOptions.{key} is not a non-negative integer",
                path.display()
            )
        })
    };
    Ok(LayoutRouteOptions {
        width: to_i64("width", width)?,
        clearance: to_i64("clearance", clearance)?,
        grid: to_i64("grid", grid)?,
        via_cost: to_i64("viaCost", via_cost)?,
        ripup_iterations: usize::try_from(ripup_iterations).map_err(|_| {
            format!(
                "{}: routerOptions.maxRipupIterations is not a non-negative integer",
                path.display()
            )
        })?,
    })
}

/// The routing options remembered in the workspace session file
/// `<project>/.icstudio/workspace.json` (the same convention
/// `technology.attached` reads), or `None` when no file exists or the
/// file carries no `routerOptions` (absent or null).
///
/// Only the `routerOptions` key is extracted: `schemaVersion`, the
/// dock layout and the other session fields are not validated here,
/// so this never re-implements the GUI workspace parser (the
/// documented deviation `technology.attached` makes for its key).
/// A file that exists but cannot be read (other than not-found), is
/// not valid JSON, or is not a JSON object is a named error (the
/// `technology.attached` wordings: `cannot read '<path>': ...`,
/// `<path>: invalid workspace JSON: ...`, `<path>: workspace is not
/// an object` — the last deviates from the GUI parser, which would
/// name the missing `schemaVersion`); a present-but-malformed
/// `routerOptions` is the named error from
/// [`workspace_stored_router_options`]. The caller reports every
/// error here as `-32001` and routes nothing.
fn workspace_router_options(project: &Path) -> Result<Option<LayoutRouteOptions>, String> {
    let path = project.join(".icstudio").join("workspace.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!("cannot read '{}': {error}", path.display()));
        }
    };
    let value = parse(&text)
        .map_err(|error| format!("{}: invalid workspace JSON: {error}", path.display()))?;
    if !matches!(value, JsonValue::Object(_)) {
        return Err(format!("{}: workspace is not an object", path.display()));
    }
    match value.get("routerOptions") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => Ok(Some(workspace_stored_router_options(other, &path)?)),
    }
}

/// One `u16` field (`layer` or `datatype`) of a workspace
/// `lswActiveLayer` object, mirroring
/// [`workspace_router_option_u64`]'s wordings (path-prefixed, as
/// there): a missing key is `lswActiveLayer is missing <key>`; a
/// present value that is not a non-negative integer (wrong type,
/// float, negative) is `lswActiveLayer.<key> is not a non-negative
/// integer`; a non-negative integer above the `u16` range echoes the
/// value (`lswActiveLayer.<key> exceeds the u16 range: <value>`),
/// including an integer too large for `i64`, whose raw source text
/// is echoed (the platform reader keeps the exact number text).
fn workspace_lsw_active_layer_u16(
    value: &JsonValue,
    key: &str,
    path: &Path,
) -> Result<u16, String> {
    let field = value
        .get(key)
        .ok_or_else(|| format!("{}: lswActiveLayer is missing {key}", path.display()))?;
    let JsonValue::Number(raw) = field else {
        return Err(format!(
            "{}: lswActiveLayer.{key} is not a non-negative integer",
            path.display()
        ));
    };
    match field.as_i64() {
        Some(number) if number >= 0 => u16::try_from(number).map_err(|_| {
            format!(
                "{}: lswActiveLayer.{key} exceeds the u16 range: {number}",
                path.display()
            )
        }),
        // An integer with no `i64` representation is above the range
        // too and echoes that text; a float/exponent source is not an
        // integer at all, and a negative integer (in range or not) is
        // the shared not-a-non-negative-integer case.
        None if !raw.starts_with('-') && raw.bytes().all(|byte| byte.is_ascii_digit()) => {
            Err(format!(
                "{}: lswActiveLayer.{key} exceeds the u16 range: {raw}",
                path.display()
            ))
        }
        _ => Err(format!(
            "{}: lswActiveLayer.{key} is not a non-negative integer",
            path.display()
        )),
    }
}

/// The LSW-active layer pair recorded in the workspace session file
/// `<project>/.icstudio/workspace.json` (`lswActiveLayer:
/// {"layer":<u16>,"datatype":<u16>}`), or `None` when no file exists
/// or the file carries no `lswActiveLayer` (absent or null).
///
/// Extraction-only, mirroring [`workspace_router_options`] and
/// `technology.attached`: only the `lswActiveLayer` key is read
/// (`schemaVersion`, the dock layout and the other session fields
/// are not validated here), and extra keys inside the
/// `lswActiveLayer` object are ignored (the `routerOptions`
/// precedent: only the named fields are extracted). A file that
/// exists but cannot be read (other than not-found), is not valid
/// JSON, or is not a JSON object is a named error with the same
/// wordings as [`workspace_router_options`]
/// (`cannot read '<path>': ...`, `<path>: invalid workspace JSON:
/// ...`, `<path>: workspace is not an object`); a present-but-malformed
/// `lswActiveLayer` (non-object, a missing `layer`/`datatype`, or a
/// field that is not a non-negative integer in the `u16` range) is
/// the named error from [`workspace_lsw_active_layer_u16`] (a
/// non-object value is `lswActiveLayer is not an object`). The
/// caller reports every error here as `-32001` and routes nothing,
/// and only consults this session rung when no explicit `layer`
/// argument was given.
fn workspace_lsw_active_layer(project: &Path) -> Result<Option<LayoutRouteLayerSelection>, String> {
    let path = project.join(".icstudio").join("workspace.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!("cannot read '{}': {error}", path.display()));
        }
    };
    let value = parse(&text)
        .map_err(|error| format!("{}: invalid workspace JSON: {error}", path.display()))?;
    if !matches!(value, JsonValue::Object(_)) {
        return Err(format!("{}: workspace is not an object", path.display()));
    }
    match value.get("lswActiveLayer") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => {
            if !matches!(other, JsonValue::Object(_)) {
                return Err(format!(
                    "{}: lswActiveLayer is not an object",
                    path.display()
                ));
            }
            Ok(Some(LayoutRouteLayerSelection::SessionPair(
                workspace_lsw_active_layer_u16(other, "layer", &path)?,
                workspace_lsw_active_layer_u16(other, "datatype", &path)?,
            )))
        }
    }
}

/// Resolves the five `layout.route` options per field:
/// explicit MCP argument, else the workspace session `routerOptions`
/// (when present and valid), else the built-in CLI/GUI defaults
/// (width 20, clearance 20, grid 50, viaCost 50, ripup 0).
///
/// The workspace file is consulted on every call (after argument
/// validation and the active-project check): a present
/// `routerOptions` is validated atomically with the GUI parser's
/// discipline (see [`workspace_stored_router_options`]) even when
/// every option is explicit, so one malformed field fails the call
/// instead of being silently ignored — explicit arguments override
/// the stored *values*, not their validation (mirroring the CLI
/// `layout route` resolution). The absent-`grid` default is the
/// sole exception to the all-or-nothing object parse.
fn resolve_layout_route_options(
    project: &Path,
    width: Option<i64>,
    clearance: Option<i64>,
    grid: Option<i64>,
    via_cost: Option<i64>,
    ripup_iterations: Option<usize>,
) -> Result<LayoutRouteOptions, String> {
    let defaults = LayoutRouteOptions {
        width: ROUTE_DEFAULT_WIDTH_DBU,
        clearance: ROUTE_DEFAULT_CLEARANCE_DBU,
        grid: ROUTE_DEFAULT_GRID_DBU,
        via_cost: ROUTE_DEFAULT_VIA_COST,
        ripup_iterations: ROUTE_DEFAULT_RIPUP_ITERATIONS,
    };
    let stored = workspace_router_options(project)?;
    let fallback = stored.unwrap_or(defaults);
    Ok(LayoutRouteOptions {
        width: width.unwrap_or(fallback.width),
        clearance: clearance.unwrap_or(fallback.clearance),
        grid: grid.unwrap_or(fallback.grid),
        via_cost: via_cost.unwrap_or(fallback.via_cost),
        ripup_iterations: ripup_iterations.unwrap_or(fallback.ripup_iterations),
    })
}

/// The effective technology name for `layout_name`, resolved by the
/// shared [`effective_technology_for_layout`] helper with the
/// precedence: per-layout sidecar ([`LayoutStore::technology`])
/// first, then the per-cell registry assignment for a cell the
/// layout is view-linked from, then the per-library registry
/// assignment for a library the layout is view-linked from, then
/// the workspace-session attachment ([`attached_technology_name`]),
/// then `None` when no rung records one. An unlinked layout (or one
/// whose linked libraries/cells are stale or unassigned) skips the
/// cell and library rungs silently and falls through to the
/// workspace attachment.
///
/// This is the MCP loader around the helper: it supplies the
/// authoritative project, the view links, the library-technology
/// registry, and the already-extracted workspace name. The
/// snapshot-absent decision is load-bearing for the route/DRC
/// surfaces: `layout.route` (and `drc.run`) operate on active
/// projects that may have stored layouts without ever having had
/// a project snapshot (`<active>/.icstudio/project.icst`
/// absent), so an absent snapshot file supplies an empty
/// placeholder project (no libraries, which is all the helper
/// reads from it) and the library rung simply finds nothing —
/// it must never fail the call. A present-but-malformed snapshot
/// is instead the snapshot loader's named error verbatim
/// (`-32001`), as are malformed view-links and registry files.
/// Those library-rung inputs are loaded before the helper runs.
///
/// A corrupt sidecar (non-UTF-8 content, or content that is not a
/// valid technology name) is the helper's `Sidecar` error, whose
/// `Display` is the store wording verbatim, and NEVER falls back
/// to a lower rung: the sidecar is authoritative once
/// present-but-broken, exactly as a present sidecar naming a
/// deleted technology is the store-open error in
/// [`effective_layout_technology_library`] and never falls back
/// either. An ambiguous cell rung (the layout linked from cells
/// with different assigned technologies) or library rung (the
/// layout linked from libraries with different assigned
/// technologies) is likewise a named error with no fallback past
/// that rung. A
/// malformed workspace session keeps its previous place in the
/// precedence: the extraction error is held back while the helper
/// runs (with no workspace name), so a sidecar or library name
/// still wins over it exactly as before, and it surfaces verbatim
/// only when no higher rung supplied a name. Callers report every
/// error here as `-32001` and route/run nothing. The cell rung is
/// internal to the shared helper, so `layout.route` consumers inherit
/// it automatically (sidecar > cell > library > workspace).
pub(crate) fn effective_technology_name(
    active: &Path,
    layout_name: &str,
) -> Result<Option<String>, String> {
    // Library-rung inputs. A missing snapshot file is the
    // snapshot-absent case documented above: an empty placeholder
    // project (the helper reads only its `libraries`) so the rung
    // skips silently instead of failing a snapshot-less project.
    // A present snapshot loads through the transactional service,
    // the `project.inspect` / library-tools precedent, and any
    // failure (malformed snapshot included) is named verbatim.
    let project = if ProjectStore::snapshot_path(active).is_file() {
        let snapshot = TransactionalProjectService::open(active)
            .map(|service| service.snapshot())
            .map_err(|error| error.to_string())?;
        Project {
            id: snapshot.project_id,
            name: snapshot.name,
            revision: snapshot.revision,
            libraries: snapshot.libraries,
        }
    } else {
        Project {
            id: ObjectId::ZERO,
            name: String::new(),
            revision: Revision::ZERO,
            libraries: BTreeMap::new(),
        }
    };
    let view_links = ViewLinks::load(active).map_err(|error| error.to_string())?;
    let registry = LibraryTechnologies::load(active).map_err(|error| error.to_string())?;
    // The workspace extraction error is deferred (see the docs):
    // it is passed to neither rung as a name, and surfaces only
    // when the helper resolves nothing above the workspace rung.
    let workspace = attached_technology_name(active);
    let workspace_name = workspace.clone().ok().flatten();
    match effective_technology_for_layout(
        active,
        layout_name,
        &project,
        &view_links,
        &registry,
        workspace_name.as_deref(),
    ) {
        Ok(Some(name)) => Ok(Some(name)),
        Ok(None) => match workspace {
            Ok(_) => Ok(None),
            Err(message) => Err(message),
        },
        Err(error) => Err(error.to_string()),
    }
}

/// Loads the effective technology's LEF library for one call that
/// opts in to it (`drc.run` only by an explicit
/// `rulesFromAttached:true`), or `None` when nothing is attached.
/// `layout.route` does NOT load through this helper: it loads
/// through [`effective_route_technology`], which shares this name
/// resolution and the same LEF opening, and adds the canonical
/// `icstudio_pdk::Technology` rung below. The `drc.run` caller
/// invokes this AFTER the active-project check and the
/// stored-layout load, only on that explicit opt-in. The name
/// resolves by per-layout sidecar >
/// per-cell registry > per-library registry > workspace attachment
/// precedence ([`effective_technology_name`]): a corrupt sidecar or
/// an ambiguous cell or library rung is its named error and never
/// falls back,
/// and an attached-but-deleted (or otherwise unopenable) technology
/// is the store's named error (for a deleted name, `unknown
/// technology '<name>'`, as on the `layout.import` DEF fallback),
/// likewise with no fallback. Callers report either as `-32001`;
/// `drc.run` then compiles and runs nothing.
/// The library is loaded once per call here, before any deck is
/// generated. No output member records which rung supplied the
/// library.
pub(crate) fn effective_layout_technology_library(
    active: &Path,
    layout_name: &str,
) -> Result<Option<LefLibrary>, String> {
    let Some(name) = effective_technology_name(active, layout_name)? else {
        return Ok(None);
    };
    TechnologyStore::open(active, &name)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// File extension of the canonical-technology sibling consulted by
/// [`effective_route_technology`]: `<name>.ictech` next to the LEF
/// store's `<name>.lef` in the same technology directory
/// ([`TechnologyStore::root`]), holding
/// [`icstudio_pdk::PdkCodec`] text. This names the one sibling
/// location `layout.route` reads; the sole writer on this surface
/// is `technology.canonicalize` (in `technology.rs`), which derives
/// the path identically (the store's `<name>.lef` path with the
/// extension swapped), so writer and this loader agree by
/// construction. The loader itself remains read-only.
pub(crate) const CANONICAL_TECHNOLOGY_EXTENSION: &str = "ictech";

/// The effective attached technology of one `layout.route`
/// invocation, in the precedence the handler documents: an attached
/// LEF library (the `<name>.lef` opened by
/// [`TechnologyStore::open`]) wins, and only when no LEF file is
/// stored under the effective name does the canonical
/// [`icstudio_pdk::Technology`] sibling (`<name>.ictech`,
/// [`CANONICAL_TECHNOLOGY_EXTENSION`]) apply.
#[derive(Debug)]
enum EffectiveRouteTechnology {
    Lef(LefLibrary),
    Canonical(icstudio_pdk::Technology),
}

impl EffectiveRouteTechnology {
    fn borrowed(&self) -> LayoutRouteAttachedTechnology<'_> {
        match self {
            EffectiveRouteTechnology::Lef(library) => LayoutRouteAttachedTechnology::Lef(library),
            EffectiveRouteTechnology::Canonical(technology) => {
                LayoutRouteAttachedTechnology::Canonical(technology)
            }
        }
    }
}

/// Borrowed view of [`EffectiveRouteTechnology`] handed to
/// [`execute_layout_route`]: exactly one rung is ever present, so
/// the LEF and canonical refinements can never both apply.
#[derive(Debug, Clone, Copy)]
enum LayoutRouteAttachedTechnology<'a> {
    Lef(&'a LefLibrary),
    Canonical(&'a icstudio_pdk::Technology),
}

/// The effective route technology for layout `layout_name`:
/// [`effective_technology_name`] resolved once, then, for that one
/// name, LEF before canonical:
///
/// * `<name>.lef` present in the technology store: opened exactly
///   as [`effective_layout_technology_library`] opens it (parse/read
///   failures propagate verbatim, and the canonical sibling is NOT
///   consulted -- a corrupt LEF never falls back, and a garbage
///   sibling beside a valid LEF is never read).
/// * no `<name>.lef`: the canonical sibling `<name>.ictech` in the
///   same store directory, when present, is read and decoded with
///   [`icstudio_pdk::PdkCodec::deserialize`]. A read failure is the
///   named `cannot read canonical technology '<path>': ...`
///   failure and a decode failure is the PDK wording verbatim,
///   both reported by the caller as `-32001` with nothing routed.
///   The technology name recorded inside the file is not required
///   to equal the store name: routing matches layers by their
///   stored GDS pairs, so the file's own name is inert here.
/// * neither file: the store's named `unknown technology '<name>'`
///   error, byte-identical to the LEF-only load. An
///   attached-but-deleted technology therefore still errors and
///   never falls back to a lower rung or to legacy routing.
///
/// `None` when no effective name attaches at any rung (the legacy
/// synthesized stack). Which rung supplied the name (sidecar,
/// linked cell/library registry, or workspace `attachedTechnology`)
/// does not change the LEF-before-canonical file order; the
/// workspace attachment is simply the common case. This is the
/// MCP-local mirror of the CLI `effective_route_technology`
/// loader, with the MCP `-32001` string error shape in place of
/// the CLI error type: the `layout.route` caller invokes it after
/// the active-project check and after
/// [`resolve_layout_route_options`] (and the `lswActiveLayer`
/// session rung), so the established option-resolution precedence
/// is unchanged.
fn effective_route_technology(
    active: &Path,
    layout_name: &str,
) -> Result<Option<EffectiveRouteTechnology>, String> {
    let Some(name) = effective_technology_name(active, layout_name)? else {
        return Ok(None);
    };
    // `TechnologyStore::path` validates the name and yields the
    // `<name>.lef` location; the canonical sibling is that path
    // with the extension swapped, so both files share the one
    // validated stem (names containing dots keep their stem).
    let lef_path = TechnologyStore::path(active, &name).map_err(|error| error.to_string())?;
    if lef_path.exists() {
        return Ok(Some(EffectiveRouteTechnology::Lef(
            TechnologyStore::open(active, &name).map_err(|error| error.to_string())?,
        )));
    }
    let canonical_path = lef_path.with_extension(CANONICAL_TECHNOLOGY_EXTENSION);
    if canonical_path.exists() {
        let text = std::fs::read_to_string(&canonical_path).map_err(|error| {
            format!(
                "cannot read canonical technology '{}': {error}",
                canonical_path.display()
            )
        })?;
        let technology =
            icstudio_pdk::PdkCodec::deserialize(&text).map_err(|error| error.to_string())?;
        return Ok(Some(EffectiveRouteTechnology::Canonical(technology)));
    }
    // Neither file is stored under this name: surface the LEF
    // store's named unknown-technology error unchanged.
    match TechnologyStore::open(active, &name) {
        Ok(library) => Ok(Some(EffectiveRouteTechnology::Lef(library))),
        Err(error) => Err(error.to_string()),
    }
}

/// Parses the optional `layer` selection: absent when not given, an
/// invalid-parameter message naming the field when the JSON value is
/// not a string or not `N`/`N/D` with non-negative integer layer and
/// datatype.
fn layout_route_layer_option(
    arguments: &JsonValue,
) -> Result<Option<LayoutRouteLayerSelection>, String> {
    match arguments.get("layer") {
        None => Ok(None),
        Some(value) => match value.as_str() {
            Some(text) => parse_layout_route_layer(text).map(Some).map_err(|_| {
                format!(
                    "layout.route 'layer' requires LAYER[/DATATYPE] with non-negative \
                     integer layer and datatype, found '{text}'"
                )
            }),
            None => Err("layout.route 'layer' must be a string".to_string()),
        },
    }
}

/// Routes and commits one `layout.route` invocation over the active
/// project (see the `layout.route` handler for the surface). This is a
/// documented mirror of the CLI `execute_layout_route` walker and
/// semantics:
///
/// - Association mirrors the GUI cross-probe name-based association:
///   a flattened shape belongs to schematic net `N` exactly when `N`
///   is one of its hierarchy labels — every instance name on its path
///   from the top cell plus its leaf (defining) cell name
///   ([`FlatRouteShape::has_label`]). Terminals are the distinct
///   centres of the associated shapes snapped to the routing grid, in
///   `ShapeKey` order (instance path, then shape index), deduplicated
///   in first-seen order; a net needs at least two distinct snapped
///   centres to be attempted.
/// - The flatten walk mirrors the CLI walker exactly: shapes in source
///   order, then instances in source order depth-first, composing the
///   eight GDS `STRANS` transforms exactly (signed-permutation affine
///   in `i128`, [`RouteAffine`]), stopping at
///   [`ROUTE_FLATTEN_MAX_DEPTH`] (top cell depth 0) and silently
///   stopping once either [`ROUTE_FLATTEN_MAX_SHAPES`] budget
///   (considered shape occurrences or cell visits) is exhausted.
///   No viewport clips shapes away, and only each shape's
///   unclipped top-cell centre is kept ([`route_shape_center`]).
/// - `--all` candidates are the schematic's pin-terminal nets
///   (non-empty stored instance terminals), wire nets (a wire's first
///   non-empty endpoint terminal) and label nets — the CLI candidate
///   sources read from the IR, with the same documented divergences
///   (unnamed-endpoint wires contribute nothing; port names count only
///   when they also occur in one of those three sources). Single mode
///   (`net`) is not checked against the schematic's nets: association
///   is purely by labels.
/// - Stack derivation follows the GUI rules, with the optional
///   `layer` selection: `layer` given (a bare layer number resolved
///   to the smallest datatype present for it, or an exact
///   `layer/datatype` pair) becomes `stack[0]`, the remainder
///   following the GUI rules over every distinct pair present in the
///   layout ([`layout_route_stack`]); absent `layer`, a
///   workspace-session `lswActiveLayer` pair (resolved by the caller
///   into `selected_layer` as a session selection, see
///   [`workspace_lsw_active_layer`]) becomes `stack[0]` as an exact
///   pair; absent both, `stack[0]` is the `(layer, datatype)` pair
///   of the first terminal shape (in attempted-net order, then
///   `ShapeKey` order), which is the documented divergence from the
///   GUI LSW choice and remains only in that case. A selected layer
///   number (or, for an explicit or session pair, that exact pair)
///   absent from the layout is a named `-32001` error (with session
///   provenance for a session pair) and nothing is routed or
///   written. The
///   stack-to-options conversion mirrors the CLI/GUI conversion
///   ([`layout_route_router_options`]). When the caller loaded an
///   attached technology (see [`effective_route_technology`]),
///   exactly one rung refines this derived stack: an attached LEF
///   library's preferred directions replace the alternation at each
///   stack index where present (including `stack[0]`; `None` keeps
///   the alternation), its CUT-derived via sizes replace the
///   synthesized via size for each adjacent pair where present
///   (the via spacing stays the typed clearance), and its
///   per-layer `WIDTH`/`SPACING` values (scaled at the layout's
///   exact integer DBU-per-micron, see
///   [`layout_route_attached_dbu_per_micron`]) set each stack
///   entry's `width`/`clearance` override where present (`None`
///   keeps the typed global); a canonical-only attachment refines
///   directions/widths/clearances the same way through
///   [`apply_layout_route_canonical_overrides`] /
///   [`apply_layout_route_canonical_widths_clearances`] with via
///   sizes always synthesized (`None`: no CUT geometry in the
///   canonical type). Stack derivation itself (membership, order,
///   cap, active-first) is unchanged by either rung, and no extra
///   output member records the refinement. With no attached
///   technology the stack and options are the legacy ones, byte
///   for byte, and the layout's DBU-per-micron is never derived
///   (a non-integer-DBU layout routes exactly as before).
/// - The router's copy of the top cell holds the top cell's shapes on
///   stack layers, excluding every attempted net's terminal shapes
///   defined in the top cell. All successful segments are appended to
///   the top cell in one revision-checked save at the revision `open`
///   returned: a stale revision is a named `-32001` error carrying the
///   store wording and nothing is written. Partial success under
///   `all:true` still commits its successes in that one revision; zero
///   successes commit nothing.
///
/// Returns the CLI-identical JSON summary on success, or the complete
/// `-32001` message on failure.
fn execute_layout_route(
    project: &Path,
    layout_name: &str,
    schematic_name: &str,
    net: Option<&str>,
    options: &LayoutRouteOptions,
    selected_layer: Option<LayoutRouteLayerSelection>,
    attached: Option<LayoutRouteAttachedTechnology<'_>>,
) -> Result<String, String> {
    // Same named error as the CLI `layout route` for an unknown layout,
    // then the revision-checked open the commit is based on.
    let available = LayoutStore::list(project).map_err(|error| error.to_string())?;
    if !available.iter().any(|candidate| candidate == layout_name) {
        return Err(format!(
            "unknown layout '{layout_name}'; available: {}",
            route_bounded_names(&available)
        ));
    }
    let (mut layout, opened_revision) =
        LayoutStore::open(project, layout_name).map_err(|error| error.to_string())?;
    // Attached per-layer width/clearance scaling (either rung)
    // needs the layout's exact integer DBU-per-micron, derived only
    // when a technology is attached (the caller loaded it once,
    // after option resolution): a non-integer derivation is the
    // named `-32001` here, before any net is routed or written.
    // With no attached technology this is `None` without touching
    // the layout's DBU, so absent-attachment routing (including
    // non-integer-DBU layouts) is unchanged.
    let attached_dbu_per_micron = match attached {
        Some(LayoutRouteAttachedTechnology::Lef(library)) => {
            layout_route_attached_dbu_per_micron(&layout, Some(library))?
        }
        Some(LayoutRouteAttachedTechnology::Canonical(_)) => {
            Some(layout_dbu_per_micron(&layout).map_err(|error| error.to_string())?)
        }
        None => None,
    };
    // Same named error as the CLI `open_stored_schematic` for an unknown
    // schematic: name it and list what exists.
    let available = SchematicStore::list(project).map_err(|error| error.0)?;
    if !available
        .iter()
        .any(|candidate| candidate == schematic_name)
    {
        return Err(format!(
            "unknown schematic '{schematic_name}'; available: {}",
            route_bounded_names(&available)
        ));
    }
    let schematic = SchematicStore::open(project, schematic_name).map_err(|error| error.0)?;

    let flat = flatten_route_shapes(&layout);
    let candidates: BTreeSet<String> = match net {
        Some(net) => BTreeSet::from([net.to_string()]),
        None => layout_route_candidate_nets(&schematic),
    };
    if net.is_none() && candidates.is_empty() {
        return Err(format!(
            "layout route: no schematic net is known in schematic '{schematic_name}' \
             (no pin-terminal, wire, or label nets to associate with layout shapes)"
        ));
    }
    let enumeration = enumerate_layout_route_nets(&flat, &layout.top, &candidates, options.grid);
    if enumeration.attempted.is_empty() {
        if let Some(net) = net {
            let found = layout_route_net_terminal_count(&flat, net, options.grid);
            return Err(format!(
                "layout route: net '{net}': fewer than two distinct associated shape \
                 centres in layout '{layout_name}' (found {found})"
            ));
        }
        if enumeration.skipped.is_empty() {
            return Err(format!(
                "layout route: no associated nets in layout '{layout_name}' \
                 (no candidate net names a layout shape)"
            ));
        }
        let shown = enumeration
            .skipped
            .iter()
            .take(MAX_ROUTE_ALL_FAILED_NAMES)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra =
            enumeration.skipped.len() - MAX_ROUTE_ALL_FAILED_NAMES.min(enumeration.skipped.len());
        let more = if extra > 0 {
            format!(", +{extra} more")
        } else {
            String::new()
        };
        return Err(format!(
            "layout route: no associated nets with at least two distinct shape centres \
             in top cell '{}' (skipped {}: {shown}{more})",
            layout.top,
            enumeration.skipped.len()
        ));
    }

    // Stack derivation (see the method docs): `layer` when given
    // supplies the selected-first pair, else a caller-resolved
    // workspace-session pair does; otherwise the first terminal
    // shape of the first attempted net supplies the fallback pair.
    let first_shape = &flat[enumeration.attempted[0].shape_indices[0]];
    let fallback_active = (first_shape.layer, first_shape.datatype);
    let mut stack = layout_route_stack(&layout, selected_layer, fallback_active)?;
    let active = (stack[0].layer, stack[0].datatype);
    // Attachment refinement (loaded once by the caller, before any
    // net is routed): exactly one rung applies. An attached LEF
    // library refines through the LEF helpers precisely as before
    // (directions replace the alternation where the LEF has
    // evidence, per-layer widths/clearances set the stack
    // overrides where the LEF has `WIDTH`/`SPACING`, and the
    // returned CUT via sizes replace the synthesized size per
    // adjacent pair in the conversion below); a canonical-only
    // attachment refines directions/widths/clearances from the
    // canonical technology with via sizes left synthesized; no
    // attachment leaves every synthesized value untouched. Typed
    // globals are untouched by either rung.
    let via_sizes = match attached {
        Some(LayoutRouteAttachedTechnology::Lef(library)) => {
            layout_route_apply_attached_overrides(&mut stack, Some(library))
        }
        Some(LayoutRouteAttachedTechnology::Canonical(technology)) => {
            apply_layout_route_canonical_overrides(&mut stack, Some(technology))
        }
        None => layout_route_apply_attached_overrides(&mut stack, None),
    };
    match attached {
        Some(LayoutRouteAttachedTechnology::Lef(library)) => {
            layout_route_apply_attached_widths_clearances(
                &mut stack,
                Some(library),
                attached_dbu_per_micron,
            );
        }
        Some(LayoutRouteAttachedTechnology::Canonical(technology)) => {
            apply_layout_route_canonical_widths_clearances(&mut stack, Some(technology), &layout)?;
        }
        None => {
            layout_route_apply_attached_widths_clearances(&mut stack, None, attached_dbu_per_micron)
        }
    }
    let router_options = layout_route_router_options(active, &stack, options, &via_sizes);

    let top_cell = layout.cells.get(&layout.top).ok_or_else(|| {
        format!(
            "layout route: top cell '{}' does not exist in layout '{layout_name}'",
            layout.top
        )
    })?;
    let stack_layers: BTreeSet<u16> = stack.iter().map(|entry| entry.layer).collect();
    let mut terminal_top_indices: BTreeSet<usize> = BTreeSet::new();
    for attempted in &enumeration.attempted {
        terminal_top_indices.extend(attempted.top_shape_indices.iter().copied());
    }
    let mut router_cell = top_cell.clone();
    router_cell.shapes = top_cell
        .shapes
        .iter()
        .enumerate()
        .filter(|(index, shape)| {
            stack_layers.contains(&shape.layer) && !terminal_top_indices.contains(index)
        })
        .map(|(_, shape)| shape.clone())
        .collect();

    let nets: Vec<Vec<(i64, i64)>> = enumeration
        .attempted
        .iter()
        .map(|attempted| attempted.terminals.clone())
        .collect();
    let batch = route_nets(&router_cell, &nets, &router_options);

    let mut routed: Vec<String> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut shapes: Vec<LayoutShape> = Vec::new();
    for (index, attempted) in enumeration.attempted.iter().enumerate() {
        match batch.routes.get(&index) {
            Some(result) if !result.segments.is_empty() => {
                routed.push(attempted.name.clone());
                shapes.extend(result.segments.iter().cloned());
            }
            Some(_) => failed.push((
                attempted.name.clone(),
                "router produced no segments".to_string(),
            )),
            None => {
                let reason = batch
                    .unrouted
                    .iter()
                    .find(|unrouted| unrouted.net_index == index)
                    .map_or_else(
                        || "router produced no route".to_string(),
                        |unrouted| unrouted.reason.to_string(),
                    );
                failed.push((attempted.name.clone(), reason));
            }
        }
    }
    if routed.is_empty() {
        // Zero successes commit nothing. Single mode names the net and
        // its router reason; `all:true` reports the bounded summary.
        if let Some(net) = net {
            let reason = failed
                .first()
                .map(|(_, reason)| reason.clone())
                .unwrap_or_else(|| "router produced no route".to_string());
            return Err(format!("layout route: net '{net}': {reason}"));
        }
        return Err(layout_route_all_summary(
            0,
            enumeration.attempted.len(),
            &failed,
            enumeration.skipped.len(),
        ));
    }

    let shapes_added = shapes.len();
    let revision = commit_layout_route(project, opened_revision, &mut layout, &shapes)?;
    let outcome = LayoutRouteOutcome {
        routed,
        failed,
        skipped: enumeration.skipped,
        revision,
        shapes_added,
    };
    Ok(layout_route_json(
        layout_name,
        schematic_name,
        net,
        &outcome,
    ))
}

/// Appends `shapes` to the top cell of `layout` and saves it at
/// `expected_revision` through [`LayoutStore::save_at`]: exactly one
/// new revision on success; a stale revision is the store's named
/// `revision conflict: expected N, current M` error and nothing is
/// written (the append happened only in this in-memory copy, which the
/// caller discards on error).
fn commit_layout_route(
    project: &Path,
    expected_revision: u64,
    layout: &mut Layout,
    shapes: &[LayoutShape],
) -> Result<u64, String> {
    let top = layout.top.clone();
    let cell = layout.cells.get_mut(&top).ok_or_else(|| {
        format!(
            "layout route: top cell '{top}' does not exist in layout '{}'",
            layout.name
        )
    })?;
    cell.shapes.extend(shapes.iter().cloned());
    LayoutStore::save_at(project, expected_revision, layout).map_err(|error| error.to_string())
}

/// The zero-success `all:true` summary with a CLI prefix:
/// routed/attempted counts, the failed nets bounded to
/// [`MAX_ROUTE_ALL_FAILED_NAMES`] entries (`name (reason)`, plus a
/// `+N more` count), and the skipped-net count when any were skipped.
fn layout_route_all_summary(
    routed: usize,
    attempted: usize,
    failed: &[(String, String)],
    skipped: usize,
) -> String {
    let mut summary = format!("layout route: routed {routed} of {attempted} nets");
    if !failed.is_empty() {
        let shown = failed
            .iter()
            .take(MAX_ROUTE_ALL_FAILED_NAMES)
            .map(|(name, reason)| format!("{name} ({reason})"))
            .collect::<Vec<_>>()
            .join(", ");
        summary.push_str(&format!("; failed: {shown}"));
        let extra = failed.len().saturating_sub(MAX_ROUTE_ALL_FAILED_NAMES);
        if extra > 0 {
            summary.push_str(&format!(", +{extra} more"));
        }
    }
    if skipped > 0 {
        summary.push_str(&format!(
            "; skipped {skipped} net(s) with fewer than two distinct associated shape centres"
        ));
    }
    summary
}

/// The one bounded JSON summary of a successful `layout.route` (the
/// CLI-identical shape): `net` only in single-net mode, `failed`
/// capped at [`ROUTE_MAX_FAILED_ENTRIES`] entries.
fn layout_route_json(
    layout_name: &str,
    schematic_name: &str,
    net: Option<&str>,
    outcome: &LayoutRouteOutcome,
) -> String {
    let routed = outcome
        .routed
        .iter()
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let failed = outcome
        .failed
        .iter()
        .take(ROUTE_MAX_FAILED_ENTRIES)
        .map(|(net, error)| {
            format!(
                "{{\"net\":{},\"error\":{}}}",
                json_string(net),
                json_string(error)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let skipped = outcome
        .skipped
        .iter()
        .map(|name| json_string(name))
        .collect::<Vec<_>>()
        .join(",");
    let net_member = match net {
        Some(net) => format!(",\"net\":{}", json_string(net)),
        None => String::new(),
    };
    let mode = if net.is_some() { "net" } else { "all" };
    format!(
        "{{\"layout\":{},\"schematic\":{},\"mode\":{}{},\"routed\":[{}],\"failed\":[{}],\"skipped\":[{}],\"revision\":{},\"shapesAdded\":{}}}",
        json_string(layout_name),
        json_string(schematic_name),
        json_string(mode),
        net_member,
        routed,
        failed,
        skipped,
        outcome.revision,
        outcome.shapes_added,
    )
}

/// One flattened layout shape for routing: its identity (instance
/// path plus shape index inside its defining cell — the GUI
/// `ShapeKey`), its defining cell, its layer/datatype, and its centre
/// in top-cell coordinates ([`route_shape_center`]).
struct FlatRouteShape {
    instance_path: Vec<String>,
    shape_index: usize,
    defining_cell: String,
    layer: u16,
    datatype: u16,
    center: (i64, i64),
}

impl FlatRouteShape {
    /// Cross-probe label test for net `net` (see
    /// [`execute_layout_route`]): the net name is one of the instance
    /// names on the path, or the defining (leaf) cell name.
    fn has_label(&self, net: &str) -> bool {
        self.instance_path.iter().any(|name| name == net) || self.defining_cell == net
    }
}

/// One candidate net `layout.route` attempts: its name, the distinct
/// snapped shape centres routing uses as terminals (first-seen order
/// in `ShapeKey` order), the indices of its shapes in the flattened
/// list, and the shape indices (inside the top cell) of its terminal
/// shapes defined directly in the top cell.
struct AssociatedLayoutRouteNet {
    name: String,
    terminals: Vec<(i64, i64)>,
    shape_indices: Vec<usize>,
    top_shape_indices: Vec<usize>,
}

/// Partition of the candidate nets into the ones routing attempts
/// (ascending net-name order) and the associated nets it skips
/// (matching shapes but fewer than two distinct snapped centres).
struct LayoutRouteEnumeration {
    attempted: Vec<AssociatedLayoutRouteNet>,
    skipped: Vec<String>,
}

/// Flattens `layout` from its top cell for routing association.
///
/// Mirrors the CLI flatten walker exactly: shapes are visited in
/// source order, then instances in source order depth-first,
/// composing the eight GDS `STRANS` transforms exactly
/// (signed-permutation affine, no floating point), and the walk stops
/// descending at [`ROUTE_FLATTEN_MAX_DEPTH`] (top cell depth 0) and
/// stops emitting/descending once either
/// [`ROUTE_FLATTEN_MAX_SHAPES`] budget (considered shapes or
/// cell visits) is exhausted. There is no viewport, so no shape
/// is clipped away; only each shape's unclipped top-cell centre
/// is kept.
fn flatten_route_shapes(layout: &Layout) -> Vec<FlatRouteShape> {
    flatten_route_shapes_with_cap(layout, ROUTE_FLATTEN_MAX_SHAPES)
}

/// [`flatten_route_shapes`] with an explicit cap, so unit tests
/// can exercise the cap with a small value instead of building a
/// fixture with more than 1_000_000 units of flattening work.
/// `max_shapes` bounds each of the two counters separately (see
/// [`ROUTE_FLATTEN_MAX_SHAPES`]), and the visit order is
/// unchanged: shapes are emitted in deterministic
/// source/depth-first order until either budget exhausts, after
/// which the walk silently stops emitting/pushing and stops
/// descending (shapes at or beyond the cut are simply absent,
/// with no truncated signal, mirroring the depth cap). The entry
/// and before-descent checks test both budgets, while the
/// before-shape check tests only the shape budget, so the visit
/// that reaches the visit cap still emits that cell's shapes
/// (subject to the shape budget), as in the GUI walker. A cap
/// of 0 emits nothing: the entry check stops the root visit.
fn flatten_route_shapes_with_cap(layout: &Layout, max_shapes: usize) -> Vec<FlatRouteShape> {
    /// The two GUI-aligned budgets, each capped at `max`.
    struct FlattenProgress {
        max: usize,
        flattened_shapes: usize,
        visits: usize,
    }

    impl FlattenProgress {
        fn reached(&self) -> bool {
            self.flattened_shapes >= self.max || self.visits >= self.max
        }
    }

    fn walk(
        layout: &Layout,
        cell_name: &str,
        instance_path: &mut Vec<String>,
        transform: RouteAffine,
        depth: usize,
        progress: &mut FlattenProgress,
        out: &mut Vec<FlatRouteShape>,
    ) {
        let Some(cell) = layout.cells.get(cell_name) else {
            return;
        };
        if progress.reached() {
            return;
        }
        progress.visits += 1;
        for (shape_index, shape) in cell.shapes.iter().enumerate() {
            if progress.flattened_shapes >= progress.max {
                return;
            }
            progress.flattened_shapes += 1;
            out.push(FlatRouteShape {
                instance_path: instance_path.clone(),
                shape_index,
                defining_cell: cell_name.to_string(),
                layer: shape.layer,
                datatype: shape.datatype,
                center: route_shape_center(shape, &transform),
            });
        }
        if depth >= ROUTE_FLATTEN_MAX_DEPTH {
            return;
        }
        for instance in &cell.instances {
            if progress.reached() {
                return;
            }
            instance_path.push(instance.name.clone());
            walk(
                layout,
                &instance.cell,
                instance_path,
                transform.then(&RouteAffine::from_instance(instance)),
                depth + 1,
                progress,
                out,
            );
            instance_path.pop();
        }
    }
    let mut flat = Vec::new();
    let mut instance_path = Vec::new();
    let mut progress = FlattenProgress {
        max: max_shapes,
        flattened_shapes: 0,
        visits: 0,
    };
    walk(
        layout,
        &layout.top,
        &mut instance_path,
        RouteAffine::IDENTITY,
        0,
        &mut progress,
        &mut flat,
    );
    flat
}

/// Centre of one shape after `transform`: the midpoint of its
/// transformed bounds (`min + (max - min) / 2` per axis), where the
/// bounds are the rectangle corners or polygon points transformed,
/// and for a path the point bounds expanded on every side by half its
/// width (ceil) — the CLI/GUI bounds-midpoint semantics for all three
/// geometry kinds.
fn route_shape_center(shape: &LayoutShape, transform: &RouteAffine) -> (i64, i64) {
    let (points, expand): (Vec<(i128, i128)>, i128) = match &shape.geometry {
        Geometry::Rectangle(rect) => {
            let corners = [
                (rect.min_x, rect.min_y),
                (rect.max_x, rect.min_y),
                (rect.max_x, rect.max_y),
                (rect.min_x, rect.max_y),
            ];
            (
                corners
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect(),
                0,
            )
        }
        Geometry::Polygon(points) => (
            points
                .iter()
                .map(|(x, y)| transform.apply(*x, *y))
                .collect(),
            0,
        ),
        Geometry::Path { points, width } => {
            // Half the stroke width, rounded up.
            let half = i128::from(*width).div_euclid(2) + i128::from(*width).rem_euclid(2);
            (
                points
                    .iter()
                    .map(|(x, y)| transform.apply(*x, *y))
                    .collect(),
                half,
            )
        }
    };
    let first = points.first().copied().unwrap_or((0, 0));
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (first.0, first.1, first.0, first.1);
    for (x, y) in &points[1..] {
        min_x = min_x.min(*x);
        min_y = min_y.min(*y);
        max_x = max_x.max(*x);
        max_y = max_y.max(*y);
    }
    fn midpoint(min: i128, expand_lo: i128, max: i128, expand_hi: i128) -> i64 {
        let lo = min - expand_lo;
        let hi = max + expand_hi;
        let midpoint = lo + (hi - lo).div_euclid(2);
        midpoint.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
    (
        midpoint(min_x, expand, max_x, expand),
        midpoint(min_y, expand, max_y, expand),
    )
}

/// Exact signed-permutation affine map `x' = xx*x + xy*y + tx`,
/// mirroring the CLI/GUI layout scene's transform composition for the
/// eight GDS `STRANS` transforms (reflection about the X axis when
/// mirrored, then counterclockwise rotation), in `i128` so composed
/// origins cannot overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RouteAffine {
    xx: i8,
    xy: i8,
    yx: i8,
    yy: i8,
    tx: i128,
    ty: i128,
}

impl RouteAffine {
    const IDENTITY: RouteAffine = RouteAffine {
        xx: 1,
        xy: 0,
        yx: 0,
        yy: 1,
        tx: 0,
        ty: 0,
    };

    fn from_instance(instance: &icstudio_project::Instance) -> RouteAffine {
        let (xx, xy, yx, yy) = match instance.transform {
            Transform::R0 => (1, 0, 0, 1),
            Transform::R90 => (0, -1, 1, 0),
            Transform::R180 => (-1, 0, 0, -1),
            Transform::R270 => (0, 1, -1, 0),
            Transform::MX => (1, 0, 0, -1),
            Transform::MY => (-1, 0, 0, 1),
            Transform::MXR90 => (0, 1, 1, 0),
            Transform::MYR90 => (0, -1, -1, 0),
        };
        RouteAffine {
            xx,
            xy,
            yx,
            yy,
            tx: i128::from(instance.origin.0),
            ty: i128::from(instance.origin.1),
        }
    }

    /// `self(child(point))`: the parent transform applied after the
    /// child.
    fn then(&self, child: &RouteAffine) -> RouteAffine {
        let xx =
            i16::from(self.xx) * i16::from(child.xx) + i16::from(self.xy) * i16::from(child.yx);
        let xy =
            i16::from(self.xx) * i16::from(child.xy) + i16::from(self.xy) * i16::from(child.yy);
        let yx =
            i16::from(self.yx) * i16::from(child.xx) + i16::from(self.yy) * i16::from(child.yx);
        let yy =
            i16::from(self.yx) * i16::from(child.xy) + i16::from(self.yy) * i16::from(child.yy);
        RouteAffine {
            xx: xx as i8,
            xy: xy as i8,
            yx: yx as i8,
            yy: yy as i8,
            tx: i128::from(self.xx) * child.tx + i128::from(self.xy) * child.ty + self.tx,
            ty: i128::from(self.yx) * child.tx + i128::from(self.yy) * child.ty + self.ty,
        }
    }

    fn apply(&self, x: i64, y: i64) -> (i128, i128) {
        let (x, y) = (i128::from(x), i128::from(y));
        (
            i128::from(self.xx) * x + i128::from(self.xy) * y + self.tx,
            i128::from(self.yx) * x + i128::from(self.yy) * y + self.ty,
        )
    }
}

/// Candidate net names for `layout.route` with `all:true`: every
/// schematic net name from the three CLI sources, read from the IR
/// (see [`execute_layout_route`] for the sources and the divergences
/// this simplification forces): non-empty stored instance terminals
/// (pin-terminal nets), each wire's net (its first non-empty endpoint
/// terminal), and net-label names. Empty names are dropped.
fn layout_route_candidate_nets(schematic: &Schematic) -> BTreeSet<String> {
    fn insert(names: &mut BTreeSet<String>, name: &str) {
        if !name.is_empty() {
            names.insert(name.to_string());
        }
    }
    fn stored_terminal<'a>(schematic: &'a Schematic, pin: &icstudio_schematic::PinRef) -> &'a str {
        schematic
            .instances()
            .get(&pin.instance)
            .and_then(|instance| instance.terminals().get(pin.pin))
            .map(String::as_str)
            .unwrap_or("")
    }
    let mut names = BTreeSet::new();
    for instance in schematic.instances().values() {
        for terminal in instance.terminals() {
            insert(&mut names, terminal);
        }
    }
    for wire in schematic.wires() {
        let from = stored_terminal(schematic, &wire.from);
        let to = stored_terminal(schematic, &wire.to);
        insert(&mut names, if !from.is_empty() { from } else { to });
    }
    for label in schematic.labels() {
        insert(&mut names, &label.net);
    }
    names
}

/// Partitions `candidates` into attempted and skipped nets against
/// the flattened shapes: associated shapes are those whose labels
/// contain the net name ([`FlatRouteShape::has_label`]), read in
/// `ShapeKey` order; terminals are their distinct centres snapped to
/// `grid`, deduplicated in first-seen order. A candidate with no
/// associated shape is neither attempted nor skipped; one with shapes
/// but fewer than two distinct snapped centres is skipped.
fn enumerate_layout_route_nets(
    flat: &[FlatRouteShape],
    top_cell: &str,
    candidates: &BTreeSet<String>,
    grid: i64,
) -> LayoutRouteEnumeration {
    fn shape_key_order(flat: &[FlatRouteShape], a: &usize, b: &usize) -> std::cmp::Ordering {
        flat[*a]
            .instance_path
            .cmp(&flat[*b].instance_path)
            .then_with(|| flat[*a].shape_index.cmp(&flat[*b].shape_index))
    }
    let mut enumeration = LayoutRouteEnumeration {
        attempted: Vec::new(),
        skipped: Vec::new(),
    };
    for name in candidates {
        let mut associated: Vec<usize> = flat
            .iter()
            .enumerate()
            .filter(|(_, shape)| shape.has_label(name))
            .map(|(index, _)| index)
            .collect();
        if associated.is_empty() {
            continue;
        }
        associated.sort_by(|a, b| shape_key_order(flat, a, b));
        let mut terminals: Vec<(i64, i64)> = Vec::new();
        for &index in &associated {
            let terminal = route_snap_point(flat[index].center, grid);
            if !terminals.contains(&terminal) {
                terminals.push(terminal);
            }
        }
        if terminals.len() < 2 {
            enumeration.skipped.push(name.clone());
        } else {
            let top_shape_indices = associated
                .iter()
                .filter(|&&index| flat[index].defining_cell == top_cell)
                .map(|&index| flat[index].shape_index)
                .collect();
            enumeration.attempted.push(AssociatedLayoutRouteNet {
                name: name.clone(),
                terminals,
                shape_indices: associated,
                top_shape_indices,
            });
        }
    }
    enumeration
}

/// Number of distinct snapped centres among the shapes associated
/// with `net` (zero when none are): the count the single-net
/// fewer-than-two-terminals error names.
fn layout_route_net_terminal_count(flat: &[FlatRouteShape], net: &str, grid: i64) -> usize {
    flat.iter()
        .filter(|shape| shape.has_label(net))
        .map(|shape| route_snap_point(shape.center, grid))
        .collect::<BTreeSet<_>>()
        .len()
}

/// One coordinate snapped to the nearest multiple of `step`:
/// ties (exactly half a step) round toward positive infinity. A
/// non-positive step leaves the value unchanged.
fn route_snap_dbu(value: i64, step: i64) -> i64 {
    if step <= 0 {
        return value;
    }
    let remainder = value.rem_euclid(step);
    let down = value - remainder;
    if remainder * 2 < step {
        down
    } else {
        down.checked_add(step).unwrap_or(i64::MAX)
    }
}

/// Both coordinates of a point snapped with [`route_snap_dbu`].
fn route_snap_point(point: (i64, i64), step: i64) -> (i64, i64) {
    (route_snap_dbu(point.0, step), route_snap_dbu(point.1, step))
}

/// The named absent-selection error for one `layout.route` stack,
/// mirroring the GUI `routing_stack` absent-active-layer shape with
/// the CLI wording (`layout.route` reports it as `-32001`):
/// `selected` is the selected layer number, or the
/// `layer/datatype` pair for an explicit `layer` selection. A
/// workspace-session selection (`session` set) keeps that wording
/// byte-for-byte and appends its provenance — `(selected by
/// workspace session lswActiveLayer)` after the layout name — so a session pair absent
/// from the layout is named as a session pair, not an explicit one.
fn layout_route_absent_layer_message(
    layout: &Layout,
    present: &BTreeSet<(u16, u16)>,
    selected: &str,
    session: bool,
) -> String {
    let provenance = if session {
        " (selected by workspace session lswActiveLayer)"
    } else {
        ""
    };
    if present.is_empty() {
        return format!(
            "layout route: layer {selected} is absent from layout '{}'{provenance} \
             (the layout has no shapes, so no routing stack can be built); \
             add a shape on the selected layer first",
            layout.name
        );
    }
    let list = present
        .iter()
        .map(|(layer, datatype)| format!("{layer}/{datatype}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "layout route: layer {selected} is absent from layout '{}'{provenance}; \
         no routing stack including it can be built (present: {list}); \
         pick a layer present in the layout",
        layout.name
    )
}

/// Builds the `layout.route` routing stack for `layout`
/// selected-first: `selected` (the `layer` selection, when given)
/// becomes `stack[0]` after resolution against the layout,
/// otherwise `fallback_active` (the first terminal shape's pair;
/// see [`execute_layout_route`]) does, mirroring the GUI rules over
/// the whole layout either way: every distinct `(layer, datatype)`
/// pair present on any shape in any cell, deduplicated by layer
/// *number* keeping the smallest datatype for a layer (except the
/// first pair, whose datatype always wins), capped at
/// [`ROUTE_MAX_STACK_LAYERS`] entries including the first pair.
/// Preferred directions alternate Horizontal/Vertical by stack
/// index.
///
/// A bare selected layer number resolves to the smallest datatype
/// present for that layer (the first present pair with the layer
/// number, in sorted order); an explicit selected pair must be
/// present exactly — a layer number present only with other
/// datatypes does not satisfy it. A workspace-session pair
/// ([`LayoutRouteLayerSelection::SessionPair`]) is an exact pair
/// like an explicit pair, except that an absent session pair is the
/// named error from [`layout_route_absent_layer_message`] with its
/// session provenance. An absent selection is that named error.
fn layout_route_stack(
    layout: &Layout,
    selected: Option<LayoutRouteLayerSelection>,
    fallback_active: (u16, u16),
) -> Result<Vec<RoutingLayer>, String> {
    let mut present: BTreeSet<(u16, u16)> = BTreeSet::new();
    for cell in layout.cells.values() {
        for shape in &cell.shapes {
            present.insert((shape.layer, shape.datatype));
        }
    }
    let active = match selected {
        None => fallback_active,
        Some(LayoutRouteLayerSelection::Pair(layer, datatype)) => {
            if !present.contains(&(layer, datatype)) {
                return Err(layout_route_absent_layer_message(
                    layout,
                    &present,
                    &format!("{layer}/{datatype}"),
                    false,
                ));
            }
            (layer, datatype)
        }
        Some(LayoutRouteLayerSelection::SessionPair(layer, datatype)) => {
            if !present.contains(&(layer, datatype)) {
                return Err(layout_route_absent_layer_message(
                    layout,
                    &present,
                    &format!("{layer}/{datatype}"),
                    true,
                ));
            }
            (layer, datatype)
        }
        Some(LayoutRouteLayerSelection::Layer(layer)) => {
            match present.iter().copied().find(|pair| pair.0 == layer) {
                Some(pair) => pair,
                None => {
                    return Err(layout_route_absent_layer_message(
                        layout,
                        &present,
                        &layer.to_string(),
                        false,
                    ));
                }
            }
        }
    };
    let mut seen_layers: BTreeSet<u16> = BTreeSet::from([active.0]);
    let mut stack = vec![RoutingLayer {
        layer: active.0,
        datatype: active.1,
        preferred_direction: PreferredDirection::Horizontal,
        width: None,
        clearance: None,
    }];
    for &(layer, datatype) in &present {
        if stack.len() >= ROUTE_MAX_STACK_LAYERS {
            break;
        }
        if !seen_layers.insert(layer) {
            continue;
        }
        stack.push(RoutingLayer {
            layer,
            datatype,
            preferred_direction: if stack.len() % 2 == 0 {
                PreferredDirection::Horizontal
            } else {
                PreferredDirection::Vertical
            },
            width: None,
            clearance: None,
        });
    }
    Ok(stack)
}

/// Applies an attached technology's LEF routing overrides to a
/// derived stack in place and returns its CUT-derived via sizes:
///
/// * each stack entry whose `(layer, datatype)` pair maps to a LEF
///   routing layer with a `HORIZONTAL`/`VERTICAL` direction takes
///   that preferred direction, replacing the alternation
///   [`layout_route_stack`] assigned — including `stack[0]`; a
///   `None` entry (unmapped pair, CUT layer, or absent/`ANY`/other
///   direction) keeps the alternation;
/// * the returned sizes are aligned with the stack's adjacent
///   `windows(2)` pairs, for [`layout_route_router_options`] to
///   substitute for the synthesized via size where present.
///
/// Membership, order, cap and active-first are not touched here —
/// the stack was already derived by [`layout_route_stack`]. With no
/// attached library (`None`) the stack is unchanged and the returned
/// vector is empty, which the conversion reads as "synthesize every
/// via size as before".
fn layout_route_apply_attached_overrides(
    stack: &mut [RoutingLayer],
    attached_library: Option<&LefLibrary>,
) -> Vec<Option<i64>> {
    let Some(library) = attached_library else {
        return Vec::new();
    };
    let pairs: Vec<(u16, u16)> = stack
        .iter()
        .map(|entry| (entry.layer, entry.datatype))
        .collect();
    let via_sizes = library.via_sizes_for_stack(&pairs);
    for (entry, direction) in stack
        .iter_mut()
        .zip(library.preferred_directions_for_stack(&pairs))
    {
        if let Some(direction) = direction {
            entry.preferred_direction = direction;
        }
    }
    via_sizes
}

/// The layout's exact integer DBU-per-micron for attached-LEF
/// per-layer width/clearance scaling, or `None` when no library is
/// attached.
///
/// The `None`-library arm never touches `layout`'s DBU: absent-
/// attachment routing is unchanged even for a layout whose
/// `dbu_in_meters` gives no exact integer DBU-per-micron. With a
/// library attached, [`layout_dbu_per_micron`] derives the value and
/// its named error (carrying the layout name and quotient) is the
/// caller's `-32001` message verbatim, before anything is routed.
fn layout_route_attached_dbu_per_micron(
    layout: &Layout,
    attached_library: Option<&LefLibrary>,
) -> Result<Option<i64>, String> {
    match attached_library {
        None => Ok(None),
        Some(_) => layout_dbu_per_micron(layout)
            .map(Some)
            .map_err(|error| error.to_string()),
    }
}

/// Applies an attached technology's LEF per-layer `WIDTH`/`SPACING`
/// overrides to a derived stack in place: each entry's `width` /
/// `clearance` becomes the scaled DBU value from
/// [`LefLibrary::widths_for_stack`] / [`LefLibrary::clearances_for_stack`]
/// at `dbu_per_micron` (the layout's exact integer DBU-per-micron from
/// [`layout_route_attached_dbu_per_micron`]), or stays `None` (the
/// typed global fallback) where the LEF has no surviving value for
/// that pair. Membership, order, directions and via sizes are not
/// touched here — directions/vias are
/// [`layout_route_apply_attached_overrides`], and the typed global
/// width/clearance the router falls back to are unchanged. With no
/// attached library (or no derived DBU, which only happens without
/// one) the stack is unchanged: every entry keeps its `None`
/// baseline from [`layout_route_stack`], so the router options are
/// byte-identical to the legacy ones.
fn layout_route_apply_attached_widths_clearances(
    stack: &mut [RoutingLayer],
    attached_library: Option<&LefLibrary>,
    dbu_per_micron: Option<i64>,
) {
    let (Some(library), Some(dbu_per_micron)) = (attached_library, dbu_per_micron) else {
        return;
    };
    let pairs: Vec<(u16, u16)> = stack
        .iter()
        .map(|entry| (entry.layer, entry.datatype))
        .collect();
    let widths = library.widths_for_stack(&pairs, dbu_per_micron);
    let clearances = library.clearances_for_stack(&pairs, dbu_per_micron);
    for ((entry, width), clearance) in stack.iter_mut().zip(widths).zip(clearances) {
        entry.width = width;
        entry.clearance = clearance;
    }
}

/// Map one canonical preferred-direction token to a router
/// preference, mirroring the LEF helpers exactly: trimmed,
/// case-insensitive `HORIZONTAL`/`VERTICAL` map to the matching
/// [`PreferredDirection`]; absent values, `ANY` and every other
/// token yield `None`, leaving the alternation in place. MCP-local
/// mirror of the CLI canonical helper of the same name.
fn canonical_preferred_direction(direction: Option<&str>) -> Option<PreferredDirection> {
    let direction = direction?.trim();
    if direction.eq_ignore_ascii_case("HORIZONTAL") {
        Some(PreferredDirection::Horizontal)
    } else if direction.eq_ignore_ascii_case("VERTICAL") {
        Some(PreferredDirection::Vertical)
    } else {
        None
    }
}

/// Scale one optional canonical micrometre field to DBU, mirroring
/// the LEF stack helpers' private scaling semantics exactly (that
/// helper lives in `icstudio-project`, which cannot import the
/// canonical type -- see [`effective_route_technology`]): `Some`
/// only when the field is present, `dbu_per_micron` is positive,
/// the product is finite and within `i64` range before rounding,
/// it rounds (nearest) to a strictly positive DBU value. Zero
/// (including sub-half-DBU rounding), negative, non-finite,
/// out-of-range and absent fields are all `None`.
fn canonical_scaled_positive_dbu(value: Option<f64>, dbu_per_micron: i64) -> Option<i64> {
    let value = value?;
    if dbu_per_micron <= 0 {
        return None;
    }
    let scaled = value * dbu_per_micron as f64;
    if !scaled.is_finite() || scaled.abs() > i64::MAX as f64 {
        return None;
    }
    let scaled = scaled.round() as i64;
    (scaled > 0).then_some(scaled)
}

/// Whether a canonical layer is a MASTERSLICE layer for routing
/// purposes. The LEF path excludes by layer TYPE
/// (`LefLibrary::to_technology` and
/// `Technology::from_lef_technology` both skip `TYPE MASTERSLICE`
/// before numbering, so a bridge-derived canonical technology
/// never contains one); the canonical [`icstudio_pdk::Layer`]
/// carries no LEF type, so for a hand-built canonical technology
/// the only available mirror signal is the token itself: a layer
/// NAMED `masterslice` (case-insensitive) or with purpose
/// `masterslice` is excluded exactly as a LEF masterslice layer
/// is -- it matches no stack pair and shifts nothing.
fn canonical_is_masterslice_layer(layer: &icstudio_pdk::Layer) -> bool {
    layer.name.eq_ignore_ascii_case("masterslice")
        || layer.purpose.eq_ignore_ascii_case("masterslice")
}

/// Whether a canonical layer is a routing layer: purpose
/// `drawing` (case-insensitive), the purpose the LEF bridge
/// assigns `ROUTING` layers. CUT layers (purpose `cut`) and every
/// other purpose never qualify for direction/width/clearance
/// overrides, mirroring the LEF helpers' routing-only rule.
fn canonical_is_routing_layer(layer: &icstudio_pdk::Layer) -> bool {
    layer.purpose.eq_ignore_ascii_case("drawing")
}

/// The canonical layer stored at exact GDS pair `pair`, or `None`:
/// masterslice-named layers (see
/// [`canonical_is_masterslice_layer`]) never match. Matching is by
/// the layer's STORED `(gds_layer, gds_datatype)` pair -- for a
/// bridge-derived technology those pairs already encode the LEF
/// included order (`i` = `(i + 1, i)`, MASTERSLICE excluded
/// before indexing), so an exact-pair match here reproduces the
/// LEF helpers' D1 numbering semantics; for a hand-built canonical
/// technology the stored pair is the layer's own numbering and no
/// re-numbering is invented. GDS pairs are unique in an admitted
/// [`icstudio_pdk::Technology`], so at most one layer matches.
fn canonical_layer_for_pair(
    technology: &icstudio_pdk::Technology,
    pair: (u16, u16),
) -> Option<&icstudio_pdk::Layer> {
    technology
        .layers()
        .values()
        .find(|layer| {
            layer.gds_layer == pair.0
                && layer.gds_datatype == pair.1
                && !canonical_is_masterslice_layer(layer)
        })
        .filter(|layer| canonical_is_routing_layer(layer))
}

/// Preferred-direction overrides from a canonical
/// [`icstudio_pdk::Technology`] for a router stack of
/// `(gds_layer, gds_datatype)` pairs, aligned positionally with
/// `stack` (the canonical counterpart of
/// [`LefLibrary::preferred_directions_for_stack`]):
/// `Some` only for an exact-pair routing (`drawing`) layer whose
/// `preferred_direction` token maps per
/// [`canonical_preferred_direction`]; unmapped pairs, CUT layers,
/// masterslice-named layers, foreign pairs and absent/`ANY`/
/// unrecognized tokens are `None`. `pitch_um` is never read: the
/// router consumes no pitch today.
fn canonical_preferred_directions_for_stack(
    technology: &icstudio_pdk::Technology,
    stack: &[(u16, u16)],
) -> Vec<Option<PreferredDirection>> {
    stack
        .iter()
        .map(|&pair| {
            canonical_layer_for_pair(technology, pair).and_then(|layer| {
                canonical_preferred_direction(layer.preferred_direction.as_deref())
            })
        })
        .collect()
}

/// Per-layer wire-width overrides (DBU) from a canonical
/// [`icstudio_pdk::Technology`] (counterpart of
/// [`LefLibrary::widths_for_stack`]): `Some`
/// only for an exact-pair routing layer with a present `width_um`
/// that scales per [`canonical_scaled_positive_dbu`] at the
/// caller-supplied `dbu_per_micron`. Same minima assertion as the
/// LEF helper: `width_um` is a minimum used as the emitted width.
fn canonical_widths_for_stack(
    technology: &icstudio_pdk::Technology,
    stack: &[(u16, u16)],
    dbu_per_micron: i64,
) -> Vec<Option<i64>> {
    stack
        .iter()
        .map(|&pair| {
            canonical_layer_for_pair(technology, pair)
                .and_then(|layer| canonical_scaled_positive_dbu(layer.width_um, dbu_per_micron))
        })
        .collect()
}

/// Per-layer clearance overrides (DBU) from a canonical
/// [`icstudio_pdk::Technology`] (counterpart of
/// [`LefLibrary::clearances_for_stack`]): the
/// layer's `spacing_um` mapped exactly as
/// [`canonical_widths_for_stack`] maps `width_um`. Same minima
/// assertion as the LEF helper.
fn canonical_clearances_for_stack(
    technology: &icstudio_pdk::Technology,
    stack: &[(u16, u16)],
    dbu_per_micron: i64,
) -> Vec<Option<i64>> {
    stack
        .iter()
        .map(|&pair| {
            canonical_layer_for_pair(technology, pair)
                .and_then(|layer| canonical_scaled_positive_dbu(layer.spacing_um, dbu_per_micron))
        })
        .collect()
}

/// Via-size overrides from a canonical [`icstudio_pdk::Technology`]
/// for adjacent pairs of a router stack: always `None`, aligned
/// with `stack.windows(2)` (empty or single-entry stacks yield an
/// empty vector). Via sizes in the LEF path come from CUT-layer
/// rectangle geometry (`LefLibrary::via_sizes_for_stack`), and the
/// canonical technology carries NO CUT geometry, so there is no
/// evidence to derive a size from: every pair is `None` and the
/// caller synthesizes the typed-width size exactly as in the
/// no-attachment case. No via size is ever fabricated here.
fn canonical_via_sizes_for_stack(stack: &[(u16, u16)]) -> Vec<Option<i64>> {
    vec![None; stack.len().saturating_sub(1)]
}

/// Applies a canonical technology's routing overrides to a derived
/// `layout.route` stack in place and returns its via-size
/// overrides: the canonical counterpart of
/// [`layout_route_apply_attached_overrides`]. Each entry's
/// preferred direction is replaced wherever
/// [`canonical_preferred_directions_for_stack`] yields `Some`
/// (including `stack[0]`), and kept at its synthesized alternation
/// wherever it is `None`. The returned sizes are
/// [`canonical_via_sizes_for_stack`] (all `None`: no CUT geometry
/// in the canonical type), so via squares keep the synthesized
/// typed width. With no technology (`None`) the stack is left
/// exactly as derived and an empty override list is returned.
/// Stack membership, order, the active-first entry and the cap
/// are never touched: this only refines directions after
/// [`layout_route_stack`] derivation.
fn apply_layout_route_canonical_overrides(
    stack: &mut [RoutingLayer],
    technology: Option<&icstudio_pdk::Technology>,
) -> Vec<Option<i64>> {
    let Some(technology) = technology else {
        return Vec::new();
    };
    let pairs: Vec<(u16, u16)> = stack
        .iter()
        .map(|entry| (entry.layer, entry.datatype))
        .collect();
    for (entry, direction) in stack
        .iter_mut()
        .zip(canonical_preferred_directions_for_stack(technology, &pairs))
    {
        if let Some(direction) = direction {
            entry.preferred_direction = direction;
        }
    }
    canonical_via_sizes_for_stack(&pairs)
}

/// Applies a canonical technology's per-layer width/clearance
/// overrides to a derived `layout.route` stack in place: the
/// canonical counterpart of
/// [`layout_route_apply_attached_widths_clearances`]. With
/// `technology` present, the layout's DBU-per-micron is derived
/// first (same named failure, before any entry is touched, as the
/// LEF half), then [`canonical_widths_for_stack`] /
/// [`canonical_clearances_for_stack`] results are applied entry
/// by entry: `Some` replaces the entry's `width`/`clearance`,
/// `None` keeps the `None` baseline (typed-global fallback). With
/// no technology -- or, at the handler level, when the LEF rung
/// supplied the attachment instead -- nothing is derived or
/// touched. The error is the MCP `-32001` string shape (the
/// layout DBU wording verbatim). `pitch_um` is not consumed
/// anywhere here.
fn apply_layout_route_canonical_widths_clearances(
    stack: &mut [RoutingLayer],
    technology: Option<&icstudio_pdk::Technology>,
    layout: &Layout,
) -> Result<(), String> {
    let Some(technology) = technology else {
        return Ok(());
    };
    let dbu_per_micron = layout_dbu_per_micron(layout).map_err(|error| error.to_string())?;
    let pairs: Vec<(u16, u16)> = stack
        .iter()
        .map(|entry| (entry.layer, entry.datatype))
        .collect();
    let widths = canonical_widths_for_stack(technology, &pairs, dbu_per_micron);
    let clearances = canonical_clearances_for_stack(technology, &pairs, dbu_per_micron);
    for ((entry, width), clearance) in stack.iter_mut().zip(widths).zip(clearances) {
        if let Some(width) = width {
            entry.width = Some(width);
        }
        if let Some(clearance) = clearance {
            entry.clearance = Some(clearance);
        }
    }
    Ok(())
}

/// Router options for one `layout.route` stack with `active` as the
/// terminal layer and the typed `options`: a one-layer stack takes
/// the legacy options (empty `layers`, `vias: []`, `via_cost: 0`, so
/// the typed via cost is ignored there); a larger stack passes the
/// stack through with one via for each pair of consecutive layers,
/// in stack order (`size` is the typed width, unless the aligned
/// `via_sizes` entry — from an attached technology's LEF CUT rects,
/// see [`layout_route_apply_attached_overrides`] — is `Some`, in
/// which case it replaces the synthesized size; `spacing` always
/// stays the typed clearance, and the cost is the typed via cost
/// whenever the via list is non-empty).
fn layout_route_router_options(
    active: (u16, u16),
    stack: &[RoutingLayer],
    options: &LayoutRouteOptions,
    via_sizes: &[Option<i64>],
) -> RouterOptions {
    let vias: Vec<ViaSpec> = stack
        .windows(2)
        .enumerate()
        .map(|(index, pair)| ViaSpec {
            from_layer: pair[0].layer,
            to_layer: pair[1].layer,
            size: via_sizes
                .get(index)
                .copied()
                .flatten()
                .unwrap_or(options.width),
            spacing: options.clearance,
        })
        .collect();
    let (via_cost, layers) = if vias.is_empty() {
        (0, Vec::new())
    } else {
        (options.via_cost, stack.to_vec())
    };
    RouterOptions {
        layer: active.0,
        datatype: active.1,
        layers,
        vias,
        via_cost,
        grid: options.grid,
        width: options.width,
        clearance: options.clearance,
        bend_penalty: ROUTE_BEND_PENALTY,
        max_expansions: ROUTE_MAX_EXPANSIONS,
        max_ripup_iterations: options.ripup_iterations,
    }
}

/// Parses the `operations` array of a `layout.patch` call.
fn patch_operations(arguments: &JsonValue) -> Result<LayoutPatch, String> {
    let member = arguments
        .get("operations")
        .ok_or_else(|| "missing JSON array field 'operations'".to_string())?;
    let items = member
        .as_array()
        .ok_or_else(|| "JSON value is not an array".to_string())?;
    let operations = items
        .iter()
        .enumerate()
        .map(|(index, item)| operation(item, index))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LayoutPatch { operations })
}

fn operation(json: &JsonValue, index: usize) -> Result<LayoutPatchOp, String> {
    let context = format!("operation {index}");
    let op = required_string(json, "op")?;
    let result: Result<LayoutPatchOp, String> = match op.as_str() {
        "add_rectangle" => {
            reject_unknown_fields(
                json,
                &["op", "cell", "layer", "datatype", "x", "y", "w", "h"],
                &context,
            )?;
            let cell = required_string(json, "cell")?;
            let layer = required_u16(json, "layer")?;
            let datatype = required_u16(json, "datatype")?;
            let x = required_i64(json, "x")?;
            let y = required_i64(json, "y")?;
            let w = required_i64(json, "w")?;
            let h = required_i64(json, "h")?;
            // Validate the rectangle eagerly so a bad op is rejected before
            // the store is opened.
            let max_x = x.checked_add(w).ok_or("x + w overflows i64")?;
            let max_y = y.checked_add(h).ok_or("y + h overflows i64")?;
            Rect::new(x, y, max_x, max_y).map_err(|error| error.0)?;
            Ok(LayoutPatchOp::AddRectangle {
                cell,
                layer,
                datatype,
                x,
                y,
                w,
                h,
            })
        }
        "remove_shape" => {
            reject_unknown_fields(json, &["op", "cell", "index"], &context)?;
            Ok(LayoutPatchOp::RemoveShape {
                cell: required_string(json, "cell")?,
                index: required_index(json, "index")?,
            })
        }
        "move_shape" => {
            reject_unknown_fields(json, &["op", "cell", "index", "dx", "dy"], &context)?;
            Ok(LayoutPatchOp::MoveShape {
                cell: required_string(json, "cell")?,
                index: required_index(json, "index")?,
                dx: required_i64(json, "dx")?,
                dy: required_i64(json, "dy")?,
            })
        }
        other => return Err(format!("{context}: unknown operation '{other}'")),
    };
    result.map_err(|message| format!("{context}: {message}"))
}

fn required_i64(object: &JsonValue, key: &str) -> Result<i64, String> {
    match object.get(key) {
        Some(value) => value
            .as_i64()
            .ok_or_else(|| format!("field '{key}' must be a 64-bit integer")),
        None => Err(format!("missing JSON integer field '{key}'")),
    }
}

fn required_u16(object: &JsonValue, key: &str) -> Result<u16, String> {
    let value = required_i64(object, key)?;
    u16::try_from(value).map_err(|_| format!("field '{key}' must be in 0..=65535, found {value}"))
}

fn required_index(object: &JsonValue, key: &str) -> Result<usize, String> {
    let value = required_i64(object, key)?;
    usize::try_from(value)
        .map_err(|_| format!("field '{key}' must be a non-negative index, found {value}"))
}

impl McpServer {
    /// `layout.create`: persist a new empty layout with one top cell at
    /// revision 1, mirroring the CLI `layout create` semantics.
    ///
    /// `top` defaults to the layout name and `dbu` (database unit in meters)
    /// to 1e-9. Missing or mistyped parameters and a non-finite or
    /// non-positive `dbu` are invalid parameters (`-32602`); an invalid
    /// layout, an already-existing layout name, and store failures are
    /// execution failures (`-32001`). Nothing is written when the name is
    /// taken. On success the response is the same bounded summary
    /// `layout.inspect` returns for the created layout.
    pub(crate) fn layout_create_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let top = match optional_string(arguments, "top") {
            Ok(Some(top)) => top,
            Ok(None) => name.clone(),
            Err(message) => return error_response(id, -32602, &message),
        };
        let dbu_in_meters = match optional_number(arguments, "dbu", DEFAULT_LAYOUT_DBU_IN_METERS) {
            Ok(dbu) => dbu,
            Err(message) => return error_response(id, -32602, &message),
        };
        if !dbu_in_meters.is_finite() || dbu_in_meters <= 0.0 {
            return error_response(id, -32602, "dbu must be a finite positive number");
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let mut cells = BTreeMap::new();
        cells.insert(
            top.clone(),
            LayoutCell {
                labels: Vec::new(),
                name: top.clone(),
                shapes: Vec::new(),
                instances: Vec::new(),
            },
        );
        let layout = Layout {
            name: name.clone(),
            dbu_in_meters,
            top,
            cells,
        };
        // Validate here so a bad name, top cell, or database unit is a named
        // execution error before anything is written.
        if let Err(error) = layout.validate() {
            return error_response(id, -32001, &format!("invalid layout '{name}': {}", error.0));
        }
        let available = match LayoutStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if available.contains(&name) {
            return error_response(id, -32001, &format!("layout '{name}' already exists"));
        }
        match LayoutStore::save_at(active, 0, &layout) {
            Ok(revision) => tool_result(id, &layout_summary(&layout, revision)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `layout.inspect`: bounded summary of a stored layout.
    pub(crate) fn layout_inspect_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match LayoutStore::open(active, &name) {
            Ok((layout, revision)) => tool_result(id, &layout_summary(&layout, revision)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `layout.patch`: all-or-nothing edit through the revision-checked store.
    pub(crate) fn layout_patch_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match required_u64(arguments, "expectedRevision") {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let dry_run = match optional_bool(arguments, "dryRun") {
            Ok(dry_run) => dry_run,
            Err(message) => return error_response(id, -32602, &message),
        };
        let patch = match patch_operations(arguments) {
            Ok(patch) => patch,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let (layout, revision) = match LayoutStore::open(active, &name) {
            Ok(opened) => opened,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let patched = match patch.apply(&layout) {
            Ok(patched) => patched,
            Err(message) => return error_response(id, -32602, &message),
        };
        // A dry run previews the patch against the current revision. The
        // expected revision is enforced only on commit, by the store.
        if dry_run {
            let Some(next) = revision.checked_add(1) else {
                return error_response(id, -32001, "layout revision overflow");
            };
            return tool_result(
                id,
                &format!(
                    "{{\"dryRun\":true,\"describe\":{},\"revision\":{revision},\"nextRevision\":{next},\"top\":{},\"cells\":{},\"layers\":{}}}",
                    json_string(&patch.describe()),
                    json_string(&patched.top),
                    cells_json(&patched),
                    layers_json(&patched)
                ),
            );
        }
        match LayoutStore::save_at(active, expected_revision, &patched) {
            Ok(saved) => tool_result(
                id,
                &format!(
                    "{{\"dryRun\":false,\"describe\":{},\"revision\":{saved}}}",
                    json_string(&patch.describe())
                ),
            ),
            Err(LayoutStoreError::RevisionConflict { expected, current }) => error_response(
                id,
                -32004,
                &format!("revision conflict: expected {expected}, current {current}"),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `layout.export`: serialize a stored layout to a project-relative
    /// OASIS, GDSII or DEF file, mirroring the CLI `layout export`
    /// semantics. DEF export goes through
    /// [`DefDesign::from_layout`] and [`write_def`].
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `name`/`format`/`path` fields
    /// and an unknown format (only `"oasis"`, `"gds"` and `"def"` are
    /// accepted).
    /// With no active project the tool reports `-32003`. An unknown layout
    /// and serialization or write failures are execution failures
    /// (`-32001`). Parent directories are created when needed and an
    /// existing destination file is truncated and replaced (the CLI
    /// `layout export` / `results export` overwrite policy via
    /// `std::fs::write`); the stored layout is not modified. The structured
    /// result is `{name, format, path, bytes, top, revision}`: the CLI
    /// export summary fields minus `cells`, with `path` echoed as given
    /// (the MCP argument name) instead of the CLI's `output`, and `bytes`
    /// the written file size.
    pub(crate) fn layout_export_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let format_text = match required_string(arguments, "format") {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let layout_format = match LayoutFormat::parse_export(&format_text) {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_layout_path(&path) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Same named error as the CLI `layout export` for an unknown layout.
        let available = match LayoutStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !available.contains(&name) {
            return error_response(id, -32001, &format!("unknown layout '{name}'"));
        }
        let (layout, revision) = match LayoutStore::open(active, &name) {
            Ok(opened) => opened,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let bytes = match layout_format.write(&layout) {
            Ok(bytes) => bytes,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!(
                        "cannot export layout '{name}' as {}: {}",
                        layout_format.as_str(),
                        error
                    ),
                );
            }
        };
        // Overwrite policy: like the CLI `layout export` (and `results
        // export`), the destination is written with `std::fs::write`, which
        // truncates and replaces any existing file; parent directories are
        // created first.
        let destination = active.join(Path::new(&path));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(
                id,
                -32001,
                &format!(
                    "cannot write {} layout '{path}': {error}",
                    layout_format.as_str()
                ),
            );
        }
        if let Err(error) = std::fs::write(&destination, &bytes) {
            return error_response(
                id,
                -32001,
                &format!(
                    "cannot write {} layout '{path}': {error}",
                    layout_format.as_str()
                ),
            );
        }
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"format\":{},\"path\":{},\"bytes\":{},\"top\":{},\"revision\":{revision}}}",
                json_string(&layout.name),
                json_string(layout_format.as_str()),
                json_string(&path),
                bytes.len(),
                json_string(&layout.top)
            ),
        )
    }

    /// `layout.import`: read a project-relative OASIS, GDSII or DEF file,
    /// rename the parsed layout to `name` (the top cell is unchanged), and
    /// store it at revision 1, mirroring the CLI `layout import` semantics.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `name`/`format`/`path` fields,
    /// a mistyped `lef` field, and an unknown format (only `"oasis"`,
    /// `"gds"` and `"def"` are accepted). The optional `lef` argument is a
    /// project-relative LEF library path validated the same way as `path`.
    /// For format `"def"` the LEF library resolves by precedence:
    /// an explicit `lef` wins unchanged; with no `lef`, the
    /// workspace-attached stored technology
    /// (`<active>/.icstudio/workspace.json` `attachedTechnology`,
    /// extracted by the same code path as `technology.attached`, so a
    /// malformed workspace file is the same named `-32001` there) is
    /// opened with [`TechnologyStore::open`] and converted through
    /// [`def_layout_from_library`], identically to an explicit `lef`
    /// pointing at the same stored file; an attached name with
    /// nothing stored under it is the store's
    /// `unknown technology '<name>'` (`-32001`, the store-open mapping
    /// the technology tools use); and with nothing attached the
    /// requires-`lef` `-32602` is reported exactly as before this
    /// fallback existed. The attachment is never consulted for
    /// `"oasis"`/`"gds"`: `lef` there is rejected (`-32602`, a
    /// documented no-silent-ignore, mirroring the CLI `--lef`
    /// discipline) before any file is read or anything is stored,
    /// and no `lef` there needs no library at all. With no active
    /// project the tool reports `-32003`, except the nothing-attached
    /// DEF case above, which keeps its requires-`lef` `-32602`
    /// precedence. A missing file (`cannot read layout '<path>': ...`
    /// for the DEF input, `cannot read lef library '<lef>': ...` for
    /// an explicit LEF), malformed bytes or text
    /// (`invalid <format> layout '<path>': ...`,
    /// `invalid lef library '<lef>': ...`), a DEF-to-layout conversion
    /// failure (named against both files; for the fallback the LEF is
    /// named by its stored path `.icstudio/technology/<name>.lef`),
    /// an invalid layout after renaming, and store failures are
    /// execution failures (`-32001`); nothing is written in those
    /// cases. An existing layout of the same name is refused by name
    /// (`-32001`) and left unchanged. On success the response is the
    /// same bounded summary `layout.inspect` returns for the stored
    /// layout. A DEF import that resolved its LEF through the
    /// workspace-attached fallback additionally records that
    /// technology in the new layout's per-layout sidecar
    /// ([`LayoutStore::set_technology`]) after the successful save;
    /// an explicit-`lef` DEF import never sets the sidecar, and
    /// neither do `oasis|gds` imports. If that recording fails, the
    /// layout stays imported but unrecorded and the call reports a
    /// named `-32001` saying so, instead of the success summary.
    pub(crate) fn layout_import_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let format_text = match required_string(arguments, "format") {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let layout_format = match LayoutFormat::parse_import(&format_text) {
            Ok(format) => format,
            Err(message) => return error_response(id, -32602, &message),
        };
        let lef = match optional_string(arguments, "lef") {
            Ok(lef) => lef,
            Err(message) => return error_response(id, -32602, &message),
        };
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_layout_path(&path) {
            return error_response(id, -32602, &message);
        }
        if let Some(lef_path) = &lef
            && let Err(message) = validate_layout_path(lef_path)
        {
            return error_response(id, -32602, &message);
        }
        // `lef` discipline, checked before any input is read or anything
        // is stored: `lef` with `oasis|gds` is an invalid-parameter
        // error rather than a silent ignore. (DEF import's LEF source
        // -- explicit `lef`, else the attached technology, else the
        // requires-`lef` error -- resolves below, once the active
        // project is known; the attachment is never consulted for
        // `oasis|gds` or when `lef` is explicit.)
        if matches!(layout_format, LayoutFormat::Oasis | LayoutFormat::Gds) && lef.is_some() {
            return error_response(
                id,
                -32602,
                "layout.import --lef requires --format def: \"lef\" is only accepted \
                 with format \"def\"",
            );
        }
        let Some(active) = &self.active_project else {
            // Preserve today's precedence: DEF without `lef` and with
            // no active project (hence nothing attached) is the
            // requires-`lef` `-32602`, not `-32003`.
            if matches!(layout_format, LayoutFormat::Def) && lef.is_none() {
                return error_response(id, -32602, DEF_REQUIRES_LEF_MESSAGE);
            }
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Attached-technology fallback for DEF without an explicit
        // `lef`, extracted before any input is read (so "nothing
        // attached" keeps the requires-`lef` `-32602` precedence over
        // a missing DEF, exactly as before). The extraction is the
        // shared `technology.attached` code path: a malformed
        // workspace file is the same named error, reported `-32001`.
        let attached_name = if matches!(layout_format, LayoutFormat::Def) && lef.is_none() {
            match attached_technology_name(active) {
                Ok(name) => name,
                Err(message) => return error_response(id, -32001, &message),
            }
        } else {
            None
        };
        if matches!(layout_format, LayoutFormat::Def) && lef.is_none() && attached_name.is_none() {
            return error_response(id, -32602, DEF_REQUIRES_LEF_MESSAGE);
        }
        let file = active.join(Path::new(&path));
        let mut layout = match layout_format {
            LayoutFormat::Def => {
                // Read order per the CLI `layout import` contract: DEF
                // first (`cannot read layout '<path>': ...`), then the
                // LEF source -- the explicit `lef` file
                // (`cannot read lef library '<lef>': ...`) or, for the
                // fallback, the attached stored technology -- then
                // parse/convert (`invalid def layout '<path>': ...` /
                // `invalid lef library '<lef>': ...` on the explicit
                // path). The explicit-`lef` branch below is unchanged.
                let def_text = match std::fs::read_to_string(&file) {
                    Ok(text) => text,
                    Err(error) => {
                        return error_response(
                            id,
                            -32001,
                            &format!("cannot read layout '{path}': {error}"),
                        );
                    }
                };
                if let Some(lef_path) = lef.as_deref() {
                    // Explicit `lef` wins, untouched: the attachment
                    // extracted above is `None` on this branch and is
                    // never opened.
                    let lef_file = active.join(Path::new(lef_path));
                    let lef_text = match std::fs::read_to_string(&lef_file) {
                        Ok(text) => text,
                        Err(error) => {
                            return error_response(
                                id,
                                -32001,
                                &format!("cannot read lef library '{lef_path}': {error}"),
                            );
                        }
                    };
                    match def_layout_from_texts(&def_text, &lef_text, &path, lef_path) {
                        Ok(layout) => layout,
                        Err(message) => return error_response(id, -32001, &message),
                    }
                } else {
                    // The extraction above guarantees `attached_name`
                    // is `Some` here (nothing attached returned the
                    // requires-`lef` error); keep that error (not a
                    // panic) as the guard.
                    let Some(attached) = attached_name.as_deref() else {
                        return error_response(id, -32602, DEF_REQUIRES_LEF_MESSAGE);
                    };
                    // Store-open mapping, as in the technology tools:
                    // an attached-but-deleted name is the store's
                    // `unknown technology '<name>'`, reported `-32001`
                    // with nothing stored. Conversion failures name
                    // the stored file by its project-relative path,
                    // the string an explicit `lef` for that file
                    // would carry.
                    let library = match TechnologyStore::open(active, attached) {
                        Ok(library) => library,
                        Err(error) => return error_response(id, -32001, &error.to_string()),
                    };
                    let lef_label = format!(".icstudio/technology/{attached}.lef");
                    match def_layout_from_library(&def_text, &library, &path, &lef_label) {
                        Ok(layout) => layout,
                        Err(message) => return error_response(id, -32001, &message),
                    }
                }
            }
            LayoutFormat::Oasis | LayoutFormat::Gds => {
                let bytes = match std::fs::read(&file) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        return error_response(
                            id,
                            -32001,
                            &format!("cannot read layout '{path}': {error}"),
                        );
                    }
                };
                match layout_format.read(&bytes) {
                    Ok(layout) => layout,
                    Err(error) => {
                        return error_response(
                            id,
                            -32001,
                            &format!(
                                "invalid {} layout '{path}': {}",
                                layout_format.as_str(),
                                error.0
                            ),
                        );
                    }
                }
            }
        };
        // The destination `name` wins: the parsed layout is renamed to it
        // before storing (the source library name in the file is discarded;
        // for OASIS the reader names the layout after its top cell). The
        // top cell is unchanged. For DEF, `DefDesign::to_layout` produces
        // a layout whose `name` and `top` are both the DEF design name,
        // with one cell per LEF macro (its OBS rectangles) plus a top cell
        // named after the design holding the component instances and the
        // routed-net path shapes; renaming here therefore changes only
        // `layout.name` to `name`, leaving `layout.top` (the DEF design
        // name), every cell name, and every instance's cell reference
        // unchanged, so the stored layout name may differ from its top
        // cell name.
        layout.name = name.clone();
        // Validate here so a bad name is a named execution error before
        // anything is written, as in `layout.create`.
        if let Err(error) = layout.validate() {
            return error_response(id, -32001, &format!("invalid layout '{name}': {}", error.0));
        }
        // Refuse to clobber a stored layout of the same name, leaving the
        // stored layout untouched.
        let available = match LayoutStore::list(active) {
            Ok(available) => available,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if available.contains(&name) {
            return error_response(id, -32001, &format!("layout '{name}' already exists"));
        }
        // A new layout is based on expected revision 0; the store assigns
        // revision 1 to the first save, as `layout.create`.
        match LayoutStore::save_at(active, 0, &layout) {
            Ok(revision) => {
                // DEF fallback recording: only an import that actually
                // used the workspace-attached technology (format
                // `def`, no explicit `lef`) records that technology
                // in the new layout's per-layout sidecar, after the
                // successful save. An explicit-`lef` DEF import never
                // sets the sidecar, and neither do `oasis|gds`
                // imports. If recording fails the layout stays
                // imported at `revision` but unrecorded (no summary
                // is returned), mirroring the CLI `layout import`
                // decision point: a named `-32001` carrying the store
                // error verbatim and the `layout.attachTechnology`
                // recovery.
                if matches!(layout_format, LayoutFormat::Def)
                    && lef.is_none()
                    && let Some(technology) = attached_name.as_deref()
                    && let Err(error) = LayoutStore::set_technology(active, &name, Some(technology))
                {
                    return error_response(
                        id,
                        -32001,
                        &format!(
                            "layout '{name}' imported at revision {revision} but technology \
                             attachment not recorded: {error} (recovery: \
                             layout.attachTechnology with layout '{name}' and name \
                             '{technology}')"
                        ),
                    );
                }
                tool_result(id, &layout_summary(&layout, revision))
            }
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `layout.route`: route nets of a stored layout against a stored
    /// schematic with the project maze router and commit the result to
    /// the layout's top cell as exactly one revision, mirroring the CLI
    /// `layout route` semantics (see [`execute_layout_route`] for the
    /// association walk, candidate enumeration, the stack derivation
    /// with its optional `layer` selection, and the commit rules).
    ///
    /// Arguments: `layout` and `schematic` are required stored names;
    /// exactly one of `net` (route that one net) and `all` (route every
    /// associated candidate net, default `false`) is required — both or
    /// neither is an invalid parameter (`-32602`). The optional routing
    /// options mirror the CLI bounds: `width`, `clearance` and `grid`
    /// are positive integers in database units, and `viaCost` and
    /// `ripup` are non-negative integers; floats, strings and
    /// out-of-bound values are `-32602` naming the field. Each option
    /// resolves per field (see [`resolve_layout_route_options`]):
    /// an explicit argument wins, else the workspace session file's
    /// `routerOptions` (`<active>/.icstudio/workspace.json`, the same
    /// convention `technology.attached` reads) when present and valid,
    /// else the built-in defaults (width 20, clearance 20, grid 50,
    /// viaCost 50, ripup 0). Only the `routerOptions` key is extracted
    /// from that file (no `schemaVersion`/dock validation, mirroring
    /// the `technology.attached` deviation); a missing file or an
    /// absent/null `routerOptions` falls back to the defaults
    /// silently, while a present-but-malformed `routerOptions` (wrong
    /// types, missing keys other than `grid`, zero width/clearance/
    /// grid) is a named `-32001` execution failure with the GUI
    /// workspace parser's wordings and nothing is routed — as are an
    /// unreadable (other than not-found), non-JSON, or non-object
    /// workspace file. A present `routerOptions` is validated
    /// atomically even when every option is explicit (explicit
    /// arguments override stored values, not their validation),
    /// mirroring the CLI `layout route` resolution. After that
    /// resolution (its atomic precedence unchanged), and only when
    /// no explicit `layer` argument was given, the workspace
    /// session's `lswActiveLayer` pair is extracted for the
    /// `stack[0]` session rung (see [`workspace_lsw_active_layer`]):
    /// an explicit `layer` wins and the session key is then never
    /// consulted, so even a malformed `lswActiveLayer` is ignored;
    /// a missing file or an absent/null `lswActiveLayer` selects
    /// nothing (the legacy first-terminal derivation); a
    /// present-but-malformed `lswActiveLayer` is a named `-32001`
    /// with the workspace extraction wordings and nothing is routed.
    /// That skip covers only this rung: the `routerOptions` atomic
    /// validation earlier still runs first, so a malformed session
    /// file (invalid JSON, a non-object top level, or a malformed
    /// `routerOptions`) still fails exactly as before this rung
    /// existed. After that, the effective technology for this layout (its
    /// per-layout sidecar via [`LayoutStore::technology`], else the
    /// workspace session's `attachedTechnology` through the shared
    /// `technology.attached` extraction, else none) refines the
    /// routing, with the full refinement precedence: explicit
    /// `layer`/typed options > workspace-session `routerOptions`
    /// (and `lswActiveLayer` for `stack[0]`) > attached-LEF
    /// refinement > attached-canonical refinement > the legacy
    /// synthesized stack. The effective technology is loaded once
    /// per call, before any net is routed (see
    /// [`effective_route_technology`]): when a LEF file is stored
    /// under the effective name, its preferred directions and
    /// CUT-derived via sizes replace the synthesized
    /// alternation/sizes per stack entry/pair where the LEF has
    /// evidence, while its per-layer `WIDTH`/`SPACING` values (scaled
    /// at the layout's exact integer DBU-per-micron; a non-integer
    /// derivation with an attached technology is the named `-32001`
    /// from [`layout_dbu_per_micron`] and routes nothing) set each
    /// stack entry's width/clearance override where present (via
    /// spacing, the typed globals, grid and via cost stay the typed
    /// values; stack membership, order and cap are unchanged).
    /// Only when no LEF is stored under the effective name does the
    /// canonical `<effective-name>.ictech` sibling in the same
    /// technology-store directory apply instead: it refines
    /// directions and per-layer widths/clearances (`width_um`/
    /// `spacing_um`, same DBU scaling) with via sizes left
    /// synthesized, since the canonical type carries no CUT
    /// geometry (no `.ictech` writer exists on this surface; the
    /// rung is read-only). A stored LEF always wins and the sibling
    /// is not read (even a garbage sibling beside a valid LEF is
    /// ignored); with neither file stored, the named
    /// `unknown technology '<name>'` error applies unchanged. With
    /// no effective technology the routing and output are exactly
    /// the legacy behaviour, and no output member records the rung
    /// that supplied the technology. A corrupt per-layout sidecar is
    /// its named `-32001` verbatim and never falls back to the
    /// workspace attachment; likewise a present-but-malformed
    /// `attachedTechnology`, a corrupt canonical sibling (when
    /// consulted: its PDK decode wording verbatim, never a fallback
    /// to the legacy stack), or an effective-but-deleted technology
    /// (`unknown technology '<name>'`), is a named `-32001` and
    /// nothing is routed — the malformed-`routerOptions` validation
    /// above still takes precedence, since the attachment is loaded
    /// only after option resolution succeeds.
    /// The optional `layer` string (`N` or `N/D`, non-negative integer
    /// layer and datatype) selects `stack[0]` under the GUI rules —
    /// a bare number resolves to the smallest datatype present for
    /// that layer, an explicit pair must be present exactly — and a
    /// malformed or non-string value is `-32602` naming `layer`;
    /// absent `layer`, the workspace-session `lswActiveLayer` pair
    /// (when present) is `stack[0]` as an exact pair, and absent
    /// both the first terminal shape's pair is `stack[0]` as before.
    /// An absent selected layer or pair is a named `-32001`
    /// execution failure and commits nothing (with session
    /// provenance for a session pair).
    /// All argument validation happens before the active-project check,
    /// so an invalid call reports `-32602` even with no active project
    /// configured; a valid call without one reports `-32003`. Unknown
    /// layout or schematic names, a net with fewer than two distinct
    /// associated shape centres, zero routed nets, and store failures
    /// (including a revision conflict at the single commit, reported
    /// with the store wording) are named execution failures (`-32001`)
    /// and commit nothing. Partial success under `all:true` commits its
    /// successes in the one revision, like the CLI; for a single net
    /// `ripup` is inert (no routed victim net exists to rip up), as in
    /// the CLI.
    ///
    /// On success the structured result has the CLI-identical keys
    /// `{layout, schematic, mode, net?, routed, failed, skipped,
    /// revision, shapesAdded}`: `mode` is `"net"` or `"all"`, `net` is
    /// present only in single-net mode, `failed` entries are
    /// `{net, error}` capped at 64, `revision` is the new store
    /// revision, and `shapesAdded` counts the shapes appended to the
    /// top cell. The option-resolution source (explicit, workspace,
    /// or default) and the attached-technology refinement add no
    /// output keys.
    pub(crate) fn layout_route_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let net = match optional_string(arguments, "net") {
            Ok(net) => net,
            Err(_) => {
                return error_response(id, -32602, "layout.route 'net' must be a string");
            }
        };
        let all = match optional_bool(arguments, "all") {
            Ok(all) => all,
            Err(_) => {
                return error_response(id, -32602, "layout.route 'all' must be a boolean");
            }
        };
        let width = match layout_route_positive_option(arguments, "width") {
            Ok(width) => width,
            Err(message) => return error_response(id, -32602, &message),
        };
        let clearance = match layout_route_positive_option(arguments, "clearance") {
            Ok(clearance) => clearance,
            Err(message) => return error_response(id, -32602, &message),
        };
        let grid = match layout_route_positive_option(arguments, "grid") {
            Ok(grid) => grid,
            Err(message) => return error_response(id, -32602, &message),
        };
        let via_cost = match layout_route_non_negative_option(arguments, "viaCost") {
            Ok(via_cost) => via_cost,
            Err(message) => return error_response(id, -32602, &message),
        };
        let ripup = match layout_route_non_negative_option(arguments, "ripup") {
            Ok(Some(ripup)) => match usize::try_from(ripup) {
                Ok(ripup) => Some(ripup),
                Err(_) => {
                    return error_response(
                        id,
                        -32602,
                        "layout.route 'ripup' requires a non-negative integer",
                    );
                }
            },
            Ok(None) => None,
            Err(message) => return error_response(id, -32602, &message),
        };
        let layer = match layout_route_layer_option(arguments) {
            Ok(layer) => layer,
            Err(message) => return error_response(id, -32602, &message),
        };
        match (net.is_some(), all) {
            (true, true) => {
                return error_response(
                    id,
                    -32602,
                    "layout.route accepts either 'net' or 'all', not both",
                );
            }
            (false, false) => {
                return error_response(
                    id,
                    -32602,
                    "layout.route requires 'net' or 'all': exactly one of \"net\" \
                     or \"all\":true must be given",
                );
            }
            _ => {}
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Option resolution (explicit > workspace `routerOptions` >
        // built-in defaults) happens here, after the active-project
        // check: the workspace file lives under the active project.
        // A malformed workspace `routerOptions` is a named `-32001`
        // execution failure and routes nothing.
        let options =
            match resolve_layout_route_options(active, width, clearance, grid, via_cost, ripup) {
                Ok(options) => options,
                Err(message) => return error_response(id, -32001, &message),
            };
        // Session stack rung, after option resolution and before any
        // stack derivation: explicit `layer` > workspace-session
        // `lswActiveLayer` > first-terminal legacy. An explicit
        // `layer` wins outright and the session key is never
        // consulted (even a malformed `lswActiveLayer` is ignored);
        // absent/null/missing selects nothing; a present-but-malformed
        // session pair is a named `-32001` here and routes nothing.
        let layer = match layer {
            Some(explicit) => Some(explicit),
            None => match workspace_lsw_active_layer(active) {
                Ok(session) => session,
                Err(message) => return error_response(id, -32001, &message),
            },
        };
        // Effective-technology refinement (per-layout sidecar >
        // per-cell registry > per-library registry > workspace
        // attachment for the name; then stored LEF > canonical
        // `<name>.ictech` sibling for the file), loaded once per
        // call after option resolution succeeds (see
        // `effective_route_technology` for the ordering and the
        // never-fall-back corrupt/ambiguous/deleted rules; a
        // missing project snapshot skips the library rung silently,
        // see `effective_technology_name`): absent attachment is
        // `None` and routes exactly as before; a corrupt sidecar, an
        // ambiguous cell/library rung, a malformed
        // snapshot/view-links/registry/workspace attachment, a
        // corrupt canonical sibling (when consulted), or an
        // effective-but-deleted technology (neither file stored) is
        // a named `-32001` here, before anything is routed. With a
        // technology present, `execute_layout_route` derives the
        // layout's exact integer DBU-per-micron for its per-layer
        // widths/clearances (a non-integer derivation is likewise a
        // named `-32001` there, before routing); with none it never
        // derives it.
        let attached_technology = match effective_route_technology(active, &layout_name) {
            Ok(technology) => technology,
            Err(message) => return error_response(id, -32001, &message),
        };
        match execute_layout_route(
            active,
            &layout_name,
            &schematic_name,
            net.as_deref(),
            &options,
            layer,
            attached_technology.as_ref().map(|t| t.borrowed()),
        ) {
            Ok(summary) => tool_result(id, &summary),
            Err(message) => error_response(id, -32001, &message),
        }
    }

    /// `layout.attachTechnology`: record the stored technology `name`
    /// as the per-layout technology of the stored layout `layout`
    /// (its `<layout>.tech` sidecar via
    /// [`LayoutStore::set_technology`]), the headless writer for the
    /// per-layout rung of the effective-technology precedence.
    ///
    /// Precedence for consumers that resolve an effective technology
    /// (`layout.route` refinement through
    /// [`effective_route_technology`] and `drc.run` with
    /// `rulesFromAttached:true` through
    /// [`effective_layout_technology_library`]): this per-layout
    /// sidecar first, then the per-library registry assignment for
    /// a library the layout is linked from, then the
    /// workspace-session attachment (`technology.attach`), then
    /// none. A DEF `layout.import` that
    /// fell back to the workspace-attached technology records that
    /// same sidecar automatically; an explicit-`lef` DEF import never
    /// sets it. A missing or wrong-typed `layout` or `name` is an
    /// invalid parameter (`-32602` naming the field), checked before
    /// the active-project requirement (`-32003`), as in the
    /// neighbouring technology tools. Both the layout (the
    /// list-membership check shared with `layout.route`, `unknown
    /// layout '<layout>'; available: ...`) and the technology (the
    /// `technology.attach`
    /// store-list membership, `unknown technology '<name>'`) are
    /// validated BEFORE anything is written: an unknown layout or
    /// technology, or any store failure, is a named `-32001` carrying
    /// the store wording verbatim and leaves any existing sidecar
    /// untouched. On success the structured result is
    /// `{"layout":"<layout>","technology":"<name>"}` and no layout
    /// revision is bumped (the sidecar write never touches the
    /// stream, revision, history, or journal).
    pub(crate) fn layout_attach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout = match required_string(arguments, "layout") {
            Ok(layout) => layout,
            Err(message) if message.contains("'layout'") => {
                return error_response(id, -32602, &message);
            }
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'layout': {message}; expected a string"),
                );
            }
        };
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) if message.contains("'name'") => {
                return error_response(id, -32602, &message);
            }
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'name': {message}; expected a string"),
                );
            }
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Validate the layout first (the list-membership check),
        // then the technology against the store (the
        // `technology.attach` membership check) -- both before any
        // sidecar write, so a failure leaves it untouched.
        let layouts = match LayoutStore::list(active) {
            Ok(layouts) => layouts,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !layouts.contains(&layout) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown layout '{layout}'; available: {}",
                    route_bounded_names(&layouts)
                ),
            );
        }
        let technologies = match TechnologyStore::list(active) {
            Ok(technologies) => technologies,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !technologies.contains(&name) {
            return error_response(id, -32001, &format!("unknown technology '{name}'"));
        }
        match LayoutStore::set_technology(active, &layout, Some(&name)) {
            Ok(()) => tool_result(
                id,
                &format!(
                    "{{\"layout\":{},\"technology\":{}}}",
                    json_string(&layout),
                    json_string(&name)
                ),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `layout.detachTechnology`: clear the per-layout technology
    /// sidecar of the stored layout `layout`
    /// ([`LayoutStore::set_technology`] with `None`), so the layout
    /// falls back to the per-library assignment, then the
    /// workspace-session attachment (then to none)
    /// in the effective-technology precedence (`layout.route`
    /// through [`effective_route_technology`] and `drc.run`
    /// `rulesFromAttached` through
    /// [`effective_layout_technology_library`]). Takes only `layout`.
    ///
    /// A missing or wrong-typed `layout` is an invalid parameter
    /// (`-32602` naming the field), checked before the
    /// active-project requirement (`-32003`). The layout is validated
    /// (the list-membership check shared with `layout.route`) before
    /// anything is written: an unknown layout is a named `-32001`
    /// (`unknown layout '<layout>'; available: ...`), store failures are `-32001`
    /// with the store wording verbatim, and both leave any sidecar
    /// untouched. The detach is idempotent for a layout with no
    /// sidecar: it succeeds and clears nothing. On success the
    /// structured result is `{"layout":"<layout>","technology":null}`
    /// and no layout revision is bumped.
    pub(crate) fn layout_detach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout = match required_string(arguments, "layout") {
            Ok(layout) => layout,
            Err(message) if message.contains("'layout'") => {
                return error_response(id, -32602, &message);
            }
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'layout': {message}; expected a string"),
                );
            }
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let layouts = match LayoutStore::list(active) {
            Ok(layouts) => layouts,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !layouts.contains(&layout) {
            return error_response(
                id,
                -32001,
                &format!(
                    "unknown layout '{layout}'; available: {}",
                    route_bounded_names(&layouts)
                ),
            );
        }
        match LayoutStore::set_technology(active, &layout, None) {
            Ok(()) => tool_result(
                id,
                &format!(
                    "{{\"layout\":{},\"technology\":null}}",
                    json_string(&layout)
                ),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(layer: u16, preferred_direction: PreferredDirection) -> RoutingLayer {
        RoutingLayer {
            layer,
            datatype: 0,
            preferred_direction,
            width: None,
            clearance: None,
        }
    }

    #[test]
    fn layout_route_builder_emits_consecutive_vias() {
        let options = LayoutRouteOptions {
            width: 40,
            clearance: 30,
            grid: 25,
            via_cost: 7,
            ripup_iterations: 3,
        };

        // One layer: legacy options (empty layers/vias, zero via cost).
        let single = vec![layer(1, PreferredDirection::Horizontal)];
        let built = layout_route_router_options((1, 0), &single, &options, &[]);
        assert!(built.layers.is_empty(), "legacy single-layer stack");
        assert_eq!(built.vias, Vec::<ViaSpec>::new());
        assert_eq!(built.via_cost, 0, "typed via cost ignored on one layer");
        assert_eq!((built.layer, built.datatype), (1, 0));

        // Two layers: exactly one via, unchanged from the historical
        // single-pair builder.
        let two = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
        ];
        let built = layout_route_router_options((10, 0), &two, &options, &[]);
        assert_eq!(built.layers, two);
        assert_eq!(
            built.vias,
            vec![ViaSpec {
                from_layer: 10,
                to_layer: 11,
                size: 40,
                spacing: 30,
            }]
        );
        assert_eq!(built.via_cost, 7);

        // Three layers: two specs in stack order.
        let three = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
            layer(12, PreferredDirection::Horizontal),
        ];
        let built = layout_route_router_options((10, 0), &three, &options, &[]);
        assert_eq!(built.layers, three);
        assert_eq!(
            built.vias,
            vec![
                ViaSpec {
                    from_layer: 10,
                    to_layer: 11,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 11,
                    to_layer: 12,
                    size: 40,
                    spacing: 30,
                },
            ]
        );
        assert_eq!(built.via_cost, 7);

        // Four layers: three specs in stack order.
        let four = vec![
            layer(10, PreferredDirection::Horizontal),
            layer(11, PreferredDirection::Vertical),
            layer(12, PreferredDirection::Horizontal),
            layer(13, PreferredDirection::Vertical),
        ];
        let built = layout_route_router_options((10, 0), &four, &options, &[]);
        assert_eq!(built.layers, four);
        assert_eq!(
            built.vias,
            vec![
                ViaSpec {
                    from_layer: 10,
                    to_layer: 11,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 11,
                    to_layer: 12,
                    size: 40,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 12,
                    to_layer: 13,
                    size: 40,
                    spacing: 30,
                },
            ]
        );
        assert_eq!(built.via_cost, 7);
        assert_eq!(
            (built.width, built.clearance, built.grid),
            (40, 30, 25),
            "typed values carried through"
        );
        assert_eq!(built.max_ripup_iterations, 3);
    }

    #[test]
    fn layout_route_attached_lef_overrides_directions_and_via_sizes() {
        // Interleaved CUT layers under the DEF-import numbering:
        // metal1 (1,0), via1 (2,1), metal2 (3,2), via2 (4,3),
        // metal3 (5,4). Directions are anti-alternation for a
        // [(1,0), (3,2), (5,4)] stack (alternation H/V/H; LEF V/H
        // for the first two, metal3 declares no direction and so
        // keeps the alternation). VIA12's CUT rect is 0.10 um at
        // 1000 DBU/um = 100 DBU; no via covers metal2-metal3, so
        // that pair keeps the synthesized (typed-width) size.
        let library = parse_lef(
            "UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
             LAYER metal1\n TYPE ROUTING ;\n DIRECTION VERTICAL ;\n WIDTH 0.20 ;\n SPACING 0.40 ;\nEND metal1\n\
             LAYER via1\n TYPE CUT ;\n WIDTH 0.10 ;\nEND via1\n\
             LAYER metal2\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n WIDTH 0.20 ;\n SPACING 0.40 ;\nEND metal2\n\
             LAYER via2\n TYPE CUT ;\n WIDTH 0.10 ;\nEND via2\n\
             LAYER metal3\n TYPE ROUTING ;\n WIDTH 0.20 ;\nEND metal3\n\
             VIA VIA12\n\
              LAYER metal1 ;\n RECT -0.10 -0.10 0.10 0.10 ;\n\
              LAYER via1 ;\n RECT -0.05 -0.05 0.05 0.05 ;\n\
              LAYER metal2 ;\n RECT -0.10 -0.10 0.10 0.10 ;\n\
             END VIA12\n",
        )
        .expect("attached LEF fixture parses");
        let mut stack = vec![
            RoutingLayer {
                layer: 1,
                datatype: 0,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 3,
                datatype: 2,
                preferred_direction: PreferredDirection::Vertical,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 5,
                datatype: 4,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
        ];
        let via_sizes = layout_route_apply_attached_overrides(&mut stack, Some(&library));
        assert_eq!(
            stack
                .iter()
                .map(|entry| entry.preferred_direction)
                .collect::<Vec<_>>(),
            vec![
                PreferredDirection::Vertical,
                PreferredDirection::Horizontal,
                PreferredDirection::Horizontal,
            ],
            "LEF directions replace the alternation incl. stack[0]; \
             the directionless metal3 keeps its alternation entry"
        );
        assert_eq!(via_sizes, vec![Some(100), None]);

        let options = LayoutRouteOptions {
            width: 40,
            clearance: 30,
            grid: 25,
            via_cost: 7,
            ripup_iterations: 3,
        };
        let built = layout_route_router_options((1, 0), &stack, &options, &via_sizes);
        assert_eq!(built.layers, stack, "membership/order/cap unchanged");
        assert_eq!(
            built.vias,
            vec![
                ViaSpec {
                    from_layer: 1,
                    to_layer: 3,
                    size: 100,
                    spacing: 30,
                },
                ViaSpec {
                    from_layer: 3,
                    to_layer: 5,
                    size: 40,
                    spacing: 30,
                },
            ],
            "the LEF CUT size replaces the typed width for the first \
             pair while spacing stays the typed clearance on both pairs"
        );

        // No attached library: the stack is untouched and every via
        // keeps its synthesized size (the legacy path).
        let mut legacy = stack.clone();
        for entry in &mut legacy {
            entry.preferred_direction = PreferredDirection::Horizontal;
        }
        let sizes = layout_route_apply_attached_overrides(&mut legacy, None);
        assert!(sizes.is_empty());
        assert!(
            legacy
                .iter()
                .all(|entry| entry.preferred_direction == PreferredDirection::Horizontal)
        );
    }

    #[test]
    fn layout_route_attached_lef_widths_and_clearances_per_layer() {
        // Differing per-layer WIDTH/SPACING under the DEF-import
        // numbering (metal1 (1,0), via1 (2,1), metal2 (3,2), via2
        // (4,3), metal3 (5,4)): at 1000 DBU/um the widths are
        // 40/80/(absent) and the clearances 20/30/(absent), so the
        // stack entries gain exactly those overrides, with the
        // absent ones keeping the `None` global fallback.
        let library = parse_lef(
            "UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
             LAYER metal1\n TYPE ROUTING ;\n WIDTH 0.04 ;\n SPACING 0.02 ;\nEND metal1\n\
             LAYER via1\n TYPE CUT ;\n WIDTH 0.10 ;\nEND via1\n\
             LAYER metal2\n TYPE ROUTING ;\n WIDTH 0.08 ;\n SPACING 0.03 ;\nEND metal2\n\
             LAYER via2\n TYPE CUT ;\n WIDTH 0.10 ;\nEND via2\n\
             LAYER metal3\n TYPE ROUTING ;\nEND metal3\n",
        )
        .expect("attached LEF fixture parses");
        let mut stack = vec![
            layer(1, PreferredDirection::Horizontal),
            RoutingLayer {
                layer: 3,
                datatype: 2,
                preferred_direction: PreferredDirection::Vertical,
                width: None,
                clearance: None,
            },
            RoutingLayer {
                layer: 5,
                datatype: 4,
                preferred_direction: PreferredDirection::Horizontal,
                width: None,
                clearance: None,
            },
        ];
        layout_route_apply_attached_widths_clearances(&mut stack, Some(&library), Some(1000));
        assert_eq!(
            stack.iter().map(|entry| entry.width).collect::<Vec<_>>(),
            vec![Some(40), Some(80), None],
            "per-layer WIDTH overrides; the WIDTH-less metal3 keeps None"
        );
        assert_eq!(
            stack
                .iter()
                .map(|entry| entry.clearance)
                .collect::<Vec<_>>(),
            vec![Some(20), Some(30), None],
            "per-layer SPACING overrides; the SPACING-less metal3 keeps None"
        );

        // No attached library (or no derived DBU): the `None`
        // baseline is untouched, so the legacy options are identical.
        let mut legacy = vec![
            layer(1, PreferredDirection::Horizontal),
            layer(3, PreferredDirection::Vertical),
        ];
        layout_route_apply_attached_widths_clearances(&mut legacy, None, None);
        layout_route_apply_attached_widths_clearances(&mut legacy, Some(&library), None);
        assert!(
            legacy
                .iter()
                .all(|entry| entry.width.is_none() && entry.clearance.is_none()),
            "absent attachment leaves every override None: {legacy:?}"
        );
    }

    #[test]
    fn layout_route_attached_dbu_resolver_only_with_library() {
        // The DBU-per-micron derivation is reachable only with an
        // attached library: a non-integer layout (3e-9 m/DBU) errors
        // named when attached and is `None` (never derived) when not.
        let library = parse_lef(
            "UNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\n\
             LAYER metal1\n TYPE ROUTING ;\n WIDTH 0.04 ;\nEND metal1\n",
        )
        .expect("attached LEF fixture parses");
        let bad = Layout {
            name: "route".to_string(),
            dbu_in_meters: 3e-9,
            top: "TOP".to_string(),
            cells: BTreeMap::new(),
        };
        let error = layout_route_attached_dbu_per_micron(&bad, Some(&library)).unwrap_err();
        assert!(
            error.contains("cannot derive dbu_per_micron for layout 'route'"),
            "{error}"
        );
        assert_eq!(
            layout_route_attached_dbu_per_micron(&bad, None),
            Ok(None),
            "absent attachment never derives the DBU"
        );
        let good = Layout {
            dbu_in_meters: 1e-9,
            ..bad
        };
        assert_eq!(
            layout_route_attached_dbu_per_micron(&good, Some(&library)),
            Ok(Some(1000))
        );
        assert_eq!(layout_route_attached_dbu_per_micron(&good, None), Ok(None));
    }

    /// LEF fixture for the canonical equivalence test: a
    /// MASTERSLICE layer first (excluded before indexing), then
    /// routing metal1 `(1, 0)` VERTICAL, CUT via1 `(2, 1)`, routing
    /// metal2 `(3, 2)` lowercase-horizontal, routing metal3
    /// `(4, 3)` DIRECTION ANY with WIDTH but no SPACING, routing
    /// metal4 `(5, 4)` with no routing statements, plus a VIA12
    /// whose CUT rect is 0.20 um across (400 DBU at 2000 DBU/um).
    /// MCP-local mirror of the CLI canonical fixture.
    fn route_canonical_equivalence_lef() -> String {
        r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
LAYER metal1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.20 ;
  SPACING 0.10 ;
  PITCH 0.40 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION horizontal ;
  WIDTH 0.30 ;
  SPACING 0.05 ;
  PITCH 0.35 ;
END metal2
LAYER metal3
  TYPE ROUTING ;
  DIRECTION ANY ;
  WIDTH 0.10 ;
END metal3
LAYER metal4
  TYPE ROUTING ;
END metal4
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
END LIBRARY
"#
        .to_string()
    }

    /// Hand-built canonical technology for the canonical-only
    /// route tests: metal1 `(1, 0)` HORIZONTAL WIDTH/SPACING
    /// 0.30/0.05 um, CUT `(2, 1)`, metal2 `(3, 2)` VERTICAL
    /// 0.20/0.08 um, with pitches present to prove they are
    /// ignored en route.
    fn route_canonical_technology() -> icstudio_pdk::Technology {
        let mut technology =
            icstudio_pdk::Technology::create("routetech", 1000).expect("create technology");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                    Some("HORIZONTAL".to_string()),
                    Some(0.30),
                    Some(0.05),
                    Some(0.60),
                ),
            )
            .expect("add metal1");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("via1", "cut", 2, 1).with_routing_attributes(
                    None,
                    Some(0.20),
                    Some(0.20),
                    None,
                ),
            )
            .expect("add via1");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("metal2", "drawing", 3, 2).with_routing_attributes(
                    Some("VERTICAL".to_string()),
                    Some(0.20),
                    Some(0.08),
                    Some(0.40),
                ),
            )
            .expect("add metal2");
        technology
    }

    /// Writes `technology` as the canonical sibling
    /// `<root>/.icstudio/technology/<name>.ictech` (PdkCodec text)
    /// -- the canonical-only fixture state: no `<name>.lef` is
    /// stored, so only the canonical rung can apply.
    fn write_canonical_route_technology(
        root: &Path,
        name: &str,
        technology: &icstudio_pdk::Technology,
    ) {
        let directory = TechnologyStore::root(root);
        std::fs::create_dir_all(&directory).unwrap();
        let text = icstudio_pdk::PdkCodec::serialize(technology).expect("serialize canonical");
        std::fs::write(directory.join(format!("{name}.ictech")), text).unwrap();
    }

    #[test]
    fn canonical_route_attributes_match_lef_stack_helpers() {
        let lef = parse_lef(&route_canonical_equivalence_lef()).expect("parse equivalence LEF");
        // Same fixture through the canonical bridge:
        // LEF -> lefdef mirror view -> icstudio_pdk::Technology.
        let canonical = icstudio_pdk::Technology::from_lef_technology(&lef.to_technology("demo"))
            .expect("bridge to canonical technology");
        // MASTERSLICE (OVERLAP) never reaches the canonical type,
        // exactly as on the LEF-helper path.
        assert!(
            canonical
                .layers()
                .values()
                .all(|layer| layer.name != "OVERLAP")
        );

        // metal1 V, CUT (2,1), metal2 H, metal3 ANY, metal4 absent,
        // foreign, wrong-datatype x2, duplicate metal1.
        let stack = [
            (1, 0),
            (2, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (99, 98),
            (1, 1),
            (3, 0),
            (1, 0),
        ];
        assert_eq!(
            canonical_preferred_directions_for_stack(&canonical, &stack),
            lef.preferred_directions_for_stack(&stack),
            "canonical directions equal LEF directions (pitch ignored both sides)"
        );
        assert_eq!(
            canonical_preferred_directions_for_stack(&canonical, &stack),
            vec![
                Some(PreferredDirection::Vertical),
                None,
                Some(PreferredDirection::Horizontal),
                None,
                None,
                None,
                None,
                None,
                Some(PreferredDirection::Vertical),
            ]
        );
        // Widths (WIDTH) and clearances (SPACING) agree at every
        // caller DBU, including the non-positive cases (all None).
        for dbu_per_micron in [1000, 2000, 0, -5] {
            assert_eq!(
                canonical_widths_for_stack(&canonical, &stack, dbu_per_micron),
                lef.widths_for_stack(&stack, dbu_per_micron),
                "canonical widths equal LEF widths at {dbu_per_micron} DBU/um"
            );
            assert_eq!(
                canonical_clearances_for_stack(&canonical, &stack, dbu_per_micron),
                lef.clearances_for_stack(&stack, dbu_per_micron),
                "canonical clearances equal LEF clearances at {dbu_per_micron} DBU/um"
            );
        }
        assert_eq!(
            canonical_widths_for_stack(&canonical, &stack, 1000),
            vec![
                Some(200),
                None,
                Some(300),
                Some(100),
                None,
                None,
                None,
                None,
                Some(200),
            ]
        );
        assert_eq!(
            canonical_clearances_for_stack(&canonical, &stack, 1000),
            vec![
                Some(100),
                None,
                Some(50),
                None,
                None,
                None,
                None,
                None,
                Some(100),
            ]
        );
        // Via sizes are the documented divergence: the LEF path
        // derives 400 from the CUT rect at 2000 DBU/um, while the
        // canonical path has no CUT geometry and yields `None`
        // (synthesized typed width) for every adjacent pair --
        // aligned with `windows(2)` on both sides, never fabricated.
        assert_eq!(lef.via_sizes_for_stack(&[(1, 0), (3, 2)]), vec![Some(400)]);
        assert_eq!(canonical_via_sizes_for_stack(&[(1, 0), (3, 2)]), vec![None]);
        assert_eq!(canonical_via_sizes_for_stack(&stack).len(), stack.len() - 1);
        assert_eq!(
            canonical_via_sizes_for_stack(&[]),
            Vec::<Option<i64>>::new()
        );
        assert_eq!(
            canonical_via_sizes_for_stack(&[(1, 0)]),
            Vec::<Option<i64>>::new()
        );
    }

    #[test]
    fn canonical_hand_built_technology_flows_and_excludes_masterslice() {
        let mut technology =
            icstudio_pdk::Technology::create("hand", 1000).expect("create technology");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("metal1", "drawing", 68, 20).with_routing_attributes(
                    Some("Horizontal".to_string()),
                    Some(0.25),
                    Some(0.10),
                    Some(0.50),
                ),
            )
            .expect("add metal1");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("via1", "cut", 69, 20).with_routing_attributes(
                    Some("VERTICAL".to_string()),
                    Some(0.30),
                    Some(0.30),
                    None,
                ),
            )
            .expect("add cut");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("metal2", "drawing", 70, 20).with_routing_attributes(
                    Some("ANY".to_string()),
                    None,
                    Some(0.20),
                    None,
                ),
            )
            .expect("add metal2");
        // Masterslice mirrors: by NAME and by PURPOSE (the
        // canonical type retains no LEF TYPE; the bridge already
        // excluded type-based masterslice layers).
        technology
            .add_layer(
                icstudio_pdk::Layer::new("MASTERSLICE", "drawing", 71, 20).with_routing_attributes(
                    Some("HORIZONTAL".to_string()),
                    Some(0.90),
                    Some(0.90),
                    None,
                ),
            )
            .expect("add masterslice-named");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("ovl", "masterslice", 67, 20).with_routing_attributes(
                    Some("VERTICAL".to_string()),
                    Some(0.90),
                    Some(0.90),
                    None,
                ),
            )
            .expect("add masterslice-purpose");
        technology
            .add_layer(icstudio_pdk::Layer::new("bare", "drawing", 72, 20))
            .expect("add bare");
        technology
            .add_layer(
                icstudio_pdk::Layer::new("zero", "drawing", 73, 20).with_routing_attributes(
                    Some("DIAGONAL".to_string()),
                    Some(0.0),
                    Some(0.0004),
                    None,
                ),
            )
            .expect("add zero");

        let stack = [
            (68, 20),
            (69, 20),
            (70, 20),
            (71, 20),
            (67, 20),
            (72, 20),
            (73, 20),
            (68, 21),
        ];
        assert_eq!(
            canonical_preferred_directions_for_stack(&technology, &stack),
            vec![
                Some(PreferredDirection::Horizontal),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ],
            "H/V map; ANY/other/absent/cut/masterslice/wrong-datatype are None"
        );
        assert_eq!(
            canonical_widths_for_stack(&technology, &stack, 1000),
            vec![Some(250), None, None, None, None, None, None, None,],
            "width_um flows; cut/masterslice/absent/zero/wrong-pair are None"
        );
        assert_eq!(
            canonical_clearances_for_stack(&technology, &stack, 1000),
            vec![Some(100), None, Some(200), None, None, None, None, None,],
            "spacing_um flows to clearance; sub-half-DBU 0.0004um is None"
        );
        assert_eq!(
            canonical_widths_for_stack(&technology, &stack, 0),
            vec![None; 8],
            "non-positive DBU scales nothing, as on the LEF path"
        );

        // Application onto a synthesized-alternation stack:
        // directions replace only where canonical evidence is
        // Some; widths/clearances land only where Some.
        fn entry(layer: u16, datatype: u16, direction: PreferredDirection) -> RoutingLayer {
            RoutingLayer {
                layer,
                datatype,
                preferred_direction: direction,
                width: None,
                clearance: None,
            }
        }
        let mut route_stack: Vec<RoutingLayer> = stack
            .iter()
            .enumerate()
            .map(|(index, &(layer, datatype))| {
                entry(
                    layer,
                    datatype,
                    if index % 2 == 0 {
                        PreferredDirection::Vertical
                    } else {
                        PreferredDirection::Horizontal
                    },
                )
            })
            .collect();
        let sizes = apply_layout_route_canonical_overrides(&mut route_stack, Some(&technology));
        assert_eq!(
            sizes,
            vec![None; 7],
            "canonical via sizes are all synthesized"
        );
        assert_eq!(
            route_stack
                .iter()
                .map(|entry| entry.preferred_direction)
                .collect::<Vec<_>>(),
            vec![
                PreferredDirection::Horizontal,
                PreferredDirection::Horizontal,
                PreferredDirection::Vertical,
                PreferredDirection::Horizontal,
                PreferredDirection::Vertical,
                PreferredDirection::Horizontal,
                PreferredDirection::Vertical,
                PreferredDirection::Horizontal,
            ],
            "only the metal1 evidence replaces the alternation"
        );
        let layout = Layout {
            name: "route".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells: BTreeMap::new(),
        };
        apply_layout_route_canonical_widths_clearances(
            &mut route_stack,
            Some(&technology),
            &layout,
        )
        .expect("apply canonical widths/clearances");
        assert_eq!(
            (route_stack[0].width, route_stack[0].clearance),
            (Some(250), Some(100))
        );
        assert_eq!(
            (route_stack[2].width, route_stack[2].clearance),
            (None, Some(200))
        );
        assert!(route_stack[1..].iter().enumerate().all(|(index, entry)| {
            (index == 1 && entry.width.is_none() && entry.clearance == Some(200))
                || (index != 1 && entry.width.is_none() && entry.clearance.is_none())
        }));

        // Non-integer-DBU layout with a canonical technology: the
        // same named failure as the LEF rung, before any entry is
        // touched; with no technology nothing is derived.
        let mut bad_layout = Layout {
            dbu_in_meters: 3e-9,
            ..layout
        };
        bad_layout.name = "route".to_string();
        let mut plain: Vec<RoutingLayer> = stack
            .iter()
            .map(|&(layer, datatype)| entry(layer, datatype, PreferredDirection::Horizontal))
            .collect();
        let before = plain.clone();
        apply_layout_route_canonical_widths_clearances(&mut plain, None, &bad_layout)
            .expect("absent canonical technology derives no DBU");
        assert_eq!(plain, before);
        let message = apply_layout_route_canonical_widths_clearances(
            &mut plain,
            Some(&technology),
            &bad_layout,
        )
        .expect_err("non-integer DBU with canonical technology is a named failure");
        assert!(
            message.contains("cannot derive dbu_per_micron"),
            "{message}"
        );
        assert_eq!(plain, before, "failure leaves stack untouched");
        assert_eq!(
            apply_layout_route_canonical_overrides(&mut plain, None),
            Vec::<Option<i64>>::new(),
            "no canonical technology: no overrides, legacy stack"
        );
        assert_eq!(plain, before);
    }

    #[test]
    fn effective_route_technology_loader_rungs() {
        fn loader_root(label: &str) -> std::path::PathBuf {
            static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "icstudio-mcp-route-canonical-loader-{label}-{}-{sequence}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            icstudio_project::ProjectStore::create(
                &root,
                "routecanonical",
                icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
            )
            .expect("create project");
            let layout = Layout {
                name: "route".to_string(),
                dbu_in_meters: 1e-9,
                top: "TOP".to_string(),
                cells: [(
                    "TOP".to_string(),
                    LayoutCell {
                        labels: Vec::new(),
                        name: "TOP".to_string(),
                        shapes: Vec::new(),
                        instances: Vec::new(),
                    },
                )]
                .into_iter()
                .collect(),
            };
            LayoutStore::save(&root, &layout).expect("save layout");
            root
        }
        fn attach_workspace(root: &Path, name: &str) {
            let session = root.join(".icstudio");
            std::fs::create_dir_all(&session).unwrap();
            std::fs::write(
                session.join("workspace.json"),
                format!("{{\"attachedTechnology\":\"{name}\"}}"),
            )
            .unwrap();
        }

        // Corrupt canonical sibling (no LEF): the PDK decode
        // wording surfaces verbatim, nothing falls back.
        let corrupt = loader_root("corrupt");
        write_canonical_route_technology(&corrupt, "routetech", &route_canonical_technology());
        std::fs::write(
            TechnologyStore::root(&corrupt).join("routetech.ictech"),
            "not a canonical technology\n",
        )
        .unwrap();
        attach_workspace(&corrupt, "routetech");
        let message = match effective_route_technology(&corrupt, "route") {
            Err(message) => message,
            other => panic!("expected named canonical decode failure, got {other:?}"),
        };
        assert!(message.contains("unsupported PDK header"), "{message}");
        let _ = std::fs::remove_dir_all(corrupt);

        // Valid canonical sibling (no LEF): the canonical rung.
        let canonical_root = loader_root("valid");
        write_canonical_route_technology(
            &canonical_root,
            "routetech",
            &route_canonical_technology(),
        );
        attach_workspace(&canonical_root, "routetech");
        assert!(
            !TechnologyStore::path(&canonical_root, "routetech")
                .unwrap()
                .exists(),
            "fixture is canonical-only: no LEF stored"
        );
        let loaded =
            effective_route_technology(&canonical_root, "route").expect("load canonical rung");
        assert!(
            matches!(&loaded, Some(EffectiveRouteTechnology::Canonical(_))),
            "canonical sibling loads when no LEF is stored: {loaded:?}"
        );
        let _ = std::fs::remove_dir_all(canonical_root);

        // Neither file under the attached name: the LEF store's
        // named unknown-technology error, unchanged.
        let missing = loader_root("missing");
        attach_workspace(&missing, "ghosttech");
        let message = match effective_route_technology(&missing, "route") {
            Err(message) => message,
            other => panic!("expected unknown-technology failure, got {other:?}"),
        };
        assert!(
            message.contains("unknown technology 'ghosttech'"),
            "{message}"
        );
        let _ = std::fs::remove_dir_all(missing);

        // Valid LEF plus corrupt canonical sibling: LEF wins and
        // the canonical file is never read.
        let lef_root = loader_root("lefpluscorrupt");
        TechnologyStore::save_new(
            &lef_root,
            "routetech",
            &parse_lef(&route_canonical_equivalence_lef()).unwrap(),
        )
        .unwrap();
        let directory = TechnologyStore::root(&lef_root);
        std::fs::write(directory.join("routetech.ictech"), "garbage\n").unwrap();
        attach_workspace(&lef_root, "routetech");
        let loaded = effective_route_technology(&lef_root, "route").expect("load LEF rung");
        assert!(
            matches!(&loaded, Some(EffectiveRouteTechnology::Lef(_))),
            "LEF present: canonical sibling not consulted: {loaded:?}"
        );
        let _ = std::fs::remove_dir_all(lef_root);
    }

    #[test]
    fn layout_route_layer_value_grammar() {
        assert_eq!(
            parse_layout_route_layer("1"),
            Ok(LayoutRouteLayerSelection::Layer(1))
        );
        assert_eq!(
            parse_layout_route_layer("1/0"),
            Ok(LayoutRouteLayerSelection::Pair(1, 0))
        );
        assert_eq!(
            parse_layout_route_layer("65535/65535"),
            Ok(LayoutRouteLayerSelection::Pair(65535, 65535))
        );
        for text in [
            "", "abc", "1/", "/1", "1/2/3", "-1", "1/-1", "1.5", "1/a", "65536", "1/65536",
        ] {
            assert_eq!(
                parse_layout_route_layer(text),
                Err(()),
                "value '{text}' must be malformed"
            );
        }
    }

    #[test]
    fn layout_route_stack_selected_layer_resolution_and_absent_errors() {
        fn shape(layer: u16, datatype: u16, x: i64) -> LayoutShape {
            LayoutShape {
                layer,
                datatype,
                geometry: Geometry::Rectangle(Rect::new(x, 0, x + 10, 10).unwrap()),
            }
        }
        fn stack_layout(shapes: Vec<LayoutShape>) -> Layout {
            Layout {
                name: "stack".to_string(),
                dbu_in_meters: 1e-9,
                top: "TOP".to_string(),
                cells: [(
                    "TOP".to_string(),
                    LayoutCell {
                        labels: Vec::new(),
                        name: "TOP".to_string(),
                        shapes,
                        instances: Vec::new(),
                    },
                )]
                .into_iter()
                .collect(),
            }
        }
        fn stack_pairs(stack: &[RoutingLayer]) -> Vec<(u16, u16)> {
            stack
                .iter()
                .map(|entry| (entry.layer, entry.datatype))
                .collect()
        }
        // GUI `routing_stack` fixture: layer 68 carries datatypes 0
        // and 20; the stack is capped at four including the first
        // pair, so 72/0 falls off an unselected-first stack.
        let layout = stack_layout(vec![
            shape(68, 0, 0),
            shape(68, 20, 20),
            shape(69, 20, 40),
            shape(70, 20, 60),
            shape(71, 20, 80),
            shape(72, 0, 100),
        ]);

        // Explicit pair first: its datatype wins on layer 68.
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Pair(68, 20)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(68, 20), (69, 20), (70, 20), (71, 20)]
        );

        // Bare layer number first: smallest datatype present for it.
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(69)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(69, 20), (68, 0), (70, 20), (71, 20)]
        );
        let stack = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(68)),
            (70, 20),
        )
        .expect("stack");
        assert_eq!(stack_pairs(&stack)[0], (68, 0));

        // No selection: the fallback pair is first (historical).
        let stack = layout_route_stack(&layout, None, (70, 20)).expect("stack");
        assert_eq!(
            stack_pairs(&stack),
            vec![(70, 20), (68, 0), (69, 20), (71, 20)]
        );

        // Absent bare layer, absent exact pair (layer present with
        // other datatypes), and an empty layout.
        let error = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Layer(99)),
            (70, 20),
        )
        .unwrap_err();
        assert!(
            error.contains("layout route: layer 99 is absent from layout 'stack'"),
            "{error}"
        );
        assert!(
            error.contains("no routing stack including it can be built"),
            "{error}"
        );
        assert!(error.contains("present: 68/0, 68/20, 69/20"), "{error}");
        let error = layout_route_stack(
            &layout,
            Some(LayoutRouteLayerSelection::Pair(68, 7)),
            (70, 20),
        )
        .unwrap_err();
        assert!(
            error.contains("layout route: layer 68/7 is absent from layout 'stack'"),
            "{error}"
        );
        let empty = stack_layout(Vec::new());
        let error = layout_route_stack(&empty, Some(LayoutRouteLayerSelection::Layer(1)), (70, 20))
            .unwrap_err();
        assert!(
            error.contains("layout route: layer 1 is absent from layout 'stack'"),
            "{error}"
        );
        assert!(error.contains("no shapes"), "{error}");
    }

    #[test]
    fn layout_route_option_resolution_explicit_workspace_then_defaults() {
        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "icstudio-mcp-route-resolve-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create root");
        let defaults = LayoutRouteOptions {
            width: 20,
            clearance: 20,
            grid: 50,
            via_cost: 50,
            ripup_iterations: 0,
        };
        // Missing file: all defaults.
        assert_eq!(
            resolve_layout_route_options(&root, None, None, None, None, None)
                .expect("missing file"),
            defaults
        );
        // Present file with all five keys: every field comes from the
        // workspace (width, clearance, grid, viaCost, maxRipupIterations).
        let session = root.join(".icstudio");
        std::fs::create_dir_all(&session).expect("create session dir");
        std::fs::write(
            session.join("workspace.json"),
            "{\"routerOptions\":{\"width\":40,\"clearance\":30,\"grid\":25,\"viaCost\":7,\"maxRipupIterations\":3}}",
        )
        .expect("write workspace");
        let stored = LayoutRouteOptions {
            width: 40,
            clearance: 30,
            grid: 25,
            via_cost: 7,
            ripup_iterations: 3,
        };
        assert_eq!(
            resolve_layout_route_options(&root, None, None, None, None, None).expect("stored"),
            stored,
            "all five options participate from the workspace file"
        );
        // Explicit arguments win per field; the rest stay workspace.
        assert_eq!(
            resolve_layout_route_options(&root, Some(99), None, None, Some(1), None)
                .expect("explicit override"),
            LayoutRouteOptions {
                width: 99,
                via_cost: 1,
                ..stored
            }
        );
        // Absent `grid` key loads as grid 50, siblings preserved.
        std::fs::write(
            session.join("workspace.json"),
            "{\"routerOptions\":{\"width\":40,\"clearance\":30,\"viaCost\":7,\"maxRipupIterations\":3}}",
        )
        .expect("rewrite workspace");
        assert_eq!(
            resolve_layout_route_options(&root, None, None, None, None, None).expect("grid absent"),
            LayoutRouteOptions { grid: 50, ..stored }
        );
        // Null routerOptions falls back to the defaults.
        std::fs::write(session.join("workspace.json"), "{\"routerOptions\":null}")
            .expect("rewrite workspace");
        assert_eq!(
            resolve_layout_route_options(&root, None, None, None, None, None).expect("null"),
            defaults
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn route_test_rectangle(
        layer: u16,
        min_x: i64,
        min_y: i64,
        max_x: i64,
        max_y: i64,
    ) -> LayoutShape {
        LayoutShape {
            layer,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
        }
    }

    /// `route_single` geometry (two pads on layer 1 plus a TOP obstacle)
    /// with the pads buried `leaf_depth` instance levels below TOP
    /// (identity chain; the first instance is named `out`, keeping net
    /// `out` as a hierarchy label of the pads).
    fn route_deep_layout(leaf_depth: usize) -> Layout {
        let mut cells = BTreeMap::new();
        cells.insert(
            "LEAF".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "LEAF".to_string(),
                shapes: vec![
                    route_test_rectangle(1, 0, 0, 100, 100),
                    route_test_rectangle(1, 400, 0, 500, 100),
                ],
                instances: Vec::new(),
            },
        );
        for depth in (1..leaf_depth).rev() {
            let next = if depth + 1 == leaf_depth {
                "LEAF".to_string()
            } else {
                format!("C{}", depth + 1)
            };
            cells.insert(
                format!("C{depth}"),
                LayoutCell {
                    labels: Vec::new(),
                    name: format!("C{depth}"),
                    shapes: Vec::new(),
                    instances: vec![icstudio_project::Instance {
                        name: format!("n{depth}"),
                        cell: next,
                        origin: (0, 0),
                        transform: Transform::R0,
                    }],
                },
            );
        }
        let first = if leaf_depth == 1 {
            "LEAF".to_string()
        } else {
            "C1".to_string()
        };
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "TOP".to_string(),
                shapes: vec![route_test_rectangle(1, 200, -100, 300, 200)],
                instances: vec![icstudio_project::Instance {
                    name: "out".to_string(),
                    cell: first,
                    origin: (0, 0),
                    transform: Transform::R0,
                }],
            },
        );
        Layout {
            name: "route".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn layout_route_flatten_depth_twelve_shape_and_sixteen_cap() {
        assert_eq!(ROUTE_FLATTEN_MAX_DEPTH, 16);
        // Chain C0 (top) -> ... -> C19, one shape per cell: flattening
        // stops descending at depth 16 (silent truncation, as at the old
        // bound of 8), so shapes at depths 17..=19 never appear, while
        // the depth-12 shape (past the old bound) does.
        let mut cells = BTreeMap::new();
        for depth in 0..=19 {
            let instances = if depth < 19 {
                vec![icstudio_project::Instance {
                    name: "next".to_string(),
                    cell: format!("C{}", depth + 1),
                    origin: (0, 0),
                    transform: Transform::R0,
                }]
            } else {
                Vec::new()
            };
            cells.insert(
                format!("C{depth}"),
                LayoutCell {
                    labels: Vec::new(),
                    name: format!("C{depth}"),
                    shapes: vec![route_test_rectangle(1, 0, 0, 10, 10)],
                    instances,
                },
            );
        }
        let layout = Layout {
            name: "deep".to_string(),
            dbu_in_meters: 1e-9,
            top: "C0".to_string(),
            cells,
        };
        let flat = flatten_route_shapes(&layout);
        assert_eq!(flat.len(), 17, "depths 0..=16 only");
        assert!(
            flat.iter().any(|shape| shape.instance_path.len() == 12),
            "depth-12 shape (past the old bound of 8) is flattened"
        );
        assert_eq!(
            flat.last()
                .expect("deepest flattened shape")
                .instance_path
                .len(),
            16
        );
        assert!(flat.iter().all(|shape| shape.instance_path.len() <= 16));
    }

    #[test]
    fn layout_route_net_buried_at_depth_twelve_routes() {
        use icstudio_schematic::{DeviceKind, Instance as SchematicInstance};
        static TEMPORARY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = TEMPORARY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "icstudio-mcp-route-deep12-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        icstudio_project::ProjectStore::create(
            &root,
            "routedeep12",
            icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
        )
        .expect("create project");
        LayoutStore::save(&root, &route_deep_layout(12)).expect("save layout");
        let r1 = SchematicInstance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        let r2 = SchematicInstance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "20k",
        )
        .expect("R2");
        let schematic = Schematic::new("probe")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2");
        SchematicStore::save(&root, 0, &schematic).expect("save schematic");

        let options = LayoutRouteOptions {
            width: ROUTE_DEFAULT_WIDTH_DBU,
            clearance: ROUTE_DEFAULT_CLEARANCE_DBU,
            grid: ROUTE_DEFAULT_GRID_DBU,
            via_cost: ROUTE_DEFAULT_VIA_COST,
            ripup_iterations: ROUTE_DEFAULT_RIPUP_ITERATIONS,
        };
        let summary =
            execute_layout_route(&root, "route", "probe", Some("out"), &options, None, None)
                .expect("route whose pads sit at depth 12");
        assert!(
            summary.contains("\"routed\":[\"out\"]"),
            "net buried at depth 12 (past the old bound of 8) routes: {summary}"
        );
        assert!(summary.contains("\"revision\":2"), "{summary}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn layout_route_flatten_shape_cap_emits_exact_prefix_and_stops() {
        assert_eq!(ROUTE_FLATTEN_MAX_SHAPES, 1_000_000);
        fn instance(name: &str, cell: &str) -> icstudio_project::Instance {
            icstudio_project::Instance {
                name: name.to_string(),
                cell: cell.to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }
        }
        fn leaf(name: &str, xs: [i64; 2]) -> LayoutCell {
            LayoutCell {
                labels: Vec::new(),
                name: name.to_string(),
                shapes: xs
                    .iter()
                    .map(|&x| route_test_rectangle(1, x, 0, x + 10, 10))
                    .collect(),
                instances: Vec::new(),
            }
        }
        fn flattened_keys(flat: &[FlatRouteShape]) -> Vec<(Vec<String>, usize, (i64, i64))> {
            flat.iter()
                .map(|shape| (shape.instance_path.clone(), shape.shape_index, shape.center))
                .collect()
        }
        // Deterministic visit order: TOP shapes first, then instance
        // `a`'s leaf shapes, then instance `b`'s leaf shapes.
        let mut cells = BTreeMap::new();
        cells.insert("LEAF_A".to_string(), leaf("LEAF_A", [200, 300]));
        cells.insert("LEAF_B".to_string(), leaf("LEAF_B", [400, 500]));
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "TOP".to_string(),
                shapes: vec![
                    route_test_rectangle(1, 0, 0, 10, 10),
                    route_test_rectangle(1, 100, 0, 110, 10),
                ],
                instances: vec![instance("a", "LEAF_A"), instance("b", "LEAF_B")],
            },
        );
        let layout = Layout {
            name: "capped".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        let all: Vec<(Vec<String>, usize, (i64, i64))> = vec![
            (Vec::new(), 0, (5, 5)),
            (Vec::new(), 1, (105, 5)),
            (vec!["a".to_string()], 0, (205, 5)),
            (vec!["a".to_string()], 1, (305, 5)),
            (vec!["b".to_string()], 0, (405, 5)),
            (vec!["b".to_string()], 1, (505, 5)),
        ];
        assert_eq!(
            flattened_keys(&flatten_route_shapes(&layout)),
            all,
            "uncapped (default-cap) walk emits every shape in visit order"
        );
        assert_eq!(
            flattened_keys(&flatten_route_shapes_with_cap(&layout, 100)),
            all,
            "a cap above the shape count emits every shape"
        );
        for cap in [1_usize, 3, 4, 5] {
            assert_eq!(
                flattened_keys(&flatten_route_shapes_with_cap(&layout, cap)),
                all[..cap],
                "cap {cap} emits exactly the first {cap} shapes in visit order and stops"
            );
        }
        assert!(
            flatten_route_shapes_with_cap(&layout, 0).is_empty(),
            "cap 0 emits nothing"
        );
    }

    #[test]
    fn layout_route_flatten_visit_cap_bounds_shapeless_branching() {
        fn instance(name: &str, cell: &str) -> icstudio_project::Instance {
            icstudio_project::Instance {
                name: name.to_string(),
                cell: cell.to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }
        }
        fn cell(name: &str, instances: Vec<icstudio_project::Instance>) -> LayoutCell {
            LayoutCell {
                labels: Vec::new(),
                name: name.to_string(),
                shapes: Vec::new(),
                instances,
            }
        }
        // Branching shape-less subtree ahead of the shaped leaf:
        // visiting TOP, BRANCH, then EMPTY via `l` and EMPTY via
        // `r` (depth 2) is four visits, all shape-less, after
        // which TOP's second instance `s` would be the fifth
        // visit. The shape budget is untouched by this subtree
        // (zero shapes considered), so only the visit budget can
        // stop the walk before `s`.
        let mut cells = BTreeMap::new();
        cells.insert("EMPTY".to_string(), cell("EMPTY", Vec::new()));
        cells.insert(
            "BRANCH".to_string(),
            cell(
                "BRANCH",
                vec![instance("l", "EMPTY"), instance("r", "EMPTY")],
            ),
        );
        cells.insert(
            "SHAPE_LEAF".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "SHAPE_LEAF".to_string(),
                shapes: vec![route_test_rectangle(1, 0, 0, 10, 10)],
                instances: Vec::new(),
            },
        );
        cells.insert(
            "TOP".to_string(),
            cell(
                "TOP",
                vec![instance("b", "BRANCH"), instance("s", "SHAPE_LEAF")],
            ),
        );
        let layout = Layout {
            name: "visit-capped".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        // Cap 4 exhausts the visit budget on the shape-less
        // branching subtree: the walk terminates without
        // descending to `s`, so the shaped leaf's shape never
        // appears even though no shape was ever considered.
        assert!(
            flatten_route_shapes_with_cap(&layout, 4).is_empty(),
            "visit cap 4 is exhausted by TOP/BRANCH/EMPTY/EMPTY before the shaped leaf"
        );
        // Cap 5 allows the fifth visit: the entry check passes
        // (4 visits and 0 shapes against a cap of 5), the leaf is
        // visited, and its shape is emitted subject to the shape
        // budget. This control proves the fixture would otherwise
        // descend past the shape-less subtree to the shape.
        let flat = flatten_route_shapes_with_cap(&layout, 5);
        assert_eq!(flat.len(), 1, "cap 5 reaches the shaped leaf");
        assert_eq!(flat[0].instance_path, vec!["s".to_string()]);
        assert_eq!(flat[0].defining_cell, "SHAPE_LEAF");
        assert_eq!(flat[0].center, (5, 5));
    }
}
