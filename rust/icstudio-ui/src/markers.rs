//! Unified ERC/DRC/LVS marker database.
//!
//! The three signoff tools each produce their own report type; this module
//! imports them into one deterministic marker list with stable ids, category
//! groups, review tags, and reason-required waivers. It is pure data (no gpui),
//! so the browser's filtering and review state are unit-testable; the
//! workbench paints what [`MarkerDb::query`] returns.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_connectivity::ErcReport;
use icstudio_drc::DrcReport;
use icstudio_lvs::LvsReport;

/// Where a marker came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MarkerSource {
    /// Electrical rule check over the schematic connectivity.
    Erc,
    /// Design rule check over the layout.
    Drc,
    /// Layout-versus-schematic comparison.
    Lvs,
}

impl MarkerSource {
    /// Sources in deterministic order.
    pub const ALL: [MarkerSource; 3] = [MarkerSource::Erc, MarkerSource::Drc, MarkerSource::Lvs];

    /// Short display name.
    pub fn label(self) -> &'static str {
        match self {
            MarkerSource::Erc => "ERC",
            MarkerSource::Drc => "DRC",
            MarkerSource::Lvs => "LVS",
        }
    }
}

/// Marker severity, most severe last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Informational note.
    Info,
    /// Suspicious but not wrong yet.
    Warning,
    /// A rule was violated.
    Error,
}

impl Severity {
    /// Severities in deterministic order.
    pub const ALL: [Severity; 3] = [Severity::Info, Severity::Warning, Severity::Error];

    /// Short display name.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Info => "Info",
            Severity::Warning => "Warning",
            Severity::Error => "Error",
        }
    }
}

/// Which run produced a marker and at which design revision.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunProvenance {
    /// Deterministic run id of the tool invocation.
    pub run_id: String,
    /// Project revision the run checked.
    pub revision: u64,
}

/// What a marker is attached to: a net name or a cell path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkerAnchor {
    /// Schematic or extracted net.
    Net(String),
    /// Cell / hierarchy path.
    CellPath(String),
    /// No durable anchor was reported.
    None,
}

impl MarkerAnchor {
    /// Display text.
    pub fn text(&self) -> &str {
        match self {
            MarkerAnchor::Net(net) => net,
            MarkerAnchor::CellPath(path) => path,
            MarkerAnchor::None => "\u{2014}",
        }
    }
}

/// Geometry of a marker on the layout canvas, in database units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerGeometry {
    /// A rectangle to outline.
    Rect {
        /// Left edge.
        min_x: i64,
        /// Bottom edge.
        min_y: i64,
        /// Right edge.
        max_x: i64,
        /// Top edge.
        max_y: i64,
    },
    /// A single point to centre on.
    Point {
        /// X coordinate.
        x: i64,
        /// Y coordinate.
        y: i64,
    },
}

impl MarkerGeometry {
    /// Centre of the geometry.
    pub fn center(&self) -> (f64, f64) {
        match *self {
            MarkerGeometry::Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            } => (
                (min_x as f64 + max_x as f64) / 2.0,
                (min_y as f64 + max_y as f64) / 2.0,
            ),
            MarkerGeometry::Point { x, y } => (x as f64, y as f64),
        }
    }
}

/// Stable 128-bit marker identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MarkerId(u128);

impl MarkerId {
    /// Lowercase hex with the `m` prefix, used in element ids.
    pub fn to_hex(self) -> String {
        format!("{:032x}", self.0)
    }

    /// Short form for dense UI text.
    pub fn short(self) -> String {
        format!("#{:08x}", (self.0 & 0xffff_ffff) as u32)
    }
}

/// One marker of the unified database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// Stable identity derived from the durable fields.
    pub id: MarkerId,
    /// Producing tool.
    pub source: MarkerSource,
    /// How bad it is.
    pub severity: Severity,
    /// Rule or mismatch kind.
    pub rule: String,
    /// Tool-specific sub-kind (for example a DRC `min_width`).
    pub kind: Option<String>,
    /// Layers involved, as durable `name (layer/datatype)` text.
    pub layers: Vec<String>,
    /// Human-readable explanation.
    pub message: String,
    /// Net or cell path it anchors to.
    pub anchor: MarkerAnchor,
    /// Optional layout geometry for zoom.
    pub geometry: Option<MarkerGeometry>,
    /// Run that produced it.
    pub run: RunProvenance,
}

impl Marker {
    /// One-line list text: source, rule, anchor.
    pub fn summary(&self) -> String {
        format!(
            "{} {} \u{00b7} {}",
            self.source.label(),
            self.rule,
            self.anchor.text()
        )
    }

    /// Category label used for grouping: source and rule.
    pub fn category(&self) -> String {
        format!("{} {}", self.source.label(), self.rule)
    }
}

/// Review tags of one marker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MarkerTags {
    /// The user looked at it.
    pub visited: bool,
    /// A reason-required waiver hides it from the active list.
    pub waived: bool,
    /// Pinned for follow-up.
    pub important: bool,
}

/// A waiver with its mandatory reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiver {
    /// Why the marker is accepted.
    pub reason: String,
}

/// A marker error: a waiver without a reason, or an unknown marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerError(pub String);

impl std::fmt::Display for MarkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MarkerError {}

/// One category group: source plus rule and how many markers it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerGroup {
    /// Producing tool.
    pub source: MarkerSource,
    /// Rule or mismatch kind.
    pub rule: String,
    /// Markers in the group.
    pub count: usize,
    /// How many of them are waived.
    pub waived: usize,
}

impl MarkerGroup {
    /// Group heading.
    pub fn label(&self) -> String {
        format!("{} {}", self.source.label(), self.rule)
    }
}

/// Sorting and filtering of the marker list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkerFilter {
    /// Only this severity.
    pub severity: Option<Severity>,
    /// Only this source.
    pub source: Option<MarkerSource>,
    /// Case-insensitive substring over rule, message, and anchor.
    pub text: String,
    /// Include waived markers (off by default: a waiver hides a marker).
    pub include_waived: bool,
}

/// The unified marker database: imported markers plus review state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkerDb {
    markers: Vec<Marker>,
    tags: BTreeMap<MarkerId, MarkerTags>,
    waivers: BTreeMap<MarkerId, Waiver>,
}

impl MarkerDb {
    /// Empty database.
    pub fn new() -> Self {
        MarkerDb::default()
    }

    /// Every marker in import order.
    pub fn markers(&self) -> &[Marker] {
        &self.markers
    }

    /// Marker count.
    pub fn len(&self) -> usize {
        self.markers.len()
    }

    /// Whether nothing was imported.
    pub fn is_empty(&self) -> bool {
        self.markers.is_empty()
    }

    /// One marker by id.
    pub fn get(&self, id: MarkerId) -> Option<&Marker> {
        self.markers.iter().find(|marker| marker.id == id)
    }

    /// Drops every marker of one source, before a fresh run replaces them.
    /// Tags and waivers are keyed by content, so an identical marker that
    /// comes back keeps its review state.
    pub fn remove_source(&mut self, source: MarkerSource) {
        self.markers.retain(|marker| marker.source != source);
    }

    /// Imports one DRC report; violations become error markers.
    pub fn import_drc(&mut self, report: &DrcReport, run: RunProvenance) {
        for violation in &report.violations {
            let marker = Marker {
                id: MarkerId(0),
                source: MarkerSource::Drc,
                severity: Severity::Error,
                rule: violation.rule.clone(),
                kind: Some(violation.kind.as_str().to_string()),
                layers: violation
                    .layers
                    .iter()
                    .map(|layer| format!("{} ({}/{})", layer.name, layer.layer, layer.datatype))
                    .collect(),
                message: violation.message.clone(),
                anchor: MarkerAnchor::CellPath(violation.cell.clone()),
                geometry: Some(MarkerGeometry::Rect {
                    min_x: violation.marker.min_x,
                    min_y: violation.marker.min_y,
                    max_x: violation.marker.max_x,
                    max_y: violation.marker.max_y,
                }),
                run: run.clone(),
            };
            self.push(marker);
        }
    }

    /// Imports one ERC report; severities come from the report.
    pub fn import_erc(&mut self, report: &ErcReport, run: RunProvenance) {
        for violation in &report.violations {
            let marker = Marker {
                id: MarkerId(0),
                source: MarkerSource::Erc,
                severity: match violation.severity {
                    icstudio_connectivity::ErcSeverity::Warning => Severity::Warning,
                    icstudio_connectivity::ErcSeverity::Error => Severity::Error,
                },
                rule: violation.rule.as_str().to_string(),
                kind: Some(violation.rule.as_str().to_string()),
                layers: Vec::new(),
                message: violation.message.clone(),
                anchor: MarkerAnchor::Net(violation.net.clone()),
                geometry: violation.marker.map(|rect| MarkerGeometry::Rect {
                    min_x: rect.min_x,
                    min_y: rect.min_y,
                    max_x: rect.max_x,
                    max_y: rect.max_y,
                }),
                run: run.clone(),
            };
            self.push(marker);
        }
    }

    /// Imports one LVS report; every mismatch becomes an error marker on the
    /// compared cell path.
    pub fn import_lvs(&mut self, report: &LvsReport, run: RunProvenance) {
        for mismatch in &report.mismatches {
            let marker = Marker {
                id: MarkerId(0),
                source: MarkerSource::Lvs,
                severity: Severity::Error,
                rule: mismatch.kind.as_str().to_string(),
                kind: Some(mismatch.kind.as_str().to_string()),
                layers: Vec::new(),
                message: mismatch.detail.clone(),
                anchor: MarkerAnchor::CellPath(format!("{} / {}", report.layout, report.schematic)),
                geometry: None,
                run: run.clone(),
            };
            self.push(marker);
        }
    }

    /// Adds one marker, deriving its stable id and dropping exact duplicates.
    fn push(&mut self, mut marker: Marker) {
        marker.id = marker_id(&marker);
        if self.markers.iter().any(|existing| existing.id == marker.id) {
            return;
        }
        self.tags.entry(marker.id).or_default();
        self.markers.push(marker);
    }

    /// Review tags of a marker (a waiver implies `waived`).
    pub fn tags(&self, id: MarkerId) -> MarkerTags {
        let mut tags = self.tags.get(&id).copied().unwrap_or_default();
        tags.waived = self.waivers.contains_key(&id);
        tags
    }

    /// Records that a marker was visited.
    pub fn set_visited(&mut self, id: MarkerId, visited: bool) {
        self.tags.entry(id).or_default().visited = visited;
    }

    /// Pins or unpins a marker as important.
    pub fn toggle_important(&mut self, id: MarkerId) {
        let tags = self.tags.entry(id).or_default();
        tags.important = !tags.important;
    }

    /// Waives a marker; the reason must not be blank.
    pub fn waive(&mut self, id: MarkerId, reason: &str) -> Result<(), MarkerError> {
        if self.get(id).is_none() {
            return Err(MarkerError(format!("unknown marker {}", id.short())));
        }
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(MarkerError(
                "a waiver needs a reason (write why the marker is accepted)".to_string(),
            ));
        }
        self.waivers.insert(
            id,
            Waiver {
                reason: reason.to_string(),
            },
        );
        Ok(())
    }

    /// Removes a waiver; `true` when one existed.
    pub fn unwaive(&mut self, id: MarkerId) -> bool {
        self.waivers.remove(&id).is_some()
    }

    /// Waiver of a marker, if any.
    pub fn waiver(&self, id: MarkerId) -> Option<&Waiver> {
        self.waivers.get(&id)
    }

    /// Whether a marker is waived.
    pub fn is_waived(&self, id: MarkerId) -> bool {
        self.waivers.contains_key(&id)
    }

    /// Category groups by source and rule, sorted, with waived counts.
    pub fn groups(&self) -> Vec<MarkerGroup> {
        let mut groups: BTreeMap<(MarkerSource, String), (usize, usize)> = BTreeMap::new();
        for marker in &self.markers {
            let entry = groups
                .entry((marker.source, marker.rule.clone()))
                .or_default();
            entry.0 += 1;
            if self.is_waived(marker.id) {
                entry.1 += 1;
            }
        }
        groups
            .into_iter()
            .map(|((source, rule), (count, waived))| MarkerGroup {
                source,
                rule,
                count,
                waived,
            })
            .collect()
    }

    /// Markers matching `filter`, sorted by severity (most severe first), then
    /// source, rule, anchor, and message.
    pub fn query(&self, filter: &MarkerFilter) -> Vec<&Marker> {
        let text = filter.text.trim().to_lowercase();
        let mut markers: Vec<&Marker> = self
            .markers
            .iter()
            .filter(|marker| {
                filter
                    .severity
                    .is_none_or(|severity| marker.severity == severity)
                    && filter.source.is_none_or(|source| marker.source == source)
                    && (filter.include_waived || !self.is_waived(marker.id))
                    && (text.is_empty()
                        || marker.rule.to_lowercase().contains(&text)
                        || marker.message.to_lowercase().contains(&text)
                        || marker.anchor.text().to_lowercase().contains(&text))
            })
            .collect();
        markers.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then(a.source.cmp(&b.source))
                .then(a.rule.cmp(&b.rule))
                .then(a.anchor.cmp(&b.anchor))
                .then(a.message.cmp(&b.message))
        });
        markers
    }

    /// Number of markers per severity, ignoring filters and waivers.
    pub fn severity_counts(&self) -> BTreeMap<Severity, usize> {
        let mut counts: BTreeMap<Severity, usize> = BTreeMap::new();
        for marker in &self.markers {
            *counts.entry(marker.severity).or_default() += 1;
        }
        counts
    }

    /// Number of markers per source, ignoring filters.
    pub fn source_counts(&self) -> BTreeMap<MarkerSource, usize> {
        let mut counts: BTreeMap<MarkerSource, usize> = BTreeMap::new();
        for marker in &self.markers {
            *counts.entry(marker.source).or_default() += 1;
        }
        counts
    }

    /// Every distinct anchor net/cell path.
    pub fn anchors(&self) -> BTreeSet<&str> {
        self.markers
            .iter()
            .map(|marker| marker.anchor.text())
            .collect()
    }
}

/// Stable id of a marker from its durable fields (128-bit FNV-1a over the
/// canonical text; order-independent by construction because the text is
/// fixed-order).
fn marker_id(marker: &Marker) -> MarkerId {
    let canonical = format!(
        "{}|{}|{}|{}|{}|{:?}",
        marker.source.label(),
        marker.rule,
        marker.anchor.text(),
        marker.message,
        marker.run.run_id,
        marker.geometry,
    );
    // Two FNV-1a passes with different offset bases give a 128-bit identity.
    let low = fnv1a64(&canonical, 0xcbf2_9ce4_8422_2325);
    let high = fnv1a64(&canonical, 0x9e37_79b9_7f4a_7c15);
    MarkerId((u128::from(high) << 64) | u128::from(low))
}

fn fnv1a64(text: &str, offset: u64) -> u64 {
    let mut hash = offset;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_connectivity::{ErcSeverity, ErcViolation};
    use icstudio_drc::{DrcReport, LayerSpec, RuleKind, Violation};
    use icstudio_lvs::{LvsReport, Mismatch, MismatchKind};
    use icstudio_project::Rect as LayoutRect;

    fn run(id: &str) -> RunProvenance {
        RunProvenance {
            run_id: id.to_string(),
            revision: 7,
        }
    }

    fn drc_report() -> DrcReport {
        DrcReport {
            layout: "TOP".to_string(),
            violations: vec![
                Violation {
                    rule: "M1.WIDTH".to_string(),
                    kind: RuleKind::MinWidth,
                    layers: vec![LayerSpec {
                        name: "M1".to_string(),
                        layer: 1,
                        datatype: 0,
                    }],
                    marker: LayoutRect::new(10, 10, 20, 40).unwrap(),
                    cell: "TOP".to_string(),
                    message: "min_width".to_string(),
                },
                Violation {
                    rule: "M2.SPACE".to_string(),
                    kind: RuleKind::MinSpacing,
                    layers: vec![LayerSpec {
                        name: "M2".to_string(),
                        layer: 2,
                        datatype: 0,
                    }],
                    marker: LayoutRect::new(50, 10, 60, 40).unwrap(),
                    cell: "TOP".to_string(),
                    message: "min_space".to_string(),
                },
            ],
            checked_rules: 2,
            checked_shapes: 2,
        }
    }

    fn erc_report() -> ErcReport {
        ErcReport {
            violations: vec![
                ErcViolation {
                    rule: icstudio_connectivity::ErcRule::FloatingPin,
                    severity: ErcSeverity::Warning,
                    instances: vec!["R1".to_string()],
                    net: "out".to_string(),
                    message: "floating pin".to_string(),
                    marker: Some(icstudio_connectivity::Marker {
                        min_x: 0,
                        min_y: 0,
                        max_x: 5,
                        max_y: 5,
                    }),
                },
                ErcViolation {
                    rule: icstudio_connectivity::ErcRule::MultipleDrivers,
                    severity: ErcSeverity::Error,
                    instances: vec!["R1".to_string(), "R2".to_string()],
                    net: "vdd".to_string(),
                    message: "multiple drivers".to_string(),
                    marker: None,
                },
            ],
        }
    }

    fn lvs_report() -> LvsReport {
        LvsReport {
            layout: "TOP".to_string(),
            schematic: "amp".to_string(),
            matched: false,
            extracted_devices: 2,
            expected_devices: 3,
            matched_devices: 2,
            net_correspondence: BTreeMap::new(),
            device_correspondence: BTreeMap::new(),
            mismatches: vec![Mismatch::new(
                MismatchKind::MissingDevice,
                "M1 is missing in layout",
                None,
                Some("M1".to_string()),
            )],
        }
    }

    fn database() -> MarkerDb {
        let mut db = MarkerDb::new();
        db.import_drc(&drc_report(), run("drc-1"));
        db.import_erc(&erc_report(), run("erc-1"));
        db.import_lvs(&lvs_report(), run("lvs-1"));
        db
    }

    #[test]
    fn imports_all_three_sources_with_provenance() {
        let db = database();
        assert_eq!(db.len(), 5);
        assert_eq!(
            db.source_counts(),
            [
                (MarkerSource::Erc, 2),
                (MarkerSource::Drc, 2),
                (MarkerSource::Lvs, 1)
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>()
        );
        assert!(
            db.markers()
                .iter()
                .all(|marker| marker.run.revision == 7 && !marker.run.run_id.is_empty())
        );
        // ERC keeps its severities and net anchors.
        assert_eq!(
            db.severity_counts().get(&Severity::Warning).copied(),
            Some(1)
        );
        assert!(
            db.markers()
                .iter()
                .any(|marker| marker.anchor == MarkerAnchor::Net("vdd".to_string()))
        );
    }

    #[test]
    fn ids_are_stable_and_import_is_deduplicated() {
        let first = database();
        let second = database();
        let ids: Vec<MarkerId> = first.markers().iter().map(|marker| marker.id).collect();
        let again: Vec<MarkerId> = second.markers().iter().map(|marker| marker.id).collect();
        assert_eq!(ids, again);
        let mut db = first.clone();
        db.import_drc(&drc_report(), run("drc-1"));
        assert_eq!(db.len(), first.len(), "re-import adds nothing");
    }

    #[test]
    fn filters_by_severity_source_and_text() {
        let db = database();
        let mut filter = MarkerFilter::default();
        assert_eq!(db.query(&filter).len(), 5);
        filter.severity = Some(Severity::Error);
        assert_eq!(db.query(&filter).len(), 4);
        filter.severity = None;
        filter.source = Some(MarkerSource::Erc);
        assert_eq!(db.query(&filter).len(), 2);
        filter.source = None;
        filter.text = "vdd".to_string();
        assert_eq!(db.query(&filter).len(), 1);
        // Most severe first.
        let all = db.query(&MarkerFilter::default());
        assert_eq!(
            all.first().map(|marker| marker.severity),
            Some(Severity::Error)
        );
    }

    #[test]
    fn groups_cover_every_source_and_rule() {
        let db = database();
        let groups = db.groups();
        assert_eq!(groups.len(), 5);
        assert!(groups.iter().all(|group| group.count == 1));
        assert_eq!(groups[0].source, MarkerSource::Erc);
        assert_eq!(groups[0].rule, "floating_pin");
    }

    #[test]
    fn waivers_require_a_reason_and_hide_from_the_active_list() {
        let mut db = database();
        let id = db.markers()[0].id;
        assert!(db.waive(id, "   ").is_err());
        assert!(!db.is_waived(id));
        db.waive(id, "accepted ripple").expect("waiver");
        assert!(db.is_waived(id));
        assert!(db.tags(id).waived);
        assert_eq!(
            db.waiver(id).map(|waiver| waiver.reason.as_str()),
            Some("accepted ripple")
        );
        assert_eq!(db.query(&MarkerFilter::default()).len(), 4);
        let mut filter = MarkerFilter {
            include_waived: true,
            ..MarkerFilter::default()
        };
        assert_eq!(db.query(&filter).len(), 5);
        filter.include_waived = false;
        assert!(db.unwaive(id));
        assert_eq!(db.query(&MarkerFilter::default()).len(), 5);
    }

    #[test]
    fn tags_are_independent_and_groups_count_waived() {
        let mut db = database();
        let id = db.markers()[0].id;
        db.set_visited(id, true);
        db.toggle_important(id);
        let tags = db.tags(id);
        assert!(tags.visited && tags.important && !tags.waived);
        db.waive(id, "known").unwrap();
        let marker = db.get(id).expect("marker");
        let group = db
            .groups()
            .into_iter()
            .find(|group| group.source == marker.source && group.rule == marker.rule)
            .expect("group of the waived marker");
        assert_eq!(group.waived, 1);
    }
}
