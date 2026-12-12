//! Reviewer findings: parsing, deduplication, filtering, baseline diffing,
//! bulk dispositions, and issue drafts.
//!
//! Pure data (no gpui): the workbench Review panel paints what this module
//! resolves, and the same code is unit-testable. Two artifact shapes are
//! accepted: the reviewer's own JSON (`findings[]`/`groups[]`) and a
//! SARIF-like CodeQuality document (`runs[].results[]`), parsed with the
//! workspace's strict JSON reader.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_platform::json::{self, JsonValue};

/// Finding severity, least severe first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Informational note.
    Info,
    /// Suspicious but not wrong yet.
    Warning,
    /// A real defect.
    Error,
    /// Blocks the change.
    Critical,
}

impl Severity {
    /// Severities in ascending order.
    pub const ALL: [Severity; 4] = [
        Severity::Info,
        Severity::Warning,
        Severity::Error,
        Severity::Critical,
    ];

    /// Short display name.
    pub fn label(self) -> &'static str {
        match self {
            Severity::Info => "Info",
            Severity::Warning => "Warning",
            Severity::Error => "Error",
            Severity::Critical => "Critical",
        }
    }

    /// Stable lowercase key used in ids and filters.
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
            Severity::Critical => "critical",
        }
    }

    /// Tolerant parse of reviewer severities (`high`, `P1`, `error`, ...).
    pub fn parse(text: &str) -> Option<Severity> {
        match text.trim().to_lowercase().as_str() {
            "critical" | "blocker" | "p0" | "fatal" => Some(Severity::Critical),
            "error" | "high" | "p1" | "major" => Some(Severity::Error),
            "warning" | "warn" | "medium" | "p2" | "minor" => Some(Severity::Warning),
            "info" | "note" | "low" | "p3" | "p4" | "trivial" => Some(Severity::Info),
            _ => None,
        }
    }

    /// SARIF `level` mapping.
    fn from_sarif(level: Option<&str>) -> Severity {
        match level {
            Some("error") => Severity::Error,
            Some("warning") => Severity::Warning,
            Some("note") => Severity::Info,
            _ => Severity::Warning,
        }
    }
}

/// Stable 128-bit identity of a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FindingId(u128);

impl FindingId {
    /// Full hex identity.
    pub fn to_hex(self) -> String {
        format!("{:032x}", self.0)
    }

    /// Short form for dense UI text.
    pub fn short(self) -> String {
        format!("#{:08x}", (self.0 & 0xffff_ffff) as u32)
    }
}

/// One reviewer finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Stable identity (given or derived).
    pub id: FindingId,
    /// How severe.
    pub severity: Severity,
    /// Review group (file, topic, rule, ...).
    pub group: String,
    /// Classification (`bug`, `style`, ...).
    pub category: String,
    /// Source path.
    pub path: String,
    /// One-based line, when known.
    pub line: Option<u32>,
    /// One-line description.
    pub message: String,
    /// Title of the offending code block.
    pub code_title: Option<String>,
    /// Body of the offending code block.
    pub code_body: Option<String>,
    /// Design object (net, cell, instance) the finding points at, if any.
    pub anchor: Option<String>,
}

impl Finding {
    /// `path:line` or just the path.
    pub fn location(&self) -> String {
        match self.line {
            Some(line) => format!("{}:{line}", self.path),
            None => self.path.clone(),
        }
    }
}

/// One parsed artifact: its findings and the groups it advertises.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewArtifact {
    /// Deduplicated findings in artifact order.
    pub findings: Vec<Finding>,
    /// Group names advertised by the artifact (even when empty).
    pub groups: Vec<String>,
}

impl ReviewArtifact {
    /// Group name to finding count, sorted, for the panel's group headers.
    pub fn group_counts(&self) -> BTreeMap<String, usize> {
        let mut counts: BTreeMap<String, usize> =
            self.groups.iter().map(|group| (group.clone(), 0)).collect();
        for finding in &self.findings {
            *counts.entry(finding.group.clone()).or_default() += 1;
        }
        counts
    }
}

/// An artifact error: invalid JSON or an unknown shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewError(pub String);

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ReviewError {}

fn error(message: impl Into<String>) -> ReviewError {
    ReviewError(message.into())
}

/// Parses a reviewer JSON or SARIF-like CodeQuality artifact.
pub fn parse(text: &str) -> Result<ReviewArtifact, ReviewError> {
    let value =
        json::parse(text).map_err(|parse| error(format!("invalid review artifact: {parse}")))?;
    if value.get("runs").is_some() {
        parse_sarif(&value)
    } else {
        parse_reviewer(&value)
    }
}

/// Reviewer JSON: `findings[]` with optional `groups[]`.
fn parse_reviewer(value: &JsonValue) -> Result<ReviewArtifact, ReviewError> {
    let findings = value
        .get("findings")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| error("review artifact has no findings[] array"))?;
    let mut parsed = Vec::new();
    for item in findings {
        if !matches!(item, JsonValue::Object(_)) {
            return Err(error("a finding is not a JSON object"));
        }
        let message = field(item, &["message", "title"])
            .or_else(|| code_field(item, "title"))
            .or_else(|| code_field(item, "body"))
            .unwrap_or_default();
        let path = field(item, &["path", "file"]).unwrap_or_default();
        let line = item
            .get("line")
            .and_then(JsonValue::as_i64)
            .and_then(|line| u32::try_from(line).ok());
        let severity = item
            .get("severity")
            .and_then(|severity| match severity {
                JsonValue::String(text) => Severity::parse(text),
                JsonValue::Number(_) => severity.as_i64().map(|rank| match rank {
                    rank if rank >= 4 => Severity::Critical,
                    3 => Severity::Error,
                    2 => Severity::Warning,
                    _ => Severity::Info,
                }),
                _ => None,
            })
            .unwrap_or(Severity::Warning);
        let group = field(item, &["group", "category"]).unwrap_or_else(|| "General".to_string());
        let category = field(item, &["category"]).unwrap_or_else(|| group.clone());
        let code_body = code_field(item, "body").or_else(|| code_field(item, "code"));
        let code_title = code_field(item, "title");
        let anchor = field(
            item,
            &["object", "anchor", "symbol", "cell", "net", "instance"],
        );
        let given = item.get("id").and_then(JsonValue::as_str);
        let id = given
            .map(|given| FindingId(fnv1a128(&format!("given|{given}"))))
            .unwrap_or_else(|| {
                FindingId(fnv1a128(&format!(
                    "{}|{}|{}|{}",
                    path,
                    line.map(|line| line.to_string()).unwrap_or_default(),
                    message,
                    group
                )))
            });
        parsed.push(Finding {
            id,
            severity,
            group,
            category,
            path,
            line,
            message,
            code_title,
            code_body,
            anchor,
        });
    }
    let groups = group_names(value);
    Ok(ReviewArtifact {
        findings: dedupe(parsed),
        groups,
    })
}

/// SARIF-like CodeQuality JSON: `runs[].results[]`.
fn parse_sarif(value: &JsonValue) -> Result<ReviewArtifact, ReviewError> {
    let runs = value
        .get("runs")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| error("SARIF artifact has no runs[] array"))?;
    let mut parsed = Vec::new();
    let mut groups = Vec::new();
    for run in runs {
        let tool = run
            .get("tool")
            .and_then(|tool| tool.get("driver"))
            .and_then(|driver| driver.get("name"))
            .and_then(JsonValue::as_str)
            .unwrap_or("CodeQuality");
        let results = run
            .get("results")
            .and_then(JsonValue::as_array)
            .unwrap_or(&[]);
        for result in results {
            let rule = result
                .get("ruleId")
                .and_then(JsonValue::as_str)
                .or_else(|| {
                    result
                        .get("rule")
                        .and_then(|rule| rule.get("id"))
                        .and_then(JsonValue::as_str)
                })
                .unwrap_or(tool)
                .to_string();
            if !groups.contains(&rule) {
                groups.push(rule.clone());
            }
            let message = result
                .get("message")
                .and_then(|message| {
                    message
                        .get("text")
                        .and_then(JsonValue::as_str)
                        .or_else(|| message.get("markdown").and_then(JsonValue::as_str))
                })
                .unwrap_or_default()
                .to_string();
            let location = result
                .get("locations")
                .and_then(JsonValue::as_array)
                .and_then(|locations| locations.first());
            let path = location
                .and_then(|location| location.get("physicalLocation"))
                .and_then(|physical| physical.get("artifactLocation"))
                .and_then(|artifact| artifact.get("uri"))
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_string();
            let line = location
                .and_then(|location| location.get("physicalLocation"))
                .and_then(|physical| physical.get("region"))
                .and_then(|region| region.get("startLine"))
                .and_then(JsonValue::as_i64)
                .and_then(|line| u32::try_from(line).ok());
            let severity = Severity::from_sarif(result.get("level").and_then(JsonValue::as_str));
            let anchor = result
                .get("properties")
                .and_then(|properties| {
                    properties
                        .get("anchor")
                        .and_then(JsonValue::as_str)
                        .or_else(|| properties.get("object").and_then(JsonValue::as_str))
                })
                .map(str::to_string);
            let id = FindingId(fnv1a128(&format!(
                "{}|{}|{}|{}",
                path,
                line.map(|line| line.to_string()).unwrap_or_default(),
                message,
                rule
            )));
            parsed.push(Finding {
                id,
                severity,
                group: rule.clone(),
                category: rule.clone(),
                path,
                line,
                message: message.clone(),
                code_title: Some(rule),
                code_body: Some(message),
                anchor,
            });
        }
    }
    Ok(ReviewArtifact {
        findings: dedupe(parsed),
        groups,
    })
}

/// First present string field.
fn field(value: &JsonValue, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        value
            .get(name)
            .and_then(JsonValue::as_str)
            .map(str::to_string)
    })
}

/// A `code` object field (`code.title`, `code.body`) or a bare `code` string.
fn code_field(value: &JsonValue, name: &str) -> Option<String> {
    match value.get("code") {
        Some(JsonValue::String(text)) if name == "code" || name == "body" => Some(text.clone()),
        Some(code) => code
            .get(name)
            .and_then(JsonValue::as_str)
            .map(str::to_string),
        None => None,
    }
}

/// Advertised group names from `groups[]` (strings or objects with `name`).
fn group_names(value: &JsonValue) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    if let Some(groups) = value.get("groups").and_then(JsonValue::as_array) {
        for group in groups {
            let name = match group {
                JsonValue::String(name) => Some(name.clone()),
                other => other
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .map(str::to_string),
            };
            if let Some(name) = name
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
    }
    names
}

/// Drops duplicate findings by id, keeping the most severe occurrence.
fn dedupe(findings: Vec<Finding>) -> Vec<Finding> {
    let mut order: Vec<FindingId> = Vec::new();
    let mut kept: BTreeMap<FindingId, Finding> = BTreeMap::new();
    for finding in findings {
        match kept.get(&finding.id) {
            Some(existing) if existing.severity >= finding.severity => {}
            Some(_) => {
                kept.insert(finding.id, finding);
            }
            None => {
                order.push(finding.id);
                kept.insert(finding.id, finding);
            }
        }
    }
    order
        .into_iter()
        .filter_map(|id| kept.remove(&id))
        .collect()
}

/// 128-bit FNV-1a over the canonical text.
fn fnv1a128(text: &str) -> u128 {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for byte in text.bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    hash
}

/// How the Review panel narrows the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewFilter {
    /// Only this severity.
    pub severity: Option<Severity>,
    /// Case-insensitive substring over path and message.
    pub path: String,
    /// Only findings not in the baseline.
    pub new_only: bool,
    /// Keep ignored findings in the list (for restoring them).
    pub include_ignored: bool,
}

impl ReviewFilter {
    /// Whether `finding` passes this filter.
    pub fn matches(&self, finding: &Finding) -> bool {
        self.severity
            .is_none_or(|severity| finding.severity == severity)
            && (self.path.trim().is_empty() || {
                let needle = self.path.trim().to_lowercase();
                finding.path.to_lowercase().contains(&needle)
                    || finding.message.to_lowercase().contains(&needle)
            })
    }
}

/// What a bulk disposition does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disposition {
    /// Hide the finding as accepted noise.
    Ignore,
    /// Keep it but set it aside.
    Park,
}

/// Review state over one artifact: baseline, dispositions, filter, selection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReviewState {
    baseline: BTreeSet<FindingId>,
    ignored: BTreeSet<FindingId>,
    parked: BTreeSet<FindingId>,
    /// Active filter.
    pub filter: ReviewFilter,
    /// Selected finding.
    pub selected: Option<FindingId>,
}

/// Counts shown in the Review header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReviewCounts {
    /// All findings.
    pub total: usize,
    /// Findings passing the filter.
    pub visible: usize,
    /// Findings not in the baseline.
    pub new: usize,
    /// Ignored findings.
    pub ignored: usize,
    /// Parked findings.
    pub parked: usize,
}

impl ReviewState {
    /// Fresh state with no baseline and no dispositions.
    pub fn new() -> Self {
        ReviewState::default()
    }

    /// Whether a baseline was captured.
    pub fn has_baseline(&self) -> bool {
        !self.baseline.is_empty()
    }

    /// Captures every current finding as the baseline.
    pub fn set_baseline(&mut self, artifact: &ReviewArtifact) {
        self.baseline = artifact.findings.iter().map(|finding| finding.id).collect();
    }

    /// Whether a finding is new since the baseline (always true without one).
    pub fn is_new(&self, finding: &Finding) -> bool {
        !self.baseline.contains(&finding.id)
    }

    /// Whether a finding was ignored.
    pub fn is_ignored(&self, finding: &Finding) -> bool {
        self.ignored.contains(&finding.id)
    }

    /// Whether a finding was parked.
    pub fn is_parked(&self, finding: &Finding) -> bool {
        self.parked.contains(&finding.id)
    }

    /// Ignores one finding (removing a park).
    pub fn ignore(&mut self, id: FindingId) {
        self.parked.remove(&id);
        self.ignored.insert(id);
    }

    /// Stops ignoring a finding.
    pub fn unignore(&mut self, id: FindingId) {
        self.ignored.remove(&id);
    }

    /// Parks one finding (removing an ignore).
    pub fn park(&mut self, id: FindingId) {
        self.ignored.remove(&id);
        self.parked.insert(id);
    }

    /// Stops parking a finding.
    pub fn unpark(&mut self, id: FindingId) {
        self.parked.remove(&id);
    }

    /// Applies a disposition to a whole group of findings (bulk apply).
    pub fn bulk(&mut self, ids: impl IntoIterator<Item = FindingId>, disposition: Disposition) {
        for id in ids {
            match disposition {
                Disposition::Ignore => self.ignore(id),
                Disposition::Park => self.park(id),
            }
        }
    }

    /// Findings passing the filter; ignored findings stay hidden unless the
    /// filter asks for them.
    pub fn visible<'a>(&self, artifact: &'a ReviewArtifact) -> Vec<&'a Finding> {
        artifact
            .findings
            .iter()
            .filter(|finding| self.filter.include_ignored || !self.is_ignored(finding))
            .filter(|finding| !self.filter.new_only || self.is_new(finding))
            .filter(|finding| self.filter.matches(finding))
            .collect()
    }

    /// Whether the finding with this id is ignored.
    pub fn ignored(&self, id: FindingId) -> bool {
        self.ignored.contains(&id)
    }

    /// Whether the finding with this id is parked.
    pub fn parked(&self, id: FindingId) -> bool {
        self.parked.contains(&id)
    }

    /// Header counts.
    pub fn counts(&self, artifact: &ReviewArtifact) -> ReviewCounts {
        ReviewCounts {
            total: artifact.findings.len(),
            visible: self.visible(artifact).len(),
            new: artifact
                .findings
                .iter()
                .filter(|finding| self.is_new(finding))
                .count(),
            ignored: self.ignored.len(),
            parked: self.parked.len(),
        }
    }

    /// Moves the selection through the visible list, wrapping.
    pub fn step(&mut self, artifact: &ReviewArtifact, delta: isize) {
        let visible = self.visible(artifact);
        if visible.is_empty() {
            self.selected = None;
            return;
        }
        let index = self
            .selected
            .and_then(|id| visible.iter().position(|finding| finding.id == id));
        let next = match index {
            Some(index) => (index as isize + delta).rem_euclid(visible.len() as isize) as usize,
            None => 0,
        };
        self.selected = Some(visible[next].id);
    }
}

/// A prepared issue for the selected finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDraft {
    /// Issue summary line.
    pub title: String,
    /// Markdown description.
    pub body: String,
    /// Suggested labels.
    pub labels: Vec<String>,
}

/// Builds a Jira-ready issue draft from a finding.
pub fn draft_issue(finding: &Finding) -> IssueDraft {
    let title = format!(
        "[{}] {}: {}",
        finding.severity.label(),
        finding.group,
        truncate(&finding.message, 120)
    );
    let mut body = String::new();
    body.push_str("h2. Reviewer finding\n\n");
    body.push_str(&format!("*Severity:* {}\n", finding.severity.label()));
    body.push_str(&format!("*Group:* {}\n", finding.group));
    body.push_str(&format!("*Category:* {}\n", finding.category));
    body.push_str(&format!("*Location:* {}\n", finding.location()));
    if let Some(anchor) = &finding.anchor {
        body.push_str(&format!("*Design object:* {anchor}\n"));
    }
    body.push_str(&format!("*Finding id:* {}\n\n", finding.id.short()));
    body.push_str("h3. Message\n\n");
    body.push_str(&finding.message);
    body.push('\n');
    if let Some(title) = &finding.code_title {
        body.push_str(&format!("\nh3. Code: {title}\n\n"));
    }
    if let Some(code) = &finding.code_body {
        body.push_str("{code}\n");
        body.push_str(code);
        body.push_str("\n{code}\n");
    }
    IssueDraft {
        title,
        body,
        labels: vec!["review".to_string(), finding.category.clone()],
    }
}

/// Command that files the draft through the Atlassian CLI available here
/// (`twg`, the Jira command line). The caller spawns it; nothing is submitted
/// by this pure function.
pub fn jira_command(draft: &IssueDraft, space: &str) -> Vec<String> {
    vec![
        "twg".to_string(),
        "jira".to_string(),
        "workitem".to_string(),
        "create".to_string(),
        "--space".to_string(),
        space.to_string(),
        "--type".to_string(),
        "Task".to_string(),
        "--summary".to_string(),
        draft.title.clone(),
        "--description".to_string(),
        draft.body.clone(),
        "--description-format".to_string(),
        "markdown".to_string(),
    ]
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const REVIEWER: &str = r#"{
  "findings": [
    {"severity": "high", "group": "Concurrency", "category": "bug",
     "path": "rust/foo.rs", "line": 12, "message": "lock held across await",
     "code": {"title": "await under lock", "body": "let guard = mutex.lock();\\nawait;"},
     "object": "out"},
    {"severity": "low", "group": "Style", "path": "rust/bar.rs",
     "message": "long function", "code": "fn long() {}"},
    {"severity": "high", "group": "Concurrency", "path": "rust/foo.rs",
     "line": 12, "message": "lock held across await"}
  ],
  "groups": ["Concurrency", {"name": "Style", "count": 1}]
}"#;

    const SARIF: &str = r#"{
  "version": "2.1.0",
  "runs": [{
    "tool": {"driver": {"name": "CodeQuality"}},
    "results": [
      {"ruleId": "no-unwrap", "level": "error",
       "message": {"text": "unwrap on fallible call"},
       "locations": [{"physicalLocation": {
          "artifactLocation": {"uri": "rust/baz.rs"},
          "region": {"startLine": 7}}}],
       "properties": {"anchor": "R1"}},
      {"ruleId": "style", "level": "note", "message": {"text": "prefer iterator"}}
    ]
  }]
}"#;

    #[test]
    fn parses_reviewer_json_and_dedupes() {
        let artifact = parse(REVIEWER).expect("parse");
        // The third finding duplicates the first by normalized key.
        assert_eq!(artifact.findings.len(), 2);
        let first = &artifact.findings[0];
        assert_eq!(first.severity, Severity::Error);
        assert_eq!(first.group, "Concurrency");
        assert_eq!(first.line, Some(12));
        assert_eq!(first.anchor.as_deref(), Some("out"));
        assert_eq!(first.code_title.as_deref(), Some("await under lock"));
        // The bare `code` string became the body of the second finding.
        assert_eq!(
            artifact.findings[1].code_body.as_deref(),
            Some("fn long() {}")
        );
        assert_eq!(artifact.groups, ["Concurrency", "Style"]);
        assert_eq!(artifact.group_counts()[&"Concurrency".to_string()], 1);
    }

    #[test]
    fn parses_sarif_like_codequality() {
        let artifact = parse(SARIF).expect("parse");
        assert_eq!(artifact.findings.len(), 2);
        let first = &artifact.findings[0];
        assert_eq!(first.severity, Severity::Error);
        assert_eq!(first.path, "rust/baz.rs");
        assert_eq!(first.line, Some(7));
        assert_eq!(first.group, "no-unwrap");
        assert_eq!(first.anchor.as_deref(), Some("R1"));
        assert_eq!(artifact.findings[1].severity, Severity::Info);
        assert_eq!(artifact.groups, ["no-unwrap", "style"]);
    }

    #[test]
    fn rejects_malformed_artifacts() {
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
        assert!(parse(r#"{"findings": [42]}"#).is_err());
    }

    #[test]
    fn given_ids_dedupe_independently_of_the_message() {
        let artifact = parse(r#"{"findings":[{"id":"A","message":"x"},{"id":"A","message":"y"}]}"#)
            .expect("parse");
        assert_eq!(artifact.findings.len(), 1);
    }

    #[test]
    fn filters_by_severity_path_and_diff_mode() {
        let artifact = parse(REVIEWER).expect("parse");
        let mut state = ReviewState::new();
        assert_eq!(state.visible(&artifact).len(), 2);
        state.filter.severity = Some(Severity::Info);
        assert_eq!(state.visible(&artifact).len(), 1);
        state.filter.severity = None;
        state.filter.path = "bar".to_string();
        assert_eq!(state.visible(&artifact).len(), 1);
        state.filter.path.clear();

        // Baseline: everything current is not new; a later finding is.
        state.set_baseline(&artifact);
        assert_eq!(state.counts(&artifact).new, 0);
        let mut later = artifact.clone();
        let mut extra = later.findings[0].clone();
        extra.message = "a new defect".to_string();
        extra.id = FindingId(fnv1a128("new"));
        later.findings.push(extra);
        assert_eq!(state.counts(&later).new, 1);
        state.filter.new_only = true;
        assert_eq!(state.visible(&later).len(), 1);
    }

    #[test]
    fn dispositions_hide_and_restore_and_bulk_applies_to_groups() {
        let artifact = parse(REVIEWER).expect("parse");
        let mut state = ReviewState::new();
        let first = artifact.findings[0].id;
        state.ignore(first);
        assert_eq!(state.visible(&artifact).len(), 1);
        assert_eq!(state.counts(&artifact).ignored, 1);
        state.unignore(first);
        assert_eq!(state.visible(&artifact).len(), 2);

        let group: Vec<FindingId> = artifact
            .findings
            .iter()
            .filter(|finding| finding.group == "Concurrency")
            .map(|finding| finding.id)
            .collect();
        state.bulk(group, Disposition::Park);
        assert_eq!(state.counts(&artifact).parked, 1);
        state.bulk([first], Disposition::Ignore);
        assert_eq!(state.counts(&artifact).parked, 0);
    }

    #[test]
    fn selection_steps_through_the_visible_list() {
        let artifact = parse(REVIEWER).expect("parse");
        let mut state = ReviewState::new();
        state.step(&artifact, 1);
        assert_eq!(state.selected, Some(artifact.findings[0].id));
        state.step(&artifact, 1);
        assert_eq!(state.selected, Some(artifact.findings[1].id));
        state.step(&artifact, 1);
        assert_eq!(state.selected, Some(artifact.findings[0].id));
        state.step(&artifact, -1);
        assert_eq!(state.selected, Some(artifact.findings[1].id));
    }

    #[test]
    fn issue_draft_and_jira_command_carry_the_finding() {
        let artifact = parse(REVIEWER).expect("parse");
        let finding = &artifact.findings[0];
        let draft = draft_issue(finding);
        assert!(draft.title.contains("Concurrency"), "{}", draft.title);
        assert!(draft.body.contains("rust/foo.rs:12"), "{}", draft.body);
        assert!(draft.body.contains("await under lock"), "{}", draft.body);
        assert!(draft.labels.contains(&"review".to_string()));

        let command = jira_command(&draft, "IC");
        assert_eq!(command[0], "twg");
        assert_eq!(&command[1..4], ["jira", "workitem", "create"]);
        assert!(command.contains(&"--summary".to_string()));
        assert!(command.contains(&draft.title));
        assert_eq!(
            &command[command.len() - 2..],
            ["--description-format", "markdown"]
        );
    }
}
