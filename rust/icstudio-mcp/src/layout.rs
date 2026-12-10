//! Layout tools: creation, bounded inspection, revision-checked semantic
//! patches, and OASIS/GDSII/DEF file import and export.
//!
//! `layout.create` persists a new empty layout (one top cell) at revision 1
//! without clobbering an existing layout of the same name. `layout.inspect`
//! summarizes a stored GDSII layout without modifying it. `layout.patch`
//! applies an ordered, all-or-nothing operation list to a clone of the stored
//! layout and commits it through [`LayoutStore::save_at`], so a stale
//! `expectedRevision` is rejected before anything is written.
//! `layout.export` serializes a stored layout to a project-relative OASIS,
//! GDSII or DEF file (creating parent directories and truncating/replacing
//! any existing file, mirroring the CLI `layout export` / `results export`
//! overwrite policy; DEF export goes through
//! [`icstudio_project::DefDesign::from_layout`] and
//! [`icstudio_project::write_def`]). `layout.import` reads an OASIS, GDSII
//! or DEF file (DEF import requires a `lef` path: converting a DEF design
//! to a layout needs a LEF library), renames the parsed layout to the
//! requested name (the top cell is unchanged; for DEF the top stays the
//! DEF design name), and stores it at revision 1 without clobbering an
//! existing layout of the same name, mirroring the CLI `layout import`
//! semantics.
//!
//! Every response is bounded: at most [`MAX_CELLS`] cell rows and
//! [`MAX_LAYERS`] layer entries are listed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use icstudio_platform::json::JsonValue;
use icstudio_project::{
    DefDesign, Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, LayoutStoreError, Rect,
    parse_def, parse_lef, read_gds, read_oasis, write_def, write_gds, write_oasis,
};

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

/// Interchange format selected by `format` for `layout.export` and
/// `layout.import` (the OASIS/GDS subsets of `icstudio-project`, plus DEF
/// in both directions).
///
/// DEF export: `layout.export` with format `"def"` converts the stored
/// layout with [`DefDesign::from_layout`] and writes it with [`write_def`].
///
/// DEF import: `layout.import` with format `"def"` requires the `lef`
/// argument (the `layout.import` handler requires `lef` for `def` and
/// rejects it for `oasis|gds`), parses the DEF with [`parse_def`], the LEF
/// with [`parse_lef`], and converts with [`DefDesign::to_layout`], which
/// needs the LEF library. See the `layout.import` handler for exactly what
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
    /// requires `lef` for it (and rejects `lef` for the other formats).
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
    /// `layout.import` handler handles `def` via [`def_layout_from_texts`].
    /// The `Def` arm is therefore unreachable from `layout.import`
    /// dispatch and stays an error rather than a silent mis-read.
    fn read(self, bytes: &[u8]) -> Result<Layout, icstudio_project::LayoutError> {
        match self {
            LayoutFormat::Oasis => read_oasis(bytes),
            LayoutFormat::Gds => read_gds(bytes),
            LayoutFormat::Def => Err(icstudio_project::LayoutError(
                "DEF layout import needs a LEF library and is handled by \
                 `layout.import --format def` with a \"lef\" path, not by the bytes reader"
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
    /// project-relative LEF library path validated the same way as `path`:
    /// format `"def"` requires it (`-32602`), and it is rejected with
    /// `"oasis"`/`"gds"` (`-32602`, a documented no-silent-ignore,
    /// mirroring the CLI `--lef` discipline) before any file is read or
    /// anything is stored. With no active project the tool reports
    /// `-32003`. A missing file (`cannot read layout '<path>': ...` for the
    /// DEF input, `cannot read lef library '<lef>': ...` for the LEF),
    /// malformed bytes or text (`invalid <format> layout '<path>': ...`,
    /// `invalid lef library '<lef>': ...`), a DEF-to-layout conversion
    /// failure (named against both files), an invalid layout after
    /// renaming, and store failures are execution failures (`-32001`);
    /// nothing is written in those cases. An existing layout of the same
    /// name is refused by name (`-32001`) and left unchanged. On success
    /// the response is the same bounded summary `layout.inspect` returns
    /// for the stored layout.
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
        // is stored: DEF import REQUIRES `lef` (the LEF library
        // `DefDesign::to_layout` converts against), and `lef` with
        // `oasis|gds` is an invalid-parameter error rather than a silent
        // ignore.
        match (layout_format, &lef) {
            (LayoutFormat::Def, None) => {
                return error_response(
                    id,
                    -32602,
                    "layout.import --format def requires --lef: format \"def\" requires a \
                     \"lef\" path (the LEF library DefDesign::to_layout converts against)",
                );
            }
            (LayoutFormat::Oasis | LayoutFormat::Gds, Some(_)) => {
                return error_response(
                    id,
                    -32602,
                    "layout.import --lef requires --format def: \"lef\" is only accepted \
                     with format \"def\"",
                );
            }
            _ => {}
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let file = active.join(Path::new(&path));
        let mut layout = match layout_format {
            LayoutFormat::Def => {
                // The discipline check above guarantees `lef` is `Some`
                // here; keep the invalid-parameter error (not a panic)
                // as the guard.
                let Some(lef_path) = lef.as_deref() else {
                    return error_response(
                        id,
                        -32602,
                        "layout.import --format def requires --lef: format \"def\" requires \
                         a \"lef\" path (the LEF library DefDesign::to_layout converts \
                         against)",
                    );
                };
                // Read order per the CLI `layout import` contract: DEF
                // first (`cannot read layout '<path>': ...`), then the
                // LEF (`cannot read lef library '<lef>': ...`), then
                // parse/convert in `def_layout_from_texts`
                // (`invalid def layout '<path>': ...` /
                // `invalid lef library '<lef>': ...`).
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
            Ok(revision) => tool_result(id, &layout_summary(&layout, revision)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }
}
