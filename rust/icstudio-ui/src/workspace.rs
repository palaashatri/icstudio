//! Docked panel layout, activity presets, named workspaces, and session
//! restore.
//!
//! This module is pure data: it has no gpui types. The workbench paints what
//! a [`Workspace`] resolves to, and the same model round-trips through
//! `<project root>/.icstudio/workspace.json` deterministically.
//!
//! The file is UI session state, never design data: it lives beside the
//! project (like the DRC reports) and never enters the authoritative project
//! model.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{self, JsonValue};

/// Schema version of the workspace file.
///
/// Additive optional session fields (`displayResourcesPath`,
/// `routerOptions`, `attachedTechnology`, `lswActiveLayer`) do not bump this version:
/// an absent or null field loads as `None`, and older readers ignore
/// an unknown key, so the version only changes for a breaking shape
/// change. The same applies
/// to the additive `routerOptions.grid` key inside a present
/// `routerOptions` object: an absent `grid` loads as
/// [`DEFAULT_ROUTER_GRID`] (the documented routing-grid default), so
/// files written before the grid field existed keep loading with the
/// historical grid instead of needing a schema bump. The additive
/// waveform session lists (`waveformExpressions`,
/// `waveformFamilyRuns`) follow the same convention: an absent or
/// null field loads as an empty list, the writer always emits the
/// keys (an empty array when nothing is remembered), and the schema
/// version stays 1.
pub const SCHEMA_VERSION: i64 = 1;

/// Default routing grid in database units, used when a persisted
/// `routerOptions` object has no `grid` key (files written before the
/// editable grid field). Mirrors the workbench's routing-grid default
/// (`ds::draw::SNAP_DBU`, surfaced there as its grid default), which
/// the workbench cross-checks in its tests.
pub const DEFAULT_ROUTER_GRID: u64 = 50;

/// Directory under the project root that holds UI session state.
const STATE_DIRECTORY: &str = ".icstudio";
/// File name of the persisted workspace.
const WORKSPACE_FILE: &str = "workspace.json";

/// A workspace error: unreadable, invalid, or unsupported file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceError(pub String);

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WorkspaceError {}

fn error(message: impl Into<String>) -> WorkspaceError {
    WorkspaceError(message.into())
}

/// Where a dock area sits around the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dock {
    /// Left column (the browser).
    Left,
    /// Right column (the inspector).
    Right,
    /// Bottom row above the status bar.
    Bottom,
}

impl Dock {
    /// Docks in deterministic serialization order.
    pub const ALL: [Dock; 3] = [Dock::Left, Dock::Right, Dock::Bottom];

    /// Visible dock name.
    pub fn label(self) -> &'static str {
        match self {
            Dock::Left => "Left",
            Dock::Right => "Right",
            Dock::Bottom => "Bottom",
        }
    }

    /// Stable lowercase key used in ids and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Dock::Left => "left",
            Dock::Right => "right",
            Dock::Bottom => "bottom",
        }
    }

    /// Parses the durable form.
    pub fn parse(text: &str) -> Option<Dock> {
        Dock::ALL.into_iter().find(|dock| dock.as_str() == text)
    }

    /// Index into `Workspace::docks`.
    pub fn index(self) -> usize {
        match self {
            Dock::Left => 0,
            Dock::Right => 1,
            Dock::Bottom => 2,
        }
    }

    /// The dock an undock gesture moves to.
    pub fn next(self) -> Dock {
        match self {
            Dock::Left => Dock::Right,
            Dock::Right => Dock::Bottom,
            Dock::Bottom => Dock::Left,
        }
    }
}

/// One dockable panel of the workbench chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PanelKind {
    /// Project hierarchy and layout cell tree.
    Hierarchy,
    /// Waveform signals.
    Signals,
    /// DRC markers.
    Markers,
    /// Reviewer findings and dispositions.
    Review,
    /// Object inspector and editing forms.
    Inspector,
}

impl PanelKind {
    /// Panels in deterministic serialization order.
    pub const ALL: [PanelKind; 5] = [
        PanelKind::Hierarchy,
        PanelKind::Signals,
        PanelKind::Markers,
        PanelKind::Review,
        PanelKind::Inspector,
    ];

    /// Visible panel name.
    pub fn label(self) -> &'static str {
        match self {
            PanelKind::Hierarchy => "Hierarchy",
            PanelKind::Signals => "Signals",
            PanelKind::Markers => "Markers",
            PanelKind::Review => "Review",
            PanelKind::Inspector => "Inspector",
        }
    }

    /// Stable lowercase key used in ids and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            PanelKind::Hierarchy => "hierarchy",
            PanelKind::Signals => "signals",
            PanelKind::Markers => "markers",
            PanelKind::Review => "review",
            PanelKind::Inspector => "inspector",
        }
    }

    /// Parses the durable form.
    pub fn parse(text: &str) -> Option<PanelKind> {
        PanelKind::ALL
            .into_iter()
            .find(|panel| panel.as_str() == text)
    }

    /// The dock this panel belongs to in the default arrangement.
    pub fn home(self) -> Dock {
        match self {
            PanelKind::Hierarchy | PanelKind::Signals | PanelKind::Markers => Dock::Left,
            PanelKind::Review | PanelKind::Inspector => Dock::Right,
        }
    }
}

/// Activity presets: the arrangement a task starts from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Activity {
    /// Browsing the design hierarchy.
    Hierarchy,
    /// Drawing on the canvas.
    Design,
    /// Reviewing DRC/LVS markers.
    Verification,
    /// Reading waveforms.
    Waveform,
}

impl Activity {
    /// Activities in deterministic serialization order.
    pub const ALL: [Activity; 4] = [
        Activity::Hierarchy,
        Activity::Design,
        Activity::Verification,
        Activity::Waveform,
    ];

    /// Visible activity name.
    pub fn label(self) -> &'static str {
        match self {
            Activity::Hierarchy => "Hierarchy",
            Activity::Design => "Design",
            Activity::Verification => "Verification",
            Activity::Waveform => "Waveform",
        }
    }

    /// Stable lowercase key used in ids and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Activity::Hierarchy => "hierarchy",
            Activity::Design => "design",
            Activity::Verification => "verification",
            Activity::Waveform => "waveform",
        }
    }

    /// Parses the durable form.
    pub fn parse(text: &str) -> Option<Activity> {
        Activity::ALL
            .into_iter()
            .find(|activity| activity.as_str() == text)
    }

    /// Panel arrangement of this activity.
    pub fn preset(self) -> Workspace {
        let (left, right, bottom) = match self {
            Activity::Hierarchy => (
                &[PanelKind::Hierarchy, PanelKind::Signals, PanelKind::Markers][..],
                &[PanelKind::Inspector, PanelKind::Review][..],
                &[][..],
            ),
            Activity::Design => (
                &[PanelKind::Hierarchy, PanelKind::Signals][..],
                &[PanelKind::Inspector, PanelKind::Review][..],
                &[PanelKind::Markers][..],
            ),
            Activity::Verification => (
                &[PanelKind::Markers, PanelKind::Hierarchy][..],
                &[PanelKind::Inspector, PanelKind::Signals, PanelKind::Review][..],
                &[][..],
            ),
            Activity::Waveform => (
                &[PanelKind::Signals, PanelKind::Hierarchy][..],
                &[PanelKind::Inspector, PanelKind::Review][..],
                &[PanelKind::Markers][..],
            ),
        };
        Workspace {
            activity: self,
            docks: [
                DockArea::new(Dock::Left, left),
                DockArea::new(Dock::Right, right),
                DockArea::new(Dock::Bottom, bottom),
            ],
        }
    }
}

/// One dock area: tab order, active tab, and collapsed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockArea {
    /// Which edge of the canvas this area occupies.
    pub dock: Dock,
    /// Panels as tabs, in display order.
    pub tabs: Vec<PanelKind>,
    /// Index of the active tab (0 when empty).
    pub active: usize,
    /// Whether the content is folded away, leaving only the tab strip.
    pub collapsed: bool,
}

impl DockArea {
    /// An expanded dock holding `tabs` with the first one active.
    pub fn new(dock: Dock, tabs: &[PanelKind]) -> Self {
        DockArea {
            dock,
            tabs: tabs.to_vec(),
            active: 0,
            collapsed: false,
        }
    }

    /// Active panel, if the dock has tabs.
    pub fn active_panel(&self) -> Option<PanelKind> {
        self.tabs.get(self.active).copied()
    }

    /// Whether `panel` is a tab here.
    pub fn contains(&self, panel: PanelKind) -> bool {
        self.tabs.contains(&panel)
    }

    /// Whether the dock has no tabs.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Makes `panel` active; `false` when it is not a tab.
    pub fn activate(&mut self, panel: PanelKind) -> bool {
        match self.tabs.iter().position(|tab| *tab == panel) {
            Some(index) => {
                self.active = index;
                self.collapsed = false;
                true
            }
            None => false,
        }
    }

    /// Moves the active tab by `delta` slots (wrapping) and keeps it active.
    pub fn move_active(&mut self, delta: isize) {
        let count = self.tabs.len();
        if count < 2 {
            return;
        }
        let index = (self.active as isize + delta).rem_euclid(count as isize) as usize;
        let panel = self.tabs.remove(self.active);
        self.tabs.insert(index, panel);
        self.active = index;
    }

    /// Adds `panel` as the active tab.
    pub fn push(&mut self, panel: PanelKind) {
        if let Some(index) = self.tabs.iter().position(|tab| *tab == panel) {
            self.active = index;
        } else {
            self.tabs.push(panel);
            self.active = self.tabs.len() - 1;
        }
        self.collapsed = false;
    }

    /// Removes `panel`, keeping the active index in range.
    pub fn remove(&mut self, panel: PanelKind) {
        if let Some(index) = self.tabs.iter().position(|tab| *tab == panel) {
            self.tabs.remove(index);
            if self.active > index || self.active >= self.tabs.len() {
                self.active = self.active.saturating_sub(1);
            }
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
        }
    }
}

/// One workspace: its activity and the three dock areas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    /// Activity this arrangement was chosen for.
    pub activity: Activity,
    /// Left, right, and bottom docks (indexed by [`Dock::index`]).
    pub docks: [DockArea; 3],
}

impl Workspace {
    /// The default arrangement (the Hierarchy activity).
    pub fn default_layout() -> Self {
        Activity::Hierarchy.preset()
    }

    /// Preset of one activity.
    pub fn preset(activity: Activity) -> Self {
        activity.preset()
    }

    /// One dock area.
    pub fn dock(&self, dock: Dock) -> &DockArea {
        &self.docks[dock.index()]
    }

    /// Mutable dock area.
    pub fn dock_mut(&mut self, dock: Dock) -> &mut DockArea {
        &mut self.docks[dock.index()]
    }

    /// Dock holding `panel`, if any.
    pub fn panel_dock(&self, panel: PanelKind) -> Option<Dock> {
        self.docks
            .iter()
            .find(|area| area.contains(panel))
            .map(|area| area.dock)
    }

    /// Moves `panel` into `dock` as the active tab.
    pub fn place(&mut self, panel: PanelKind, dock: Dock) {
        for area in &mut self.docks {
            area.remove(panel);
        }
        self.dock_mut(dock).push(panel);
    }

    /// Dock/undock toggle: a panel in its home dock moves to the bottom dock;
    /// anywhere else it returns home.
    pub fn toggle_docked(&mut self, panel: PanelKind) {
        let home = panel.home();
        match self.panel_dock(panel) {
            Some(dock) if dock == home => self.place(panel, Dock::Bottom),
            _ => self.place(panel, home),
        }
    }

    /// Activates `panel` wherever it is; `false` when it is not docked.
    pub fn activate(&mut self, panel: PanelKind) -> bool {
        self.docks.iter_mut().any(|area| area.activate(panel))
    }

    /// Switches to an activity preset.
    pub fn apply_activity(&mut self, activity: Activity) {
        *self = activity.preset();
    }

    /// Durable JSON of this workspace alone (used by the file writer).
    fn to_json(&self, indent: &str) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{indent}{{");
        let _ = writeln!(
            out,
            "{indent}  \"activity\": {},",
            quote(self.activity.as_str())
        );
        let _ = writeln!(out, "{indent}  \"docks\": [");
        for (index, area) in self.docks.iter().enumerate() {
            let active = match area.active_panel() {
                Some(panel) => quote(panel.as_str()),
                None => "null".to_string(),
            };
            let tabs = area
                .tabs
                .iter()
                .map(|panel| quote(panel.as_str()))
                .collect::<Vec<_>>()
                .join(", ");
            let comma = if index + 1 == self.docks.len() {
                ""
            } else {
                ","
            };
            let _ = writeln!(
                out,
                "{indent}    {{\"dock\": {}, \"collapsed\": {}, \"active\": {active}, \"tabs\": [{tabs}]}}{comma}",
                quote(area.dock.as_str()),
                area.collapsed,
            );
        }
        let _ = writeln!(out, "{indent}  ]");
        let _ = writeln!(out, "{indent}}}");
        out
    }

    /// Parses one workspace object.
    fn from_json(value: &JsonValue) -> Result<Workspace, WorkspaceError> {
        let activity = value
            .get("activity")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| error("workspace is missing its activity"))?;
        let activity = Activity::parse(activity)
            .ok_or_else(|| error(format!("unknown activity '{activity}'")))?;
        let docks = value
            .get("docks")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| error("workspace is missing its docks"))?;
        if docks.len() != Dock::ALL.len() {
            return Err(error(format!(
                "workspace must list {} docks, found {}",
                Dock::ALL.len(),
                docks.len()
            )));
        }

        let mut parsed: [Option<DockArea>; 3] = std::array::from_fn(|_| None);
        let mut seen: Vec<PanelKind> = Vec::new();
        for item in docks {
            let dock = item
                .get("dock")
                .and_then(JsonValue::as_str)
                .and_then(Dock::parse)
                .ok_or_else(|| error("dock entry has no valid dock name"))?;
            if parsed[dock.index()].is_some() {
                return Err(error(format!("dock '{}' is listed twice", dock.as_str())));
            }
            let collapsed = matches!(item.get("collapsed"), Some(JsonValue::Bool(true)));
            let mut area = DockArea {
                dock,
                tabs: Vec::new(),
                active: 0,
                collapsed,
            };
            let tabs = item
                .get("tabs")
                .and_then(JsonValue::as_array)
                .ok_or_else(|| error(format!("dock '{}' has no tabs", dock.as_str())))?;
            for tab in tabs {
                let name = tab
                    .as_str()
                    .ok_or_else(|| error("a dock tab is not a string"))?;
                let panel = PanelKind::parse(name)
                    .ok_or_else(|| error(format!("unknown panel '{name}'")))?;
                if seen.contains(&panel) {
                    return Err(error(format!("panel '{}' is docked twice", panel.as_str())));
                }
                seen.push(panel);
                area.tabs.push(panel);
            }
            if let Some(active) = item.get("active")
                && !matches!(active, JsonValue::Null)
            {
                let name = active
                    .as_str()
                    .ok_or_else(|| error("active tab is not a string"))?;
                let panel = PanelKind::parse(name)
                    .ok_or_else(|| error(format!("unknown active panel '{name}'")))?;
                area.active = area
                    .tabs
                    .iter()
                    .position(|tab| *tab == panel)
                    .ok_or_else(|| {
                        error(format!("active panel '{name}' is not a tab of its dock"))
                    })?;
            }
            if area.active >= area.tabs.len().max(1) {
                return Err(error("active tab is out of range"));
            }
            parsed[dock.index()] = Some(area);
        }
        let left = parsed[0]
            .take()
            .ok_or_else(|| error("left dock is missing"))?;
        let right = parsed[1]
            .take()
            .ok_or_else(|| error("right dock is missing"))?;
        let bottom = parsed[2]
            .take()
            .ok_or_else(|| error("bottom dock is missing"))?;
        Ok(Workspace {
            activity,
            docks: [left, right, bottom],
        })
    }
}

/// Routing options remembered for the next open, as plain integers.
///
/// Session state only: the workbench re-validates the values as its
/// routing options on restore, so a hand-edited file with out-of-range
/// values falls back to the documented routing defaults instead of
/// failing the open. Width, clearance and grid must be positive; via
/// cost and rip-up iterations may be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredRouterOptions {
    /// Wire width in database units.
    pub width: u64,
    /// Edge-to-edge clearance in database units.
    pub clearance: u64,
    /// Routing lattice pitch in database units.
    pub grid: u64,
    /// A* cost of one via transition in grid steps.
    pub via_cost: u64,
    /// Maximum rip-up iterations for the batch router.
    pub max_ripup_iterations: u64,
}

impl StoredRouterOptions {
    /// Parses one `routerOptions` object; a missing or mistyped field
    /// is a parse error naming the JSON key.
    ///
    /// The one exception is `grid`: an absent `grid` key in an
    /// otherwise-present object loads as [`DEFAULT_ROUTER_GRID`],
    /// because files written by the previous slice (which had no grid
    /// field) carry the other keys only and must keep loading with
    /// the historical grid. A present-but-invalid `grid` (zero,
    /// negative, or non-integer) is a named parse error exactly like
    /// its siblings; unlike the other keys it is never required.
    fn from_json(value: &JsonValue) -> Result<StoredRouterOptions, WorkspaceError> {
        if !matches!(value, JsonValue::Object(_)) {
            return Err(error("routerOptions is not an object"));
        }
        let width = router_option_u64(value, "width")?;
        let clearance = router_option_u64(value, "clearance")?;
        let grid = match value.get("grid") {
            None => DEFAULT_ROUTER_GRID,
            Some(_) => router_option_u64(value, "grid")?,
        };
        let via_cost = router_option_u64(value, "viaCost")?;
        let max_ripup_iterations = router_option_u64(value, "maxRipupIterations")?;
        if width == 0 {
            return Err(error("routerOptions.width must be positive"));
        }
        if clearance == 0 {
            return Err(error("routerOptions.clearance must be positive"));
        }
        if grid == 0 {
            return Err(error("routerOptions.grid must be positive"));
        }
        Ok(StoredRouterOptions {
            width,
            clearance,
            grid,
            via_cost,
            max_ripup_iterations,
        })
    }
}

/// The LSW active (picked) layer/datatype pair remembered for the
/// next open, as plain integers.
///
/// Session state only, like [`StoredRouterOptions`]: GUI viewer state
/// held in the workspace session file only. It never enters the
/// authoritative project model. The workbench restores the pair into
/// its layout canvas on session load (and when a layout is next
/// installed). CLI/MCP session readers read this exact
/// `lswActiveLayer: {layer, datatype}` shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredLswActiveLayer {
    /// Active layer number (a GDS layer, `0..=65535`).
    pub layer: u64,
    /// Active datatype number (`0..=65535`).
    pub datatype: u64,
}

impl StoredLswActiveLayer {
    /// Parses one `lswActiveLayer` object; a non-object value, or a
    /// missing, mistyped, negative, or out-of-range `layer`/
    /// `datatype`, is a parse error naming the field. This mirrors
    /// the `routerOptions` discipline (a present-but-wrong-typed
    /// field is a named parse error, never a silent fallback); only
    /// an absent or null `lswActiveLayer` is the
    /// backward-compatible `None` case.
    fn from_json(value: &JsonValue) -> Result<StoredLswActiveLayer, WorkspaceError> {
        if !matches!(value, JsonValue::Object(_)) {
            return Err(error("lswActiveLayer is not an object"));
        }
        let layer = lsw_active_layer_u64(value, "layer")?;
        let datatype = lsw_active_layer_u64(value, "datatype")?;
        Ok(StoredLswActiveLayer { layer, datatype })
    }
}

/// One layer/datatype field of an `lswActiveLayer` object.
fn lsw_active_layer_u64(value: &JsonValue, key: &str) -> Result<u64, WorkspaceError> {
    let field = value
        .get(key)
        .ok_or_else(|| error(format!("lswActiveLayer is missing {key}")))?;
    field
        .as_i64()
        .and_then(|number| u64::try_from(number).ok())
        .filter(|number| *number <= u64::from(u16::MAX))
        .ok_or_else(|| {
            error(format!(
                "lswActiveLayer.{key} is not a non-negative integer in 0..=65535"
            ))
        })
}

/// One non-negative integer field of a `routerOptions` object.
fn router_option_u64(value: &JsonValue, key: &str) -> Result<u64, WorkspaceError> {
    let field = value
        .get(key)
        .ok_or_else(|| error(format!("routerOptions is missing {key}")))?;
    field
        .as_i64()
        .and_then(|number| u64::try_from(number).ok())
        .ok_or_else(|| error(format!("routerOptions.{key} is not a non-negative integer")))
}

/// One derived (expression-stack) waveform signal remembered for the
/// next open, as plain strings.
///
/// Session state only, like [`StoredRouterOptions`]: this is GUI
/// viewer state held in the workspace session file only. It never
/// enters the authoritative project model or the result store (no
/// result-store writes), and the CLI/MCP stats surfaces remain
/// stored-only by design (expressions are viewer state; see the
/// workbench's waveform-statistics docs). `name` is the derived
/// signal's key in the waveform view (the trimmed expression text,
/// uniquified with `#2`… on a stored-name collision) and
/// `expression` is the text re-evaluated over the next open result
/// set on restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWaveformExpression {
    /// Derived signal name in the waveform view.
    pub name: String,
    /// Expression text that produced it.
    pub expression: String,
}

impl StoredWaveformExpression {
    /// Parses one `waveformExpressions` entry; a non-object entry, or
    /// a missing, mistyped, or blank `name`/`expression`, is a parse
    /// error naming the field. This mirrors the `routerOptions`
    /// discipline (a present-but-wrong-typed field is a named parse
    /// error, never a silent fallback); only an absent or null
    /// *list* is the backward-compatible empty case.
    fn from_json(
        value: &JsonValue,
        index: usize,
    ) -> Result<StoredWaveformExpression, WorkspaceError> {
        if !matches!(value, JsonValue::Object(_)) {
            return Err(error(format!(
                "waveformExpressions[{index}] is not an object"
            )));
        }
        let name = waveform_expression_field(value, index, "name")?;
        let expression = waveform_expression_field(value, index, "expression")?;
        Ok(StoredWaveformExpression { name, expression })
    }
}

/// One non-blank string field of a `waveformExpressions` entry.
fn waveform_expression_field(
    value: &JsonValue,
    index: usize,
    key: &str,
) -> Result<String, WorkspaceError> {
    let field = value
        .get(key)
        .ok_or_else(|| error(format!("waveformExpressions[{index}] is missing {key}")))?;
    field
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            error(format!(
                "waveformExpressions[{index}].{key} is not a non-empty string"
            ))
        })
}

/// Everything persisted to the workspace file: the live layout and the named
/// user workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFile {
    /// Layout restored on the next open.
    pub current: Workspace,
    /// Named user workspaces, sorted by name.
    pub saved: BTreeMap<String, Workspace>,
    /// Display-resources file remembered for the next open, as path text.
    ///
    /// Session state only: the workbench re-parses the file on restore, so a
    /// missing or corrupt file falls back to the synthesized defaults with
    /// the error surfaced instead of failing the open. `None` (the field is
    /// absent or null in older files) means no file was ever loaded.
    pub display_resources_path: Option<String>,
    /// Routing options remembered for the next open.
    ///
    /// Session state only, like `display_resources_path`: the
    /// workbench keeps its last successfully parsed options and writes
    /// them here on save. `None` (the field is absent or null in older
    /// files, or no routing form was ever successfully parsed) means
    /// the next open starts from the routing defaults.
    pub router_options: Option<StoredRouterOptions>,
    /// Stored-technology NAME attached for this workspace session (the
    /// Hierarchy stored-technology Attach control).
    ///
    /// Session state only, like the fields above: this is a
    /// project/workspace-session attachment record only. It is NOT a
    /// per-library or per-cell attachment (that remains the #29
    /// design), and it never enters the authoritative project model.
    /// It records which stored technology the user attached in the
    /// workbench session, drives the attached/(missing) indicator
    /// there, and is consumed by exactly two GUI paths: DEF layout
    /// import with a blank LEF field opens this stored technology in
    /// place of a typed LEF path (a non-blank typed path wins,
    /// `oasis|gds` import ignores it), and the GUI routing actions
    /// open it at route time to apply LEF preferred-direction and
    /// CUT via-size overrides (no attachment routes legacy-identically;
    /// attached-but-deleted is a named error routing nothing). No
    /// DRC/display/engine consumer reads it. `None`
    /// (the field is absent or null in older files) means nothing is
    /// attached.
    pub attached_technology: Option<String>,
    /// Derived-signal expression stack remembered for the next open,
    /// in the order the expressions were added to the waveform view.
    ///
    /// Session state only, like `router_options`: GUI viewer state
    /// persisted in this session file only, never in the project
    /// model or the result store. Written on every save (an empty
    /// array when no derived signal has ever been added, mirroring
    /// the always-emitted `routerOptions` key); an absent or null
    /// field in an older file loads as an empty list. On restore the
    /// workbench re-registers each expression over the next open
    /// result set, skipping (never failing the load for) an
    /// expression whose operands are not in that set.
    pub waveform_expressions: Vec<StoredWaveformExpression>,
    /// Waveform family (multiple-run overlay) run ids remembered for
    /// the next open, in the order the runs were collected.
    ///
    /// Session state only, like the list above: only the run *ids*
    /// are remembered here, never the runs' result sets (those stay
    /// in the result store under their run ids). Written on every
    /// save (an empty array when the family is empty); an absent or
    /// null field in an older file loads as an empty list. On
    /// restore the workbench reloads each id from the result store,
    /// skipping ids whose run no longer exists (or no longer loads)
    /// instead of failing the session load. Per-run visibility is
    /// not persisted: restored runs start visible.
    pub waveform_family_runs: Vec<String>,
    /// LSW active layer/datatype pair remembered for the next open.
    ///
    /// Session state only, like `router_options`: written whenever
    /// the LSW active pair changes in the workbench and restored at
    /// session load. `None` (the field is absent or null in older
    /// files, or no pair was ever picked) means the next open starts
    /// with no active layer. CLI/MCP session readers read this exact
    /// key/shape (`{"layer": <number>, "datatype": <number>}`).
    pub lsw_active_layer: Option<StoredLswActiveLayer>,
}

impl Default for WorkspaceFile {
    fn default() -> Self {
        WorkspaceFile {
            current: Workspace::default_layout(),
            saved: BTreeMap::new(),
            display_resources_path: None,
            router_options: None,
            attached_technology: None,
            waveform_expressions: Vec::new(),
            waveform_family_runs: Vec::new(),
            lsw_active_layer: None,
        }
    }
}

impl WorkspaceFile {
    /// Named workspace by name.
    pub fn get(&self, name: &str) -> Option<&Workspace> {
        self.saved.get(name)
    }

    /// Saves (or replaces) a named workspace.
    pub fn remember(&mut self, name: &str, workspace: Workspace) {
        self.saved.insert(name.to_string(), workspace);
    }

    /// Removes a named workspace; `false` when it did not exist.
    pub fn forget(&mut self, name: &str) -> bool {
        self.saved.remove(name).is_some()
    }

    /// Deterministic JSON: fixed key order, docks in left/right/bottom order,
    /// saved workspaces sorted by name.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"schemaVersion\": {SCHEMA_VERSION},");
        out.push_str("  \"current\": ");
        out.push_str(&self.current.to_json("  "));
        out.push_str(",\n");
        let display_resources_path = match &self.display_resources_path {
            Some(path) => quote(path),
            None => "null".to_string(),
        };
        let _ = writeln!(out, "  \"displayResourcesPath\": {display_resources_path},");
        let router_options = match &self.router_options {
            Some(options) => format!(
                "{{\"width\": {}, \"clearance\": {}, \"grid\": {}, \"viaCost\": {}, \"maxRipupIterations\": {}}}",
                options.width,
                options.clearance,
                options.grid,
                options.via_cost,
                options.max_ripup_iterations,
            ),
            None => "null".to_string(),
        };
        let _ = writeln!(out, "  \"routerOptions\": {router_options},");
        let attached_technology = match &self.attached_technology {
            Some(name) => quote(name),
            None => "null".to_string(),
        };
        let _ = writeln!(out, "  \"attachedTechnology\": {attached_technology},");
        let waveform_expressions = self
            .waveform_expressions
            .iter()
            .map(|entry| {
                format!(
                    "{{\"name\": {}, \"expression\": {}}}",
                    quote(&entry.name),
                    quote(&entry.expression)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  \"waveformExpressions\": [{waveform_expressions}],");
        let waveform_family_runs = self
            .waveform_family_runs
            .iter()
            .map(|run| quote(run))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "  \"waveformFamilyRuns\": [{waveform_family_runs}],");
        let lsw_active_layer = match &self.lsw_active_layer {
            Some(pair) => format!(
                "{{\"layer\": {}, \"datatype\": {}}}",
                pair.layer, pair.datatype
            ),
            None => "null".to_string(),
        };
        let _ = writeln!(out, "  \"lswActiveLayer\": {lsw_active_layer},");
        if self.saved.is_empty() {
            out.push_str("  \"saved\": {}\n");
        } else {
            out.push_str("  \"saved\": {\n");
            let count = self.saved.len();
            for (index, (name, workspace)) in self.saved.iter().enumerate() {
                let comma = if index + 1 == count { "" } else { "," };
                let _ = write!(out, "    {}: {}", quote(name), workspace.to_json("    "));
                if !comma.is_empty() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("  }\n");
        }
        out.push_str("}\n");
        out
    }

    /// Parses a workspace file.
    pub fn parse(text: &str) -> Result<WorkspaceFile, WorkspaceError> {
        let value =
            json::parse(text).map_err(|parse| error(format!("invalid workspace JSON: {parse}")))?;
        let schema = value
            .get("schemaVersion")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| error("workspace is missing schemaVersion"))?;
        if schema != SCHEMA_VERSION {
            return Err(error(format!(
                "unsupported workspace schemaVersion {schema} (expected {SCHEMA_VERSION})"
            )));
        }
        let current = value
            .get("current")
            .ok_or_else(|| error("workspace is missing its current layout"))
            .and_then(Workspace::from_json)?;
        let mut saved = BTreeMap::new();
        if let Some(JsonValue::Object(object)) = value.get("saved") {
            for (name, workspace) in object.iter() {
                saved.insert(name.to_string(), Workspace::from_json(workspace)?);
            }
        }
        // Absent or null predates the display-resources session field and
        // loads as "no file loaded"; a present non-string is corrupt.
        let display_resources_path = match value.get("displayResourcesPath") {
            None | Some(JsonValue::Null) => None,
            Some(other) => match other.as_str() {
                Some(text) if !text.trim().is_empty() => Some(text.to_string()),
                Some(_) => None,
                None => {
                    return Err(error("displayResourcesPath is not a string"));
                }
            },
        };
        // Absent or null predates the router-options session field (an
        // additive field, so `SCHEMA_VERSION` is unchanged) and loads
        // as "no options remembered"; a present non-object is corrupt.
        let router_options = match value.get("routerOptions") {
            None | Some(JsonValue::Null) => None,
            Some(other) => Some(StoredRouterOptions::from_json(other)?),
        };
        // Absent or null predates the attached-technology session
        // field (an additive field, so `SCHEMA_VERSION` is unchanged)
        // and loads as "nothing attached"; a present non-string is
        // corrupt. An empty/whitespace string loads as `None`,
        // mirroring `displayResourcesPath` above.
        let attached_technology = match value.get("attachedTechnology") {
            None | Some(JsonValue::Null) => None,
            Some(other) => match other.as_str() {
                Some(text) if !text.trim().is_empty() => Some(text.to_string()),
                Some(_) => None,
                None => {
                    return Err(error("attachedTechnology is not a string"));
                }
            },
        };
        // Absent or null predates the waveform-expression session
        // field (an additive field, so `SCHEMA_VERSION` is
        // unchanged) and loads as an empty stack; a present
        // non-array, or a malformed entry, is a named parse error
        // exactly like `routerOptions` above.
        let waveform_expressions = match value.get("waveformExpressions") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(JsonValue::Array(entries)) => entries
                .iter()
                .enumerate()
                .map(|(index, entry)| StoredWaveformExpression::from_json(entry, index))
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => {
                return Err(error("waveformExpressions is not an array"));
            }
        };
        // Same additive discipline for the family run list: absent
        // or null loads as empty; a present non-array or a
        // non-string/blank entry is a named parse error. Duplicate
        // ids are preserved here and skipped by the workbench's
        // restore (which re-adds through the family collection).
        let waveform_family_runs = match value.get("waveformFamilyRuns") {
            None | Some(JsonValue::Null) => Vec::new(),
            Some(JsonValue::Array(entries)) => entries
                .iter()
                .enumerate()
                .map(|(index, entry)| {
                    entry
                        .as_str()
                        .filter(|text| !text.trim().is_empty())
                        .map(str::to_string)
                        .ok_or_else(|| {
                            error(format!(
                                "waveformFamilyRuns[{index}] is not a non-empty string"
                            ))
                        })
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => {
                return Err(error("waveformFamilyRuns is not an array"));
            }
        };
        // Absent or null predates the LSW-active-layer session field
        // (an additive field, so `SCHEMA_VERSION` is unchanged) and
        // loads as "no active layer remembered"; a present
        // non-object, or a malformed field, is a named parse error
        // exactly like `routerOptions` above.
        let lsw_active_layer = match value.get("lswActiveLayer") {
            None | Some(JsonValue::Null) => None,
            Some(other) => Some(StoredLswActiveLayer::from_json(other)?),
        };
        Ok(WorkspaceFile {
            current,
            saved,
            display_resources_path,
            router_options,
            attached_technology,
            waveform_expressions,
            waveform_family_runs,
            lsw_active_layer,
        })
    }
}

/// Path of the workspace file under a project root.
pub fn workspace_path(root: &Path) -> PathBuf {
    root.join(STATE_DIRECTORY).join(WORKSPACE_FILE)
}

/// Loads the workspace of a project root; `None` when no file exists.
pub fn load(root: &Path) -> Result<Option<WorkspaceFile>, WorkspaceError> {
    let path = workspace_path(root);
    match std::fs::read_to_string(&path) {
        Ok(text) => WorkspaceFile::parse(&text)
            .map(Some)
            .map_err(|error| WorkspaceError(format!("{}: {error}", path.display()))),
        Err(read) if read.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(read) => Err(WorkspaceError(format!(
            "cannot read '{}': {read}",
            path.display()
        ))),
    }
}

/// Writes the workspace of a project root (atomically: temp file then rename).
pub fn save(root: &Path, file: &WorkspaceFile) -> Result<(), WorkspaceError> {
    let path = workspace_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|create| {
            WorkspaceError(format!("cannot create '{}': {create}", parent.display()))
        })?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, file.to_json()).map_err(|write| {
        WorkspaceError(format!("cannot write '{}': {write}", temporary.display()))
    })?;
    std::fs::rename(&temporary, &path)
        .map_err(|rename| WorkspaceError(format!("cannot replace '{}': {rename}", path.display())))
}

/// JSON string literal with the standard escapes.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", other as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_arrange_each_activity_differently() {
        let arrangements: Vec<String> = Activity::ALL
            .into_iter()
            .map(|activity| {
                let workspace = activity.preset();
                workspace
                    .docks
                    .iter()
                    .map(|area| {
                        format!(
                            "{}:{}",
                            area.dock.as_str(),
                            area.tabs
                                .iter()
                                .map(|panel| panel.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect();
        let unique: std::collections::BTreeSet<&String> = arrangements.iter().collect();
        assert_eq!(unique.len(), Activity::ALL.len(), "{arrangements:?}");
        // Every panel is docked exactly once in every preset.
        for activity in Activity::ALL {
            let workspace = activity.preset();
            for panel in PanelKind::ALL {
                assert!(
                    workspace.panel_dock(panel).is_some(),
                    "{activity:?} {panel:?}"
                );
            }
        }
    }

    #[test]
    fn json_round_trips_and_is_deterministic() {
        let mut file = WorkspaceFile::default();
        let mut waveform = Activity::Waveform.preset();
        waveform.dock_mut(Dock::Left).collapsed = true;
        waveform.dock_mut(Dock::Bottom).active = 0;
        file.remember("wave review", waveform);
        file.remember("aaa", Activity::Design.preset());
        let text = file.to_json();
        assert_eq!(text, file.to_json());
        let parsed = WorkspaceFile::parse(&text).expect("round-trip");
        assert_eq!(parsed, file);
        // Saved workspaces are written in name order.
        let first = text.find("\"aaa\"").expect("aaa");
        let second = text.find("\"wave review\"").expect("wave");
        assert!(first < second, "{text}");
    }

    #[test]
    fn place_move_and_toggle_keep_one_tab_per_panel() {
        let mut workspace = Workspace::default_layout();
        assert_eq!(workspace.panel_dock(PanelKind::Hierarchy), Some(Dock::Left));
        workspace.place(PanelKind::Hierarchy, Dock::Bottom);
        assert_eq!(
            workspace.panel_dock(PanelKind::Hierarchy),
            Some(Dock::Bottom)
        );
        assert!(!workspace.dock(Dock::Left).contains(PanelKind::Hierarchy));

        workspace.dock_mut(Dock::Bottom).move_active(-1);
        assert_eq!(
            workspace.dock(Dock::Bottom).active_panel(),
            Some(PanelKind::Hierarchy)
        );

        // Undock a home panel to the bottom, then dock it back home.
        workspace.toggle_docked(PanelKind::Inspector);
        assert_eq!(
            workspace.panel_dock(PanelKind::Inspector),
            Some(Dock::Bottom)
        );
        workspace.toggle_docked(PanelKind::Inspector);
        assert_eq!(
            workspace.panel_dock(PanelKind::Inspector),
            Some(Dock::Right)
        );
    }

    #[test]
    fn corrupt_files_are_rejected_with_a_reason() {
        assert!(WorkspaceFile::parse("not json").is_err());
        assert!(WorkspaceFile::parse("{}").is_err());
        let wrong_schema = WorkspaceFile::default()
            .to_json()
            .replace("\"schemaVersion\": 1", "\"schemaVersion\": 2");
        assert!(WorkspaceFile::parse(&wrong_schema).is_err());
        let duplicate = WorkspaceFile::default()
            .to_json()
            .replace("\"dock\": \"right\"", "\"dock\": \"left\"");
        assert!(WorkspaceFile::parse(&duplicate).is_err());
        let unknown = WorkspaceFile::default()
            .to_json()
            .replace("\"hierarchy\"", "\"netlist\"");
        assert!(WorkspaceFile::parse(&unknown).is_err());
    }

    #[test]
    fn display_path_absent_in_older_files_loads_as_none() {
        // Files written before the display-resources session field existed
        // carry no key at all; they load with no remembered display file.
        let older = WorkspaceFile::default()
            .to_json()
            .replace("  \"displayResourcesPath\": null,\n", "");
        let parsed = WorkspaceFile::parse(&older).expect("older file parses");
        assert_eq!(parsed.display_resources_path, None);
        let bad_type = WorkspaceFile::default().to_json().replace(
            "\"displayResourcesPath\": null",
            "\"displayResourcesPath\": 7",
        );
        assert!(WorkspaceFile::parse(&bad_type).is_err());
    }

    #[test]
    fn router_options_absent_in_older_files_load_as_none() {
        // Files written before the router-options session field existed
        // carry no key at all; they load with no remembered options,
        // exactly like the display-resources field. The key is still
        // always emitted (null when unset), mirroring that precedent,
        // and no schemaVersion bump separates the two shapes.
        let older = WorkspaceFile::default()
            .to_json()
            .replace("  \"routerOptions\": null,\n", "");
        assert!(!older.contains("routerOptions"), "{older}");
        let parsed = WorkspaceFile::parse(&older).expect("older file parses");
        assert_eq!(parsed.router_options, None);
    }

    #[test]
    fn attached_technology_absent_round_trip_and_wrong_type() {
        // Files written before the attached-technology session field
        // existed carry no key at all; they load with nothing
        // attached, exactly like the display-resources field. The key
        // is still always emitted (null when unset), mirroring that
        // precedent, and no schemaVersion bump separates the shapes.
        let older = WorkspaceFile::default()
            .to_json()
            .replace("  \"attachedTechnology\": null,\n", "");
        assert!(!older.contains("attachedTechnology"), "{older}");
        let parsed = WorkspaceFile::parse(&older).expect("older file parses");
        assert_eq!(parsed.attached_technology, None);

        // Unset is emitted as an explicit null; a set name round-trips.
        assert!(
            WorkspaceFile::default()
                .to_json()
                .contains("\"attachedTechnology\": null")
        );
        let file = WorkspaceFile {
            attached_technology: Some("tech1".to_string()),
            ..WorkspaceFile::default()
        };
        let text = file.to_json();
        assert!(text.contains("\"attachedTechnology\": \"tech1\""), "{text}");
        assert_eq!(
            WorkspaceFile::parse(&text)
                .expect("round-trip")
                .attached_technology,
            Some("tech1".to_string())
        );

        // An empty/whitespace string loads as `None`, mirroring the
        // display-resources path discipline.
        for blank in [
            "\"attachedTechnology\": \"\"",
            "\"attachedTechnology\": \"  \"",
        ] {
            let blanked = WorkspaceFile::default()
                .to_json()
                .replace("\"attachedTechnology\": null", blank);
            assert_eq!(
                WorkspaceFile::parse(&blanked)
                    .expect("blank string parses")
                    .attached_technology,
                None,
                "{blanked}"
            );
        }

        // A present non-string is a named parse error, not a fallback.
        let bad_type = WorkspaceFile::default()
            .to_json()
            .replace("\"attachedTechnology\": null", "\"attachedTechnology\": 7");
        let error = WorkspaceFile::parse(&bad_type).unwrap_err();
        assert!(
            error.0.contains("attachedTechnology"),
            "{error} in {bad_type}"
        );
    }

    #[test]
    fn router_options_round_trip_and_malformed_values_are_rejected() {
        let options = StoredRouterOptions {
            width: 40,
            clearance: 30,
            grid: 25,
            via_cost: 7,
            max_ripup_iterations: 3,
        };
        let file = WorkspaceFile {
            router_options: Some(options),
            ..WorkspaceFile::default()
        };
        let text = file.to_json();
        assert!(
            text.contains(
                "\"routerOptions\": {\"width\": 40, \"clearance\": 30, \"grid\": 25, \
                 \"viaCost\": 7, \"maxRipupIterations\": 3}"
            ),
            "{text}"
        );
        assert_eq!(
            WorkspaceFile::parse(&text)
                .expect("round-trip")
                .router_options,
            Some(options)
        );
        // Unset options are emitted as an explicit null.
        assert!(
            WorkspaceFile::default()
                .to_json()
                .contains("\"routerOptions\": null")
        );

        // An absent `grid` key in an otherwise-present object is the
        // backward-compatible case: files written before the editable
        // grid field carry only the other four keys and load with the
        // documented default grid, the rest preserved. No schema
        // bump separates the shapes (see [`SCHEMA_VERSION`]).
        let without_grid = text.replace("\"grid\": 25, ", "");
        assert!(!without_grid.contains("\"grid\""), "{without_grid}");
        assert_eq!(
            WorkspaceFile::parse(&without_grid)
                .expect("file without a grid key parses")
                .router_options,
            Some(StoredRouterOptions {
                grid: DEFAULT_ROUTER_GRID,
                ..options
            })
        );
        assert_eq!(DEFAULT_ROUTER_GRID, 50);

        // Wrong types follow the displayResourcesPath discipline: a
        // named parse error, not a silent fallback. A present `grid`
        // is held to the same discipline as its siblings (only the
        // *absent* key defaults).
        for malformed in [
            text.replace(
                "\"routerOptions\": {\"width\": 40, \"clearance\": 30, \"grid\": 25, \
                 \"viaCost\": 7, \"maxRipupIterations\": 3}",
                "\"routerOptions\": 7",
            ),
            text.replace("\"width\": 40", "\"width\": \"40\""),
            text.replace("\"width\": 40", "\"width\": -1"),
            text.replace("\"viaCost\": 7, ", ""),
            text.replace("\"width\": 40", "\"width\": 0"),
            text.replace("\"clearance\": 30", "\"clearance\": 0"),
            text.replace("\"grid\": 25", "\"grid\": 0"),
            text.replace("\"grid\": 25", "\"grid\": -1"),
            text.replace("\"grid\": 25", "\"grid\": \"25\""),
        ] {
            let error = WorkspaceFile::parse(&malformed).unwrap_err();
            assert!(error.0.contains("routerOptions"), "{error} in {malformed}");
        }
    }

    #[test]
    fn lsw_active_layer_absent_null_round_trip_and_malformed_are_rejected() {
        // Files written before the LSW-active-layer session field
        // existed carry no key at all; they load with no remembered
        // pair, exactly like the absent `routerOptions` case. The
        // key is still always emitted (null when unset), and no
        // schemaVersion bump separates the shapes.
        let default_text = WorkspaceFile::default().to_json();
        assert!(
            default_text.contains("\"lswActiveLayer\": null"),
            "{default_text}"
        );
        let older = default_text.replace("  \"lswActiveLayer\": null,\n", "");
        assert!(!older.contains("lswActiveLayer"), "{older}");
        let parsed = WorkspaceFile::parse(&older).expect("older file parses");
        assert_eq!(parsed.lsw_active_layer, None);

        // A set pair round-trips in the exact
        // `{layer, datatype}` number shape CLI/MCP readers consume.
        let pair = StoredLswActiveLayer {
            layer: 68,
            datatype: 20,
        };
        let file = WorkspaceFile {
            lsw_active_layer: Some(pair),
            ..WorkspaceFile::default()
        };
        let text = file.to_json();
        assert!(
            text.contains("\"lswActiveLayer\": {\"layer\": 68, \"datatype\": 20}"),
            "{text}"
        );
        assert_eq!(
            WorkspaceFile::parse(&text)
                .expect("round-trip")
                .lsw_active_layer,
            Some(pair)
        );

        // Malformed values follow the `routerOptions` discipline: a
        // named parse error naming `lswActiveLayer`, never a
        // silent fallback.
        for malformed in [
            text.replace(
                "\"lswActiveLayer\": {\"layer\": 68, \"datatype\": 20}",
                "\"lswActiveLayer\": 7",
            ),
            text.replace("\"layer\": 68", "\"layer\": \"68\""),
            text.replace("\"layer\": 68", "\"layer\": -1"),
            text.replace("\"layer\": 68, ", ""),
            text.replace("\"datatype\": 20", "\"datatype\": 65536"),
            text.replace("\"datatype\": 20", "\"datatype\": -2"),
        ] {
            let error = WorkspaceFile::parse(&malformed).unwrap_err();
            assert!(error.0.contains("lswActiveLayer"), "{error} in {malformed}");
        }
    }

    #[test]
    fn waveform_session_lists_absent_null_round_trip_and_malformed_are_rejected() {
        // Files written before the waveform session fields existed
        // carry no keys at all; they load as empty lists, exactly
        // like the absent `routerOptions` case. The keys are still
        // always emitted (empty arrays when unset), mirroring that
        // precedent, and no schemaVersion bump separates the shapes.
        let default_text = WorkspaceFile::default().to_json();
        assert!(
            default_text.contains("\"waveformExpressions\": []"),
            "{default_text}"
        );
        assert!(
            default_text.contains("\"waveformFamilyRuns\": []"),
            "{default_text}"
        );
        let older = default_text
            .replace("  \"waveformExpressions\": [],\n", "")
            .replace("  \"waveformFamilyRuns\": [],\n", "");
        assert!(!older.contains("waveformExpressions"), "{older}");
        assert!(!older.contains("waveformFamilyRuns"), "{older}");
        let parsed = WorkspaceFile::parse(&older).expect("older file parses");
        assert_eq!(parsed.waveform_expressions, Vec::new());
        assert_eq!(parsed.waveform_family_runs, Vec::<String>::new());

        // An explicit null is the same empty case for both lists.
        for nullified in [
            default_text.replace(
                "\"waveformExpressions\": []",
                "\"waveformExpressions\": null",
            ),
            default_text.replace("\"waveformFamilyRuns\": []", "\"waveformFamilyRuns\": null"),
        ] {
            let parsed = WorkspaceFile::parse(&nullified).expect("null lists parse");
            assert_eq!(parsed.waveform_expressions, Vec::new());
            assert_eq!(parsed.waveform_family_runs, Vec::<String>::new());
        }

        // Present values round-trip verbatim, in list order.
        let file = WorkspaceFile {
            waveform_expressions: vec![
                StoredWaveformExpression {
                    name: "a*2".to_string(),
                    expression: "a*2".to_string(),
                },
                StoredWaveformExpression {
                    name: "v(in)#2".to_string(),
                    expression: "v(in)".to_string(),
                },
            ],
            waveform_family_runs: vec!["run-b".to_string(), "run-a".to_string()],
            ..WorkspaceFile::default()
        };
        let text = file.to_json();
        assert!(
            text.contains(
                "\"waveformExpressions\": [{\"name\": \"a*2\", \"expression\": \"a*2\"}, \
                 {\"name\": \"v(in)#2\", \"expression\": \"v(in)\"}]"
            ),
            "{text}"
        );
        assert!(
            text.contains("\"waveformFamilyRuns\": [\"run-b\", \"run-a\"]"),
            "{text}"
        );
        assert_eq!(WorkspaceFile::parse(&text).expect("round-trip"), file);
        assert_eq!(SCHEMA_VERSION, 1, "additive fields keep schema 1");

        // Wrong types follow the routerOptions discipline: a named
        // parse error naming the field, not a silent fallback.
        for (malformed, field) in [
            (
                text.replace(
                    "\"waveformExpressions\": [{\"name\": \"a*2\", \"expression\": \"a*2\"}, \
                     {\"name\": \"v(in)#2\", \"expression\": \"v(in)\"}]",
                    "\"waveformExpressions\": 7",
                ),
                "waveformExpressions",
            ),
            (
                text.replace("{\"name\": \"a*2\", \"expression\": \"a*2\"}", "\"a*2\""),
                "waveformExpressions",
            ),
            (
                text.replace("\"expression\": \"a*2\"", "\"expression\": 2"),
                "waveformExpressions",
            ),
            (
                text.replace("\"name\": \"a*2\", ", ""),
                "waveformExpressions",
            ),
            (
                text.replace("\"expression\": \"a*2\"", "\"expression\": \"  \""),
                "waveformExpressions",
            ),
            (
                text.replace(
                    "\"waveformFamilyRuns\": [\"run-b\", \"run-a\"]",
                    "\"waveformFamilyRuns\": \"run-a\"",
                ),
                "waveformFamilyRuns",
            ),
            (text.replace("\"run-b\"", "7"), "waveformFamilyRuns"),
            (text.replace("\"run-b\"", "\"\""), "waveformFamilyRuns"),
        ] {
            let error = WorkspaceFile::parse(&malformed).unwrap_err();
            assert!(error.0.contains(field), "{error} in {malformed}");
        }
    }

    #[test]
    fn file_round_trips_through_the_project_root() {
        let root = std::env::temp_dir().join(format!(
            "icstudio-workspace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("create root");
        assert_eq!(load(&root).expect("missing file is fine"), None);

        let mut file = WorkspaceFile {
            current: Activity::Verification.preset(),
            saved: BTreeMap::new(),
            display_resources_path: Some("displays/demo.display".to_string()),
            router_options: Some(StoredRouterOptions {
                width: 40,
                clearance: 30,
                grid: 25,
                via_cost: 7,
                max_ripup_iterations: 3,
            }),
            attached_technology: Some("tech1".to_string()),
            waveform_expressions: vec![StoredWaveformExpression {
                name: "a+b".to_string(),
                expression: "a+b".to_string(),
            }],
            waveform_family_runs: vec!["run-a".to_string()],
            lsw_active_layer: Some(StoredLswActiveLayer {
                layer: 68,
                datatype: 20,
            }),
        };
        file.remember("review", Activity::Waveform.preset());
        save(&root, &file).expect("save");
        assert_eq!(load(&root).expect("load"), Some(file));
        assert_eq!(
            std::fs::read_to_string(workspace_path(&root)).expect("read"),
            WorkspaceFile::parse(&std::fs::read_to_string(workspace_path(&root)).expect("read"))
                .expect("parse")
                .to_json()
        );

        std::fs::write(workspace_path(&root), "{ broken").expect("corrupt");
        assert!(load(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
