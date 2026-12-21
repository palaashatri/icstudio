//! ICStudio technology-file subset: a small, documented line format that
//! imports layer mappings plus minimum width/spacing values into a
//! [`TechnologyInfo`].
//!
//! This is **not** a parser for real foundry technology files (for example
//! Cadence `techfile` syntax, LEF technology sections, or any vendor format),
//! and it must not be described as one. It is the ICStudio subset format,
//! invented for clean-room structural data: one directive per line,
//! whitespace-separated tokens.
//!
//! # Format
//!
//! ```text
//! # comment line (also //)
//! layer NAME PURPOSE GDS_LAYER GDS_DATATYPE
//! layer NAME PURPOSE            # unmapped layer (no GDS numbers)
//! layer NAME PURPOSE - -        # unmapped layer (explicit dashes)
//! width LAYER VALUE
//! spacing LAYER_A LAYER_B VALUE
//! ```
//!
//! - `layer`: `NAME` and `PURPOSE` are the Technology layer-purpose pair
//!   (the second token is the purpose, e.g. `drawing` or `pin`; in the
//!   task's shorthand `layer NAME DATATYPE GDS_LAYER GDS_DATATYPE` it is the
//!   `DATATYPE` token, exposed as [`TechLayer::purpose`] and aliased by
//!   [`TechLayer::datatype`]). `GDS_LAYER` / `GDS_DATATYPE` are decimal
//!   `0..=65535`. Giving only one of them (a lone `-`) is an error. The
//!   two-token-short form and the `- -` form both record an unmapped layer,
//!   which conversion drops and reports (see [`TechnologyInfo::to_technology`]).
//! - `width LAYER VALUE`: minimum width for one layer. `VALUE` is a
//!   non-negative integer in database units (the same integer units the
//!   DRC decks and geometry kernel use; no floating point is accepted or
//!   stored). Zero is allowed; negative values are rejected.
//! - `spacing LAYER_A LAYER_B VALUE`: minimum spacing between two layers.
//!   The pair is unordered: `spacing A B v` and `spacing B A v` are the same
//!   rule, stored under the lexicographically sorted key. `A == B` (self
//!   spacing) is allowed.
//! - Blank lines and full-line `#` / `//` comments are ignored. Trailing
//!   comments are not stripped; extra tokens are an error.
//! - `via` / `def` lines are **not** part of this subset. They are rejected
//!   with an unsupported-directive error rather than silently mis-parsed.
//!
//! Width/spacing rules may appear before or after the layers they reference;
//! references are checked once the whole file has been read, but errors still
//! carry the line number of the referencing rule.
//!
//! # Errors
//!
//! Every parse error is a [`PdkError`] whose message ends with
//! `at line {1-based line}` and names the offending directive/token:
//! unknown layer, duplicate layer/width/spacing, duplicate GDS mapping,
//! incomplete GDS mapping, negative or non-integer value, out-of-range GDS
//! number, wrong field count, and unsupported directive.
//!
//! # Conversion
//!
//! [`TechnologyInfo::to_technology`] builds a [`Technology`] containing only
//! the mapped layers (purpose `drawing`/`pin`/… and the GDS pair become the
//! [`Layer`]). Unmapped layers are returned in
//! [`TechnologyConversion::dropped_layers`], sorted by `(name, purpose)`, so
//! the drop is reported rather than silent. Width/spacing rules remain in
//! the [`TechnologyInfo`] and are not carried into the converted
//! technology: this conversion does not populate the canonical
//! [`Layer`] LEF routing-attribute fields (`width_um`/`spacing_um` are
//! micrometre LEF values, whereas these rules are database units, and
//! cross-layer spacings have no per-layer representation). Those fields
//! are populated only from LEF via [`Technology::from_lef_technology`].

use std::collections::{BTreeMap, BTreeSet};

use crate::{Layer, PdkError, Technology, invalid, validate_identifier};

/// One layer entry from the technology subset file: either mapped to a GDS
/// layer/datatype pair or explicitly unmapped (`None`/`None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TechLayer {
    pub name: String,
    /// Layer purpose (the techfile `DATATYPE` token), e.g. `drawing`, `pin`.
    pub purpose: String,
    pub gds_layer: Option<u16>,
    pub gds_datatype: Option<u16>,
}

impl TechLayer {
    pub fn new(
        name: impl Into<String>,
        purpose: impl Into<String>,
        gds_layer: Option<u16>,
        gds_datatype: Option<u16>,
    ) -> Self {
        TechLayer {
            name: name.into(),
            purpose: purpose.into(),
            gds_layer,
            gds_datatype,
        }
    }

    /// A layer with a GDS mapping.
    pub fn mapped(
        name: impl Into<String>,
        purpose: impl Into<String>,
        gds_layer: u16,
        gds_datatype: u16,
    ) -> Self {
        TechLayer::new(name, purpose, Some(gds_layer), Some(gds_datatype))
    }

    /// A layer without a GDS mapping; conversion to [`Technology`] drops it.
    pub fn unmapped(name: impl Into<String>, purpose: impl Into<String>) -> Self {
        TechLayer::new(name, purpose, None, None)
    }

    /// Alias for [`Self::purpose`]: the techfile token called `DATATYPE`.
    pub fn datatype(&self) -> &str {
        &self.purpose
    }

    /// True when both GDS numbers are present.
    pub fn is_mapped(&self) -> bool {
        self.gds_layer.is_some() && self.gds_datatype.is_some()
    }

    fn validate(&self) -> Result<(), PdkError> {
        validate_identifier("layer", &self.name)?;
        validate_identifier("purpose", &self.purpose)?;
        match (self.gds_layer, self.gds_datatype) {
            (Some(_), Some(_)) | (None, None) => Ok(()),
            _ => Err(invalid(format!(
                "layer '{}:{}' has an incomplete GDS mapping",
                self.name, self.purpose
            ))),
        }
    }
}

/// Parsed ICStudio technology subset: layers plus minimum width/spacing rules.
///
/// `layers` preserves file order (duplicates are rejected). `widths` maps a
/// layer name to its minimum width in DBU. `spacings` maps an unordered,
/// lexicographically sorted layer pair to its minimum spacing in DBU.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TechnologyInfo {
    pub layers: Vec<TechLayer>,
    pub widths: BTreeMap<String, i64>,
    pub spacings: BTreeMap<(String, String), i64>,
}

impl TechnologyInfo {
    /// Parses the ICStudio subset format (see the module documentation).
    pub fn parse(text: &str) -> Result<Self, PdkError> {
        parse_technology_info(text)
    }

    /// Alias for [`Self::parse`].
    pub fn from_text(text: &str) -> Result<Self, PdkError> {
        parse_technology_info(text)
    }

    /// Re-validates a (possibly hand-built) info set: layer identifiers and
    /// GDS-mapping completeness, duplicate layer-purpose pairs, duplicate
    /// GDS mappings, non-normalized spacing keys, unknown layer references
    /// in widths/spacings, and negative rule values.
    pub fn validate(&self) -> Result<(), PdkError> {
        let mut pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
        let mut gds: BTreeSet<(u16, u16)> = BTreeSet::new();
        let mut names: BTreeSet<&str> = BTreeSet::new();
        for layer in &self.layers {
            layer.validate()?;
            if !pairs.insert((layer.name.as_str(), layer.purpose.as_str())) {
                return Err(invalid(format!(
                    "duplicate layer '{}:{}'",
                    layer.name, layer.purpose
                )));
            }
            if let (Some(gds_layer), Some(gds_datatype)) = (layer.gds_layer, layer.gds_datatype)
                && !gds.insert((gds_layer, gds_datatype))
            {
                return Err(invalid(format!(
                    "duplicate GDS mapping {gds_layer}/{gds_datatype}"
                )));
            }
            names.insert(layer.name.as_str());
        }
        for (layer, value) in &self.widths {
            validate_identifier("layer", layer)?;
            if !names.contains(layer.as_str()) {
                return Err(invalid(format!("width references unknown layer '{layer}'")));
            }
            if *value < 0 {
                return Err(invalid(format!(
                    "negative width {value} for layer '{layer}'"
                )));
            }
        }
        for ((first, second), value) in &self.spacings {
            validate_identifier("layer", first)?;
            validate_identifier("layer", second)?;
            if first > second {
                return Err(invalid(format!(
                    "spacing key ('{first}', '{second}') is not in sorted order"
                )));
            }
            if !names.contains(first.as_str()) {
                return Err(invalid(format!(
                    "spacing references unknown layer '{first}'"
                )));
            }
            if !names.contains(second.as_str()) {
                return Err(invalid(format!(
                    "spacing references unknown layer '{second}'"
                )));
            }
            if *value < 0 {
                return Err(invalid(format!(
                    "negative spacing {value} for layers '{first}'/'{second}'"
                )));
            }
        }
        Ok(())
    }

    /// Converts to a [`Technology`] with the given name and DBU-per-micron.
    ///
    /// Only layers with a GDS mapping become [`Layer`]s. Unmapped layers are
    /// reported in [`TechnologyConversion::dropped_layers`], sorted by
    /// `(name, purpose)`. Width/spacing rules stay in this
    /// `TechnologyInfo`; they do not populate the converted layers'
    /// LEF routing-attribute fields (see the module documentation).
    pub fn to_technology(
        &self,
        name: impl Into<String>,
        dbu_per_micron: u64,
    ) -> Result<TechnologyConversion, PdkError> {
        self.validate()?;
        let mut technology = Technology::create(name, dbu_per_micron)?;
        let mut ordered: Vec<&TechLayer> = self.layers.iter().collect();
        ordered.sort_by(|left, right| {
            (left.name.as_str(), left.purpose.as_str())
                .cmp(&(right.name.as_str(), right.purpose.as_str()))
        });
        let mut dropped_layers = Vec::new();
        for layer in ordered {
            match (layer.gds_layer, layer.gds_datatype) {
                (Some(gds_layer), Some(gds_datatype)) => {
                    technology.add_layer(Layer::new(
                        layer.name.clone(),
                        layer.purpose.clone(),
                        gds_layer,
                        gds_datatype,
                    ))?;
                }
                _ => dropped_layers.push(layer.clone()),
            }
        }
        technology.validate()?;
        Ok(TechnologyConversion {
            technology,
            dropped_layers,
        })
    }

    /// Consuming alias for [`Self::to_technology`].
    pub fn into_technology(
        self,
        name: impl Into<String>,
        dbu_per_micron: u64,
    ) -> Result<TechnologyConversion, PdkError> {
        self.to_technology(name, dbu_per_micron)
    }
}

impl Technology {
    /// Builds a technology from parsed subset info; see
    /// [`TechnologyInfo::to_technology`].
    pub fn from_technology_info(
        info: &TechnologyInfo,
        name: impl Into<String>,
        dbu_per_micron: u64,
    ) -> Result<TechnologyConversion, PdkError> {
        info.to_technology(name, dbu_per_micron)
    }
}

/// Result of [`TechnologyInfo::to_technology`]: the converted technology plus
/// the layers that had no GDS mapping and were therefore dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TechnologyConversion {
    pub technology: Technology,
    /// Unmapped layers, sorted by `(name, purpose)`.
    pub dropped_layers: Vec<TechLayer>,
}

impl TechnologyConversion {
    /// Human-readable dropped-entry report, e.g.
    /// `layer 'well:drawing' has no GDS mapping and was dropped`.
    pub fn dropped_descriptions(&self) -> Vec<String> {
        self.dropped_layers
            .iter()
            .map(|layer| {
                format!(
                    "layer '{}:{}' has no GDS mapping and was dropped",
                    layer.name, layer.purpose
                )
            })
            .collect()
    }

    /// Alias for [`Self::dropped_descriptions`].
    pub fn report(&self) -> Vec<String> {
        self.dropped_descriptions()
    }
}

/// Parses the ICStudio technology subset format; see the module docs.
pub fn parse_technology_info(text: &str) -> Result<TechnologyInfo, PdkError> {
    struct PendingWidth {
        layer: String,
        value: i64,
        line: usize,
    }
    struct PendingSpacing {
        first: String,
        second: String,
        value: i64,
        line: usize,
    }

    let mut layers: Vec<TechLayer> = Vec::new();
    let mut layer_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    let mut gds_pairs: BTreeSet<(u16, u16)> = BTreeSet::new();
    let mut pending_widths: Vec<PendingWidth> = Vec::new();
    let mut width_layers: BTreeSet<String> = BTreeSet::new();
    let mut pending_spacings: Vec<PendingSpacing> = Vec::new();
    let mut spacing_pairs: BTreeSet<(String, String)> = BTreeSet::new();

    for (index, raw_line) in text.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match tokens[0] {
            "layer" => {
                if tokens.len() != 3 && tokens.len() != 5 {
                    return Err(invalid(format!(
                        "invalid layer record at line {line_number}: '{line}'"
                    )));
                }
                let name = tokens[1];
                let purpose = tokens[2];
                validate_identifier("layer", name)
                    .map_err(|error| with_line(error, line_number))?;
                validate_identifier("purpose", purpose)
                    .map_err(|error| with_line(error, line_number))?;
                let (gds_layer, gds_datatype) = if tokens.len() == 3
                    || (tokens[3] == "-" && tokens[4] == "-")
                {
                    (None, None)
                } else if tokens[3] == "-" || tokens[4] == "-" {
                    return Err(invalid(format!(
                        "incomplete GDS mapping for layer '{name}:{purpose}' at line {line_number}"
                    )));
                } else {
                    (
                        Some(parse_gds_value(tokens[3], "GDS layer", line_number)?),
                        Some(parse_gds_value(tokens[4], "GDS datatype", line_number)?),
                    )
                };
                if !layer_pairs.insert((name.to_string(), purpose.to_string())) {
                    return Err(invalid(format!(
                        "duplicate layer '{name}:{purpose}' at line {line_number}"
                    )));
                }
                if let (Some(gds_layer), Some(gds_datatype)) = (gds_layer, gds_datatype)
                    && !gds_pairs.insert((gds_layer, gds_datatype))
                {
                    return Err(invalid(format!(
                        "duplicate GDS mapping {gds_layer}/{gds_datatype} at line {line_number}"
                    )));
                }
                layers.push(TechLayer::new(name, purpose, gds_layer, gds_datatype));
            }
            "width" => {
                if tokens.len() != 3 {
                    return Err(invalid(format!(
                        "invalid width record at line {line_number}: '{line}'"
                    )));
                }
                let layer = tokens[1];
                validate_identifier("layer", layer)
                    .map_err(|error| with_line(error, line_number))?;
                let value = parse_rule_value(tokens[2], "width", line_number)?;
                if !width_layers.insert(layer.to_string()) {
                    return Err(invalid(format!(
                        "duplicate width for layer '{layer}' at line {line_number}"
                    )));
                }
                pending_widths.push(PendingWidth {
                    layer: layer.to_string(),
                    value,
                    line: line_number,
                });
            }
            "spacing" => {
                if tokens.len() != 4 {
                    return Err(invalid(format!(
                        "invalid spacing record at line {line_number}: '{line}'"
                    )));
                }
                let first = tokens[1];
                let second = tokens[2];
                validate_identifier("layer", first)
                    .map_err(|error| with_line(error, line_number))?;
                validate_identifier("layer", second)
                    .map_err(|error| with_line(error, line_number))?;
                let value = parse_rule_value(tokens[3], "spacing", line_number)?;
                let key = sorted_pair(first, second);
                if !spacing_pairs.insert(key) {
                    return Err(invalid(format!(
                        "duplicate spacing for layers '{first}'/'{second}' at line {line_number}"
                    )));
                }
                pending_spacings.push(PendingSpacing {
                    first: first.to_string(),
                    second: second.to_string(),
                    value,
                    line: line_number,
                });
            }
            directive @ ("via" | "def") => {
                return Err(invalid(format!(
                    "unsupported technology directive '{directive}' at line {line_number}: \
                     via/def lines are not part of the ICStudio technology subset format"
                )));
            }
            directive => {
                return Err(invalid(format!(
                    "unsupported technology directive '{directive}' at line {line_number}"
                )));
            }
        }
    }

    let known_layers: BTreeSet<&str> = layers.iter().map(|layer| layer.name.as_str()).collect();
    let mut widths = BTreeMap::new();
    for pending in pending_widths {
        if !known_layers.contains(pending.layer.as_str()) {
            return Err(invalid(format!(
                "unknown layer '{}' in width at line {}",
                pending.layer, pending.line
            )));
        }
        widths.insert(pending.layer, pending.value);
    }
    let mut spacings = BTreeMap::new();
    for pending in pending_spacings {
        for layer in [&pending.first, &pending.second] {
            if !known_layers.contains(layer.as_str()) {
                return Err(invalid(format!(
                    "unknown layer '{layer}' in spacing at line {}",
                    pending.line
                )));
            }
        }
        spacings.insert(sorted_pair(&pending.first, &pending.second), pending.value);
    }

    let info = TechnologyInfo {
        layers,
        widths,
        spacings,
    };
    info.validate()?;
    Ok(info)
}

fn sorted_pair(first: &str, second: &str) -> (String, String) {
    if first <= second {
        (first.to_string(), second.to_string())
    } else {
        (second.to_string(), first.to_string())
    }
}

fn with_line(error: PdkError, line_number: usize) -> PdkError {
    // Messages from validate_identifier do not yet carry a line reference.
    invalid(format!("{} at line {line_number}", error.0))
}

fn parse_gds_value(value: &str, kind: &str, line_number: usize) -> Result<u16, PdkError> {
    match value.parse::<i64>() {
        Ok(parsed) if (0..=0xFFFF).contains(&parsed) => Ok(parsed as u16),
        Ok(_) => Err(invalid(format!(
            "invalid {kind} '{value}' at line {line_number}: value out of range 0..=65535"
        ))),
        Err(_) => Err(invalid(format!(
            "invalid {kind} '{value}' at line {line_number}: For input string: \"{value}\""
        ))),
    }
}

fn parse_rule_value(value: &str, kind: &str, line_number: usize) -> Result<i64, PdkError> {
    match value.parse::<i64>() {
        Ok(parsed) if parsed < 0 => Err(invalid(format!(
            "negative {kind} value {value} at line {line_number}"
        ))),
        Ok(parsed) => Ok(parsed),
        Err(_) => Err(invalid(format!(
            "invalid {kind} value '{value}' at line {line_number}: expected a non-negative integer in database units"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# ICStudio subset sample (not a foundry techfile)
layer metal1 drawing 68 20
layer metal1 pin 68 16
layer poly drawing 2 0
layer well drawing
layer nwell drawing - -
width metal1 200
width poly 150
spacing metal1 metal1 220
spacing poly metal1 180
";

    #[test]
    fn parses_layers_widths_and_spacings() {
        let info = TechnologyInfo::parse(SAMPLE).unwrap();
        assert_eq!(info.layers.len(), 5);
        let metal = &info.layers[0];
        assert_eq!(metal.name, "metal1");
        assert_eq!(metal.purpose, "drawing");
        assert_eq!(metal.datatype(), "drawing");
        assert_eq!((metal.gds_layer, metal.gds_datatype), (Some(68), Some(20)));
        assert!(metal.is_mapped());
        // Short form and dash form both record unmapped layers.
        assert_eq!(info.layers[3].gds_layer, None);
        assert!(!info.layers[3].is_mapped());
        assert_eq!(info.layers[4].gds_datatype, None);

        assert_eq!(info.widths["metal1"], 200);
        assert_eq!(info.widths["poly"], 150);
        assert_eq!(
            info.spacings[&("metal1".to_string(), "metal1".to_string())],
            220
        );
        // spacing poly metal1 is stored under the sorted key.
        assert_eq!(
            info.spacings[&("metal1".to_string(), "poly".to_string())],
            180
        );
        info.validate().unwrap();
    }

    #[test]
    fn rules_may_precede_the_layers_they_reference() {
        let info = TechnologyInfo::parse("width metal1 200\nlayer metal1 drawing 68 20\n").unwrap();
        assert_eq!(info.widths["metal1"], 200);
    }

    #[test]
    fn conversion_keeps_only_mapped_layers_and_reports_dropped() {
        let info = TechnologyInfo::parse(SAMPLE).unwrap();
        let conversion = info.to_technology("open_demo", 1000).unwrap();
        let technology = &conversion.technology;
        assert_eq!(technology.name(), "open_demo");
        assert_eq!(technology.dbu_per_micron(), 1000);
        assert_eq!(technology.layers().len(), 3);
        let metal = technology.layer("metal1", "drawing").unwrap();
        assert_eq!((metal.gds_layer, metal.gds_datatype), (68, 20));
        assert_eq!(technology.layer("metal1", "pin").unwrap().gds_datatype, 16);
        assert!(technology.layer("poly", "drawing").is_some());
        assert!(technology.layer("well", "drawing").is_none());

        // Dropped entries are sorted by (name, purpose): nwell before well.
        let dropped: Vec<(&str, &str)> = conversion
            .dropped_layers
            .iter()
            .map(|layer| (layer.name.as_str(), layer.purpose.as_str()))
            .collect();
        assert_eq!(dropped, [("nwell", "drawing"), ("well", "drawing")]);
        let report = conversion.dropped_descriptions();
        assert_eq!(report.len(), 2);
        assert!(report[0].contains("nwell:drawing"), "{}", report[0]);
        assert!(report[0].contains("dropped"), "{}", report[0]);
        assert_eq!(conversion.report(), report);
    }

    #[test]
    fn conversion_is_deterministic_and_reachable_via_technology() {
        let info = TechnologyInfo::parse(SAMPLE).unwrap();
        let first = info.to_technology("demo", 1000).unwrap();
        let second = Technology::from_technology_info(&info, "demo", 1000).unwrap();
        assert_eq!(first, second);
        assert_eq!(first, info.clone().into_technology("demo", 1000).unwrap());
    }

    #[test]
    fn unknown_layers_in_rules_are_rejected_with_line_numbers() {
        let text = "layer metal1 drawing 68 20\nwidth metal2 100\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("unknown layer 'metal2'"), "{}", error.0);
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "layer metal1 drawing 68 20\nspacing metal1 poly 100\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("unknown layer 'poly'"), "{}", error.0);
        assert!(error.0.contains("line 2"), "{}", error.0);
    }

    #[test]
    fn duplicates_are_rejected_with_line_numbers() {
        let text = "layer metal1 drawing 68 20\nlayer metal1 drawing 68 21\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(
            error.0.contains("duplicate layer 'metal1:drawing'"),
            "{}",
            error.0
        );
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "layer metal1 drawing 68 20\nlayer poly drawing 68 20\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(
            error.0.contains("duplicate GDS mapping 68/20"),
            "{}",
            error.0
        );
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "layer metal1 drawing 68 20\nwidth metal1 100\nwidth metal1 200\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("duplicate width"), "{}", error.0);
        assert!(error.0.contains("line 3"), "{}", error.0);

        // Spacing pairs are unordered: the reversed repeat is a duplicate.
        let text = "layer metal1 drawing 68 20\nlayer poly drawing 2 0\n\
                    spacing metal1 poly 100\nspacing poly metal1 100\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("duplicate spacing"), "{}", error.0);
        assert!(error.0.contains("line 4"), "{}", error.0);
    }

    #[test]
    fn negative_and_non_integer_values_are_rejected() {
        let text = "layer metal1 drawing 68 20\nwidth metal1 -5\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("negative width value -5"), "{}", error.0);
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "layer metal1 drawing 68 20\nspacing metal1 metal1 -1\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("negative spacing value -1"), "{}", error.0);
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "layer metal1 drawing 68 20\nwidth metal1 0.5\n";
        let error = TechnologyInfo::parse(text).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);
    }

    #[test]
    fn malformed_records_are_rejected_with_line_numbers() {
        for (text, needle) in [
            ("layer metal1\n", "invalid layer record at line 1"),
            (
                "layer metal1 drawing 68\n",
                "invalid layer record at line 1",
            ),
            ("layer metal1 drawing - 20\n", "incomplete GDS mapping"),
            ("layer metal1 drawing 65536 20\n", "out of range"),
            ("layer metal1 drawing -1 20\n", "out of range"),
            ("layer metal1 drawing abc 20\n", "invalid GDS layer"),
            ("width metal1\n", "invalid width record at line 1"),
            (
                "layer metal1 drawing 68 20\nspacing metal1 100\n",
                "invalid spacing record at line 2",
            ),
        ] {
            let error = TechnologyInfo::parse(text).unwrap_err();
            assert!(error.0.contains(needle), "{} ({text:?})", error.0);
        }
    }

    #[test]
    fn via_and_unknown_directives_are_reported_as_unsupported() {
        let error = TechnologyInfo::parse("via VIA1 metal1 poly 70 20\n").unwrap_err();
        assert!(
            error.0.contains("unsupported technology directive 'via'"),
            "{}",
            error.0
        );
        assert!(
            error
                .0
                .contains("not part of the ICStudio technology subset"),
            "{}",
            error.0
        );
        assert!(error.0.contains("line 1"), "{}", error.0);

        let error = TechnologyInfo::parse("frobnicate metal1\n").unwrap_err();
        assert!(
            error
                .0
                .contains("unsupported technology directive 'frobnicate'"),
            "{}",
            error.0
        );
        assert!(error.0.contains("line 1"), "{}", error.0);
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let text = "\n# heading\n// another\n\nlayer metal1 drawing 68 20\n\n";
        let info = TechnologyInfo::parse(text).unwrap();
        assert_eq!(info.layers.len(), 1);
    }

    #[test]
    fn hand_built_invalid_info_is_rejected_by_validate() {
        let mut info = TechnologyInfo::parse(SAMPLE).unwrap();
        info.widths.insert("metal1".to_string(), -1);
        let error = info.validate().unwrap_err();
        assert!(error.0.contains("negative width"), "{}", error.0);

        let mut info = TechnologyInfo::parse(SAMPLE).unwrap();
        info.widths.insert("ghost".to_string(), 10);
        let error = info.validate().unwrap_err();
        assert!(error.0.contains("unknown layer 'ghost'"), "{}", error.0);

        let mut info = TechnologyInfo {
            layers: vec![
                TechLayer::mapped("a", "drawing", 1, 0),
                TechLayer::mapped("b", "drawing", 1, 0),
            ],
            widths: BTreeMap::new(),
            spacings: BTreeMap::new(),
        };
        let error = info.validate().unwrap_err();
        assert!(error.0.contains("duplicate GDS mapping"), "{}", error.0);

        info.layers[1] = TechLayer::new("b", "drawing", Some(1), None);
        let error = info.validate().unwrap_err();
        assert!(error.0.contains("incomplete GDS mapping"), "{}", error.0);

        info.layers[1] = TechLayer::unmapped("a", "drawing");
        let error = info.validate().unwrap_err();
        assert!(error.0.contains("duplicate layer"), "{}", error.0);
    }

    #[test]
    fn conversion_rejects_duplicate_gds_mappings_in_hand_built_info() {
        let info = TechnologyInfo {
            layers: vec![
                TechLayer::mapped("a", "drawing", 1, 0),
                TechLayer::mapped("b", "drawing", 1, 0),
            ],
            widths: BTreeMap::new(),
            spacings: BTreeMap::new(),
        };
        assert!(info.to_technology("demo", 1000).is_err());
    }

    #[test]
    fn empty_text_parses_to_empty_info() {
        let info = TechnologyInfo::parse("\n# nothing\n").unwrap();
        assert_eq!(info, TechnologyInfo::default());
        let conversion = info.to_technology("demo", 1000).unwrap();
        assert!(conversion.technology.layers().is_empty());
        assert!(conversion.dropped_layers.is_empty());
    }
}
