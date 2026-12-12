//! Capability-matrix audit for the M8 release gate.
//!
//! `docs/CONSTITUTION.md` section 17 (M8) requires the capability matrix to
//! clearly distinguish Tier 1, 2, and 3. This module makes that gate
//! machine-checkable by joining `.project/capabilities.json` with the
//! milestone acceptance state in `.project/truth.json`:
//!
//! - every capability has a unique id, a known tier in `{0, 1, 2, 3}`, a
//!   non-empty name, and a milestone that exists in the truth file;
//! - no capability claims `accepted` or `implemented` unless its milestone is
//!   accepted (`planned`, `migration-required`, `candidate`, ... are free);
//! - Tier 1 is exactly the accepted-milestone population, compared in both
//!   directions: a Tier 1 capability in an unaccepted milestone and an
//!   accepted-milestone capability that is not Tier 1 both fail;
//! - every accepted milestone has at least one capability at Tier >= 1, so no
//!   milestone is accepted while the matrix shows nothing for it.
//!
//! The matrix tier of a capability is its declared tier lifted to 1 when its
//! milestone is accepted: milestone acceptance is evidence of at least the
//! reference tier, while a declared Tier 1 in a milestone that is not accepted
//! is an overclaim. The declared tier is recorded alongside, so a declared
//! Tier 2 or 3 inside an accepted milestone still fails the exact Tier-1
//! comparison.
//!
//! The record is `.project/validation/capability-matrix.toml`: deterministic
//! TOML, one section per tier, no timestamps. It is kept out of the parity
//! registry because a new registry check changes the recorded benchmark
//! baseline; `tests/capabilities.rs` exercises it instead.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonObject, JsonValue, parse};

use crate::audit::{Report, toml_string};

/// Parity engine id for the capability-matrix audit family.
pub const ENGINE: &str = "capabilities";
/// Repository-relative capability state.
pub const CAPABILITIES_PATH: &str = ".project/capabilities.json";
/// Repository-relative milestone truth.
pub const TRUTH_PATH: &str = ".project/truth.json";
/// Repository-relative recorded matrix.
pub const MATRIX_RELATIVE_PATH: &str = ".project/validation/capability-matrix.toml";
/// Test that asserts the recorded matrix.
pub const TEST_NAME: &str = "icstudio-parity/tests/capabilities.rs";

/// The four defined tiers, lowest first.
pub const TIERS: [i64; 4] = [0, 1, 2, 3];

const SCOPE: &str = "Capability matrix: unique ids, known tiers, real milestones, earned statuses, Tier 1 exactly the accepted milestones, no orphan acceptance";
const ACCEPTED: &str = "accepted";
const STATUSES_REQUIRING_ACCEPTANCE: [&str; 2] = ["accepted", "implemented"];
const MATRIX_TOOL: &str = "icstudio-parity";

/// Repository root anchored at compile time.
pub fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

/// Absolute path of the recorded matrix in this source tree.
pub fn default_matrix_path() -> PathBuf {
    repository_root().join(MATRIX_RELATIVE_PATH)
}

/// One capability record from `.project/capabilities.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capability {
    pub id: String,
    pub name: String,
    pub status: String,
    /// Declared maturity tier; validated to be one of [`TIERS`] by the audit.
    pub tier: i64,
    pub milestone: String,
}

/// One milestone record from `.project/truth.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Milestone {
    pub id: String,
    pub status: String,
}

impl Milestone {
    /// Whether the milestone is accepted.
    pub fn accepted(&self) -> bool {
        self.status == ACCEPTED
    }
}

/// The joined capability/truth state the audit runs on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Matrix {
    pub capabilities: Vec<Capability>,
    pub milestones: Vec<Milestone>,
}

impl Matrix {
    /// Parses the two project documents.
    pub fn from_json(capabilities_json: &str, truth_json: &str) -> Result<Matrix, String> {
        let capabilities_root =
            parse(capabilities_json).map_err(|error| format!("capabilities JSON: {error}"))?;
        let truth_root = parse(truth_json).map_err(|error| format!("truth JSON: {error}"))?;

        let capability_records = capabilities_root
            .get("capabilities")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "capabilities JSON is missing array field 'capabilities'".to_string())?;
        let mut capabilities = Vec::with_capacity(capability_records.len());
        for (index, item) in capability_records.iter().enumerate() {
            let object = as_object(item, &format!("capabilities[{index}]"))?;
            let id = string_field(object, "id", &format!("capabilities[{index}]"))?;
            let what = format!("capability {id}");
            capabilities.push(Capability {
                name: object
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or_default()
                    .to_string(),
                status: string_field(object, "status", &what)?,
                tier: object
                    .get("tier")
                    .and_then(JsonValue::as_i64)
                    .ok_or_else(|| format!("{what} is missing integer field 'tier'"))?,
                milestone: string_field(object, "milestone", &what)?,
                id,
            });
        }

        let milestone_records = truth_root
            .get("milestones")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| "truth JSON is missing array field 'milestones'".to_string())?;
        let mut milestones = Vec::with_capacity(milestone_records.len());
        for (index, item) in milestone_records.iter().enumerate() {
            let object = as_object(item, &format!("milestones[{index}]"))?;
            let id = string_field(object, "id", &format!("milestones[{index}]"))?;
            milestones.push(Milestone {
                status: string_field(object, "status", &format!("milestone {id}"))?,
                id,
            });
        }

        Ok(Matrix {
            capabilities,
            milestones,
        })
    }

    /// Reads and joins the two project documents under `root`.
    pub fn load(root: &Path) -> Result<Matrix, String> {
        let capabilities_path = root.join(CAPABILITIES_PATH);
        let truth_path = root.join(TRUTH_PATH);
        let capabilities = std::fs::read_to_string(&capabilities_path)
            .map_err(|error| format!("read {}: {error}", capabilities_path.display()))?;
        let truth = std::fs::read_to_string(&truth_path)
            .map_err(|error| format!("read {}: {error}", truth_path.display()))?;
        Matrix::from_json(&capabilities, &truth)
    }

    /// The truth record for `id`, if the milestone exists.
    pub fn milestone(&self, id: &str) -> Option<&Milestone> {
        self.milestones.iter().find(|milestone| milestone.id == id)
    }

    /// Whether `id` exists in the truth file and is accepted.
    pub fn milestone_accepted(&self, id: &str) -> bool {
        self.milestone(id).is_some_and(Milestone::accepted)
    }

    /// Accepted milestone ids, sorted.
    pub fn accepted_milestones(&self) -> Vec<&str> {
        let mut accepted: Vec<&str> = self
            .milestones
            .iter()
            .filter(|milestone| milestone.accepted())
            .map(|milestone| milestone.id.as_str())
            .collect();
        accepted.sort_unstable();
        accepted.dedup();
        accepted
    }

    /// The tier the matrix reports for `capability`.
    ///
    /// The declared tier is lifted to 1 when the capability's milestone is
    /// accepted; declared Tiers 2 and 3 are kept as claimed.
    pub fn matrix_tier(&self, capability: &Capability) -> i64 {
        if capability.tier >= 2 {
            capability.tier
        } else if self.milestone_accepted(&capability.milestone) {
            1
        } else {
            capability.tier
        }
    }

    /// Every capability as a matrix row, sorted by id.
    pub fn entries(&self) -> Vec<MatrixEntry> {
        let mut entries: Vec<MatrixEntry> = self
            .capabilities
            .iter()
            .map(|capability| MatrixEntry {
                id: capability.id.clone(),
                name: capability.name.clone(),
                milestone: capability.milestone.clone(),
                status: capability.status.clone(),
                milestone_accepted: self.milestone_accepted(&capability.milestone),
                declared_tier: capability.tier,
                tier: self.matrix_tier(capability),
            })
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }

    /// The deterministic audit of the joined state.
    ///
    /// Every failure names the offending capability id (or milestone id) and
    /// the reason; details are sorted so the report is stable.
    pub fn audit(&self) -> Report {
        let mut report = Report::new(SCOPE);

        // Identity: ids are present and unique.
        let empty_ids: Vec<String> = self
            .capabilities
            .iter()
            .enumerate()
            .filter(|(_, capability)| capability.id.trim().is_empty())
            .map(|(index, _)| format!("<capability at index {index} has an empty id>"))
            .collect();
        let mut id_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for capability in &self.capabilities {
            *id_counts.entry(capability.id.as_str()).or_default() += 1;
        }
        let duplicates: Vec<String> = id_counts
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(id, count)| format!("{id}: id appears {count} times"))
            .collect();
        report.record(
            "capability_ids_are_unique",
            empty_ids.is_empty() && duplicates.is_empty(),
            if empty_ids.is_empty() && duplicates.is_empty() {
                format!("{} capability ids, all unique", self.capabilities.len())
            } else {
                format!("empty ids {empty_ids:?}; duplicates {duplicates:?}")
            },
        );

        // Declared tier is one of the four defined tiers.
        let unknown_tiers: Vec<String> = self
            .capabilities
            .iter()
            .filter(|capability| !TIERS.contains(&capability.tier))
            .map(|capability| {
                format!(
                    "{}: tier {} is not in {{0, 1, 2, 3}}",
                    capability.id, capability.tier
                )
            })
            .collect();
        report.record(
            "tiers_are_known",
            unknown_tiers.is_empty(),
            if unknown_tiers.is_empty() {
                format!(
                    "{} declared tiers are in {{0, 1, 2, 3}}",
                    self.capabilities.len()
                )
            } else {
                unknown_tiers.join("; ")
            },
        );

        // Names are present.
        let unnamed: Vec<&str> = self
            .capabilities
            .iter()
            .filter(|capability| capability.name.trim().is_empty())
            .map(|capability| capability.id.as_str())
            .collect();
        report.record(
            "names_are_non_empty",
            unnamed.is_empty(),
            if unnamed.is_empty() {
                format!("{} capabilities have a name", self.capabilities.len())
            } else {
                format!("capabilities with an empty name: {unnamed:?}")
            },
        );

        // Every capability milestone exists in truth.json.
        let unknown_milestones: Vec<String> = self
            .capabilities
            .iter()
            .filter(|capability| self.milestone(&capability.milestone).is_none())
            .map(|capability| {
                format!(
                    "{}: milestone {} does not exist in truth.json",
                    capability.id, capability.milestone
                )
            })
            .collect();
        report.record(
            "milestones_exist",
            unknown_milestones.is_empty(),
            if unknown_milestones.is_empty() {
                format!(
                    "every capability milestone exists ({} milestones)",
                    self.milestones.len()
                )
            } else {
                unknown_milestones.join("; ")
            },
        );

        // The truth file itself is well formed.
        let mut milestone_problems: BTreeSet<String> = BTreeSet::new();
        let mut milestone_ids: BTreeSet<&str> = BTreeSet::new();
        for milestone in &self.milestones {
            if milestone.id.trim().is_empty() {
                milestone_problems.insert("empty milestone id".to_string());
            } else if !milestone_ids.insert(milestone.id.as_str()) {
                milestone_problems.insert(format!("{}: duplicate milestone id", milestone.id));
            }
            if milestone.status.trim().is_empty() {
                milestone_problems.insert(format!("{}: empty milestone status", milestone.id));
            }
        }
        report.record(
            "truth_milestones_are_well_formed",
            milestone_problems.is_empty(),
            if milestone_problems.is_empty() {
                format!("{} milestones with ids and statuses", self.milestones.len())
            } else {
                milestone_problems
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join("; ")
            },
        );

        // Accepted/implemented statuses require an accepted milestone.
        let unearned_statuses: Vec<String> = self
            .capabilities
            .iter()
            .filter(|capability| {
                STATUSES_REQUIRING_ACCEPTANCE.contains(&capability.status.as_str())
                    && !self.milestone_accepted(&capability.milestone)
            })
            .map(|capability| {
                format!(
                    "{}: status '{}' but milestone {} is not accepted",
                    capability.id, capability.status, capability.milestone
                )
            })
            .collect();
        report.record(
            "statuses_are_earned",
            unearned_statuses.is_empty(),
            if unearned_statuses.is_empty() {
                "no capability claims accepted/implemented outside an accepted milestone"
                    .to_string()
            } else {
                unearned_statuses.join("; ")
            },
        );

        // Tier 1 is exactly the accepted-milestone population, both directions.
        let mut tier1_mismatches: BTreeSet<String> = BTreeSet::new();
        for capability in &self.capabilities {
            let tier = self.matrix_tier(capability);
            let accepted = self.milestone_accepted(&capability.milestone);
            if tier == 1 && !accepted {
                tier1_mismatches.insert(format!(
                    "{}: Tier 1 but milestone {} is not accepted",
                    capability.id, capability.milestone
                ));
            }
            if accepted && tier != 1 {
                tier1_mismatches.insert(format!(
                    "{}: milestone {} is accepted but the matrix tier is {tier}, not 1",
                    capability.id, capability.milestone
                ));
            }
        }
        let tier1_count = self
            .capabilities
            .iter()
            .filter(|capability| self.matrix_tier(capability) == 1)
            .count();
        report.record(
            "tier1_is_exactly_the_accepted_milestones",
            tier1_mismatches.is_empty(),
            if tier1_mismatches.is_empty() {
                let mut accepted: Vec<&str> = self
                    .capabilities
                    .iter()
                    .filter(|capability| self.milestone_accepted(&capability.milestone))
                    .map(|capability| capability.id.as_str())
                    .collect();
                accepted.sort_unstable();
                format!(
                    "Tier 1 ({tier1_count}) == accepted-milestone capabilities ({}): {accepted:?}",
                    accepted.len()
                )
            } else {
                tier1_mismatches.into_iter().collect::<Vec<_>>().join("; ")
            },
        );

        // No orphan acceptance: every accepted milestone shows a Tier >= 1
        // capability.
        let mut orphan_acceptances: Vec<String> = Vec::new();
        for milestone in self.accepted_milestones() {
            let represented = self
                .capabilities
                .iter()
                .filter(|capability| capability.milestone == milestone)
                .filter(|capability| self.matrix_tier(capability) >= 1)
                .count();
            if represented == 0 {
                orphan_acceptances.push(format!(
                    "{milestone}: accepted with no capability at Tier >= 1"
                ));
            }
        }
        report.record(
            "accepted_milestones_are_represented",
            orphan_acceptances.is_empty(),
            if orphan_acceptances.is_empty() {
                format!(
                    "each of the {} accepted milestones has a Tier >= 1 capability",
                    self.accepted_milestones().len()
                )
            } else {
                orphan_acceptances.join("; ")
            },
        );

        report
    }

    /// The rendered document, or the audit failures that forbid rendering it.
    pub fn document(&self) -> Result<MatrixDocument, String> {
        let report = self.audit();
        if !report.all_passed() {
            return Err(format!(
                "capability matrix audit did not pass: {:#?}",
                report.failures()
            ));
        }
        let mut summary = TierCounts {
            capabilities: self.capabilities.len(),
            tiers: [0; 4],
        };
        let mut sections: Vec<TierSection> = TIERS
            .iter()
            .map(|&tier| TierSection {
                tier,
                capabilities: Vec::new(),
            })
            .collect();
        for entry in self.entries() {
            let index = usize::try_from(entry.tier)
                .ok()
                .filter(|index| *index < TIERS.len())
                .ok_or_else(|| {
                    format!("{}: matrix tier {} has no section", entry.id, entry.tier)
                })?;
            summary.tiers[index] += 1;
            sections[index].capabilities.push(entry);
        }
        let mut milestones = self.milestones.clone();
        milestones.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(MatrixDocument {
            audit: "passed".to_string(),
            summary,
            milestones,
            tiers: sections,
        })
    }

    /// The rendered TOML matrix.
    pub fn render(&self) -> Result<String, String> {
        Ok(self.document()?.render())
    }
}

/// One capability row of the rendered matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixEntry {
    pub id: String,
    pub name: String,
    pub milestone: String,
    pub status: String,
    pub milestone_accepted: bool,
    pub declared_tier: i64,
    /// The matrix tier (the section this entry is rendered under).
    pub tier: i64,
}

/// One rendered tier section (entries sorted by id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierSection {
    pub tier: i64,
    pub capabilities: Vec<MatrixEntry>,
}

/// Summary counts of the rendered matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierCounts {
    pub capabilities: usize,
    /// Counts for tier 0, 1, 2, 3.
    pub tiers: [usize; 4],
}

/// The rendered, round-trippable matrix document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixDocument {
    pub audit: String,
    pub summary: TierCounts,
    pub milestones: Vec<Milestone>,
    pub tiers: Vec<TierSection>,
}

impl MatrixDocument {
    /// Deterministic TOML rendering (fixed key order, no timestamps).
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("# ICStudio capability matrix (M8 release gate).\n");
        out.push_str("# Generated deterministically by icstudio-parity; do not edit by hand.\n");
        out.push_str(
            "# Tier policy: acceptance of a milestone lifts its capabilities to at least Tier 1;\n",
        );
        out.push_str("# Tier 1 must be exactly the accepted-milestone population.\n");
        out.push_str("schema_version = 1\n");
        out.push_str(&format!("tool = {}\n", toml_string(MATRIX_TOOL)));
        out.push_str(&format!(
            "tool_version = {}\n",
            toml_string(crate::TOOL_VERSION)
        ));
        out.push_str(&format!(
            "source_capabilities = {}\n",
            toml_string(CAPABILITIES_PATH)
        ));
        out.push_str(&format!("source_truth = {}\n", toml_string(TRUTH_PATH)));
        out.push_str(&format!("audit = {}\n", toml_string(&self.audit)));
        out.push_str("\n[summary]\n");
        out.push_str(&format!("capabilities = {}\n", self.summary.capabilities));
        for (tier, count) in TIERS.iter().zip(self.summary.tiers) {
            out.push_str(&format!("tier{tier} = {count}\n"));
        }
        for milestone in &self.milestones {
            out.push_str("\n[[milestone]]\n");
            out.push_str(&format!("id = {}\n", toml_string(&milestone.id)));
            out.push_str(&format!("status = {}\n", toml_string(&milestone.status)));
            out.push_str(&format!("accepted = {}\n", milestone.accepted()));
        }
        for section in &self.tiers {
            out.push_str("\n[[tier]]\n");
            out.push_str(&format!("tier = {}\n", section.tier));
            out.push_str(&format!("capabilities = {}\n", section.capabilities.len()));
            for entry in &section.capabilities {
                out.push_str("\n[[tier.capability]]\n");
                out.push_str(&format!("id = {}\n", toml_string(&entry.id)));
                out.push_str(&format!("name = {}\n", toml_string(&entry.name)));
                out.push_str(&format!("milestone = {}\n", toml_string(&entry.milestone)));
                out.push_str(&format!("status = {}\n", toml_string(&entry.status)));
                out.push_str(&format!(
                    "milestone_accepted = {}\n",
                    entry.milestone_accepted
                ));
                out.push_str(&format!("declared_tier = {}\n", entry.declared_tier));
            }
        }
        out
    }

    /// Parses the TOML rendered by [`MatrixDocument::render`].
    ///
    /// The parser is strict: unknown keys, duplicate keys, missing fields,
    /// malformed values, inconsistent counts, and duplicate ids are rejected.
    pub fn parse(text: &str) -> Result<MatrixDocument, String> {
        enum Table {
            Root,
            Summary,
            Milestone,
            Tier,
            Capability,
        }

        let mut table = Table::Root;
        let mut schema_version: Option<i64> = None;
        let mut tool: Option<String> = None;
        let mut tool_version: Option<String> = None;
        let mut source_capabilities: Option<String> = None;
        let mut source_truth: Option<String> = None;
        let mut audit: Option<String> = None;
        let mut summary_capabilities: Option<usize> = None;
        let mut summary_tiers: [Option<usize>; 4] = [None; 4];
        let mut milestones: Vec<Milestone> = Vec::new();
        let mut tiers: Vec<TierSection> = Vec::new();
        let mut milestone: Option<PartialMilestone> = None;
        let mut tier: Option<PartialTier> = None;
        let mut entry: Option<PartialEntry> = None;

        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match line {
                "[summary]" => {
                    flush_entry(&mut entry, &mut tier)?;
                    flush_tier(&mut tier, &mut tiers)?;
                    flush_milestone(&mut milestone, &mut milestones)?;
                    table = Table::Summary;
                    continue;
                }
                "[[milestone]]" => {
                    flush_entry(&mut entry, &mut tier)?;
                    flush_tier(&mut tier, &mut tiers)?;
                    flush_milestone(&mut milestone, &mut milestones)?;
                    milestone = Some(PartialMilestone::default());
                    table = Table::Milestone;
                    continue;
                }
                "[[tier]]" => {
                    flush_entry(&mut entry, &mut tier)?;
                    flush_tier(&mut tier, &mut tiers)?;
                    tier = Some(PartialTier::default());
                    table = Table::Tier;
                    continue;
                }
                "[[tier.capability]]" => {
                    flush_entry(&mut entry, &mut tier)?;
                    entry = Some(PartialEntry::default());
                    table = Table::Capability;
                    continue;
                }
                _ => {}
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!(
                    "line {line_number}: expected 'key = value': {line}"
                ));
            };
            let key = key.trim();
            let value = value.trim();
            match table {
                Table::Root => match key {
                    "schema_version" => set_once(
                        &mut schema_version,
                        parse_integer(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "tool" => set_once(
                        &mut tool,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "tool_version" => set_once(
                        &mut tool_version,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "source_capabilities" => set_once(
                        &mut source_capabilities,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "source_truth" => set_once(
                        &mut source_truth,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "audit" => set_once(
                        &mut audit,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    other => {
                        return Err(format!("line {line_number}: unknown matrix key '{other}'"));
                    }
                },
                Table::Summary => match key {
                    "capabilities" => set_once(
                        &mut summary_capabilities,
                        parse_count(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "tier0" | "tier1" | "tier2" | "tier3" => {
                        let index = (key.as_bytes()[4] - b'0') as usize;
                        set_once(
                            &mut summary_tiers[index],
                            parse_count(value, line_number)?,
                            key,
                            line_number,
                        )?;
                    }
                    other => {
                        return Err(format!("line {line_number}: unknown summary key '{other}'"));
                    }
                },
                Table::Milestone => match &mut milestone {
                    Some(partial) => partial.set(key, value, line_number)?,
                    None => {
                        return Err(format!(
                            "line {line_number}: milestone value outside a [[milestone]] section"
                        ));
                    }
                },
                Table::Tier => match &mut tier {
                    Some(partial) => partial.set(key, value, line_number)?,
                    None => {
                        return Err(format!(
                            "line {line_number}: tier value outside a [[tier]] section"
                        ));
                    }
                },
                Table::Capability => match &mut entry {
                    Some(partial) => partial.set(key, value, line_number)?,
                    None => {
                        return Err(format!(
                            "line {line_number}: capability value outside a [[tier.capability]] section"
                        ));
                    }
                },
            }
        }
        flush_entry(&mut entry, &mut tier)?;
        flush_tier(&mut tier, &mut tiers)?;
        flush_milestone(&mut milestone, &mut milestones)?;

        let document = MatrixDocument {
            audit: audit.ok_or("missing audit")?,
            summary: TierCounts {
                capabilities: summary_capabilities.ok_or("missing summary.capabilities")?,
                tiers: [
                    summary_tiers[0].ok_or("missing summary.tier0")?,
                    summary_tiers[1].ok_or("missing summary.tier1")?,
                    summary_tiers[2].ok_or("missing summary.tier2")?,
                    summary_tiers[3].ok_or("missing summary.tier3")?,
                ],
            },
            milestones,
            tiers,
        };
        document.validate(
            schema_version.ok_or("missing schema_version")?,
            &tool.ok_or("missing tool")?,
            &tool_version.ok_or("missing tool_version")?,
            &source_capabilities.ok_or("missing source_capabilities")?,
            &source_truth.ok_or("missing source_truth")?,
        )?;
        Ok(document)
    }

    fn validate(
        &self,
        schema_version: i64,
        tool: &str,
        tool_version: &str,
        source_capabilities: &str,
        source_truth: &str,
    ) -> Result<(), String> {
        if schema_version != 1 {
            return Err(format!(
                "unsupported capability-matrix schema version {schema_version}"
            ));
        }
        if tool != MATRIX_TOOL {
            return Err(format!("matrix tool is '{tool}', expected '{MATRIX_TOOL}'"));
        }
        if tool_version.is_empty() {
            return Err("matrix tool_version is empty".to_string());
        }
        if source_capabilities != CAPABILITIES_PATH {
            return Err(format!(
                "matrix source_capabilities is '{source_capabilities}', expected '{CAPABILITIES_PATH}'"
            ));
        }
        if source_truth != TRUTH_PATH {
            return Err(format!(
                "matrix source_truth is '{source_truth}', expected '{TRUTH_PATH}'"
            ));
        }
        if self.audit != "passed" && self.audit != "failed" {
            return Err(format!("invalid audit verdict: {}", self.audit));
        }
        let mut milestone_ids = BTreeSet::new();
        for milestone in &self.milestones {
            if milestone.id.is_empty() {
                return Err("milestone with an empty id".to_string());
            }
            if !milestone_ids.insert(milestone.id.as_str()) {
                return Err(format!("duplicate milestone id {}", milestone.id));
            }
            if milestone.status.is_empty() {
                return Err(format!("{}: empty milestone status", milestone.id));
            }
        }
        if self.tiers.len() != TIERS.len() {
            return Err(format!(
                "matrix has {} tier sections, expected {}",
                self.tiers.len(),
                TIERS.len()
            ));
        }
        let mut total = 0usize;
        let mut entry_ids = BTreeSet::new();
        for (index, section) in self.tiers.iter().enumerate() {
            if section.tier != TIERS[index] {
                return Err(format!(
                    "tier section {} is tier {}, expected {}",
                    index, section.tier, TIERS[index]
                ));
            }
            if section.capabilities.len() != self.summary.tiers[index] {
                return Err(format!(
                    "tier {}: summary says {}, section lists {}",
                    section.tier,
                    self.summary.tiers[index],
                    section.capabilities.len()
                ));
            }
            total += section.capabilities.len();
            for entry in &section.capabilities {
                if entry.id.is_empty() {
                    return Err(format!(
                        "tier {}: capability with an empty id",
                        section.tier
                    ));
                }
                if !entry_ids.insert(entry.id.as_str()) {
                    return Err(format!("duplicate capability id {}", entry.id));
                }
                let Some(milestone) = self
                    .milestones
                    .iter()
                    .find(|milestone| milestone.id == entry.milestone)
                else {
                    return Err(format!(
                        "{}: milestone {} is not listed",
                        entry.id, entry.milestone
                    ));
                };
                if milestone.accepted() != entry.milestone_accepted {
                    return Err(format!(
                        "{}: milestone_accepted disagrees with milestone {}",
                        entry.id, entry.milestone
                    ));
                }
            }
        }
        if total != self.summary.capabilities {
            return Err(format!(
                "summary says {} capabilities, sections list {total}",
                self.summary.capabilities
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct PartialMilestone {
    id: Option<String>,
    status: Option<String>,
    accepted: Option<bool>,
}

impl PartialMilestone {
    fn set(&mut self, key: &str, value: &str, line_number: usize) -> Result<(), String> {
        match key {
            "id" => set_once(
                &mut self.id,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "status" => set_once(
                &mut self.status,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "accepted" => set_once(
                &mut self.accepted,
                parse_boolean(value, line_number)?,
                key,
                line_number,
            ),
            other => Err(format!(
                "line {line_number}: unknown milestone key '{other}'"
            )),
        }
    }

    fn finish(self) -> Result<Milestone, String> {
        let milestone = Milestone {
            id: self.id.ok_or("milestone section is missing id")?,
            status: self.status.ok_or("milestone section is missing status")?,
        };
        let accepted = self
            .accepted
            .ok_or("milestone section is missing accepted")?;
        if milestone.accepted() != accepted {
            return Err(format!(
                "{}: accepted flag disagrees with status '{}'",
                milestone.id, milestone.status
            ));
        }
        Ok(milestone)
    }
}

#[derive(Debug, Default)]
struct PartialTier {
    tier: Option<i64>,
    capabilities: Option<usize>,
    entries: Vec<MatrixEntry>,
}

impl PartialTier {
    fn set(&mut self, key: &str, value: &str, line_number: usize) -> Result<(), String> {
        match key {
            "tier" => set_once(
                &mut self.tier,
                parse_integer(value, line_number)?,
                key,
                line_number,
            ),
            "capabilities" => set_once(
                &mut self.capabilities,
                parse_count(value, line_number)?,
                key,
                line_number,
            ),
            other => Err(format!("line {line_number}: unknown tier key '{other}'")),
        }
    }

    fn finish(mut self) -> Result<TierSection, String> {
        let tier = self.tier.ok_or("tier section is missing tier")?;
        let declared = self
            .capabilities
            .ok_or("tier section is missing capabilities")?;
        if declared != self.entries.len() {
            return Err(format!(
                "tier {tier}: declared {declared} capabilities, listed {}",
                self.entries.len()
            ));
        }
        for entry in &mut self.entries {
            entry.tier = tier;
        }
        Ok(TierSection {
            tier,
            capabilities: self.entries,
        })
    }
}

#[derive(Debug, Default)]
struct PartialEntry {
    id: Option<String>,
    name: Option<String>,
    milestone: Option<String>,
    status: Option<String>,
    milestone_accepted: Option<bool>,
    declared_tier: Option<i64>,
}

impl PartialEntry {
    fn set(&mut self, key: &str, value: &str, line_number: usize) -> Result<(), String> {
        match key {
            "id" => set_once(
                &mut self.id,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "name" => set_once(
                &mut self.name,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "milestone" => set_once(
                &mut self.milestone,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "status" => set_once(
                &mut self.status,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "milestone_accepted" => set_once(
                &mut self.milestone_accepted,
                parse_boolean(value, line_number)?,
                key,
                line_number,
            ),
            "declared_tier" => set_once(
                &mut self.declared_tier,
                parse_integer(value, line_number)?,
                key,
                line_number,
            ),
            other => Err(format!(
                "line {line_number}: unknown capability key '{other}'"
            )),
        }
    }

    fn finish(self) -> Result<MatrixEntry, String> {
        Ok(MatrixEntry {
            id: self.id.ok_or("capability section is missing id")?,
            name: self.name.ok_or("capability section is missing name")?,
            milestone: self
                .milestone
                .ok_or("capability section is missing milestone")?,
            status: self.status.ok_or("capability section is missing status")?,
            milestone_accepted: self
                .milestone_accepted
                .ok_or("capability section is missing milestone_accepted")?,
            declared_tier: self
                .declared_tier
                .ok_or("capability section is missing declared_tier")?,
            tier: 0,
        })
    }
}

fn flush_entry(
    entry: &mut Option<PartialEntry>,
    tier: &mut Option<PartialTier>,
) -> Result<(), String> {
    if let Some(partial) = entry.take() {
        let finished = partial.finish()?;
        tier.as_mut()
            .ok_or_else(|| format!("{}: capability outside a [[tier]] section", finished.id))?
            .entries
            .push(finished);
    }
    Ok(())
}

fn flush_tier(tier: &mut Option<PartialTier>, tiers: &mut Vec<TierSection>) -> Result<(), String> {
    if let Some(partial) = tier.take() {
        tiers.push(partial.finish()?);
    }
    Ok(())
}

fn flush_milestone(
    milestone: &mut Option<PartialMilestone>,
    milestones: &mut Vec<Milestone>,
) -> Result<(), String> {
    if let Some(partial) = milestone.take() {
        milestones.push(partial.finish()?);
    }
    Ok(())
}

fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    key: &str,
    line_number: usize,
) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("line {line_number}: duplicate key '{key}'"));
    }
    Ok(())
}

fn parse_string(value: &str, line_number: usize) -> Result<String, String> {
    let inner = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or_else(|| format!("line {line_number}: expected a TOML basic string, got {value}"))?;
    let mut out = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let digits: String = characters.by_ref().take(4).collect();
                let code = u32::from_str_radix(&digits, 16).map_err(|error| {
                    format!("line {line_number}: invalid \\u escape '{digits}': {error}")
                })?;
                let character = char::from_u32(code)
                    .ok_or_else(|| format!("line {line_number}: invalid \\u escape '{digits}'"))?;
                out.push(character);
            }
            other => {
                return Err(format!(
                    "line {line_number}: unsupported string escape \\{}",
                    other.map_or_else(|| "<end>".to_string(), |c| c.to_string())
                ));
            }
        }
    }
    Ok(out)
}

fn parse_integer(value: &str, line_number: usize) -> Result<i64, String> {
    value
        .parse()
        .map_err(|error| format!("line {line_number}: invalid integer '{value}': {error}"))
}

fn parse_count(value: &str, line_number: usize) -> Result<usize, String> {
    value
        .parse()
        .map_err(|error| format!("line {line_number}: invalid count '{value}': {error}"))
}

fn parse_boolean(value: &str, line_number: usize) -> Result<bool, String> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!(
            "line {line_number}: expected true or false, got {value}"
        )),
    }
}

/// Runs the matrix audit over the repository state.
pub fn audit() -> Report {
    match Matrix::load(&repository_root()) {
        Ok(matrix) => matrix.audit(),
        Err(error) => {
            let mut report = Report::new(SCOPE);
            report.record("sources_are_readable", false, error);
            report
        }
    }
}

/// The recorded matrix text.
pub fn record() -> Result<String, String> {
    Matrix::load(&repository_root())?.render()
}

fn as_object<'a>(value: &'a JsonValue, what: &str) -> Result<&'a JsonObject, String> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(format!("{what} is not a JSON object")),
    }
}

fn string_field(object: &JsonObject, key: &str, what: &str) -> Result<String, String> {
    object
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{what} is missing string field '{key}'"))
}
