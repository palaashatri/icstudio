//! Deterministic DRC report model and JSON rendering/parsing.

use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::Rect;

use crate::DrcError;
use crate::deck::{LayerSpec, RuleKind};

/// One rule violation with its marker rectangle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// Rule that produced the violation.
    pub rule: String,
    pub kind: RuleKind,
    /// Referenced layers in rule order.
    pub layers: Vec<LayerSpec>,
    /// Offending region in absolute database units.
    pub marker: Rect,
    /// Cell that contains the (first) offending shape.
    pub cell: String,
    pub message: String,
}

impl Violation {
    /// One compact JSON object, stable key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"rule\":\"{}\",\"kind\":\"{}\",\"layers\":[{}],\"marker\":{},\"cell\":\"{}\",\"message\":\"{}\"}}",
            escape(&self.rule),
            self.kind.as_str(),
            self.layers
                .iter()
                .map(layer_json)
                .collect::<Vec<_>>()
                .join(","),
            marker_json(&self.marker),
            escape(&self.cell),
            escape(&self.message)
        )
    }

    /// Inverse of [`Violation::to_json`].
    ///
    /// Every field is required; unknown fields are ignored so newer writers
    /// can add data without breaking older readers.
    pub fn from_json(value: &JsonValue) -> Result<Self, DrcError> {
        let kind = parse_kind(string_field(value, "kind")?)?;
        let layers = value
            .get("layers")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| DrcError("DRC violation is missing 'layers'".to_string()))?
            .iter()
            .map(parse_layer)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Violation {
            rule: string_field(value, "rule")?.to_string(),
            kind,
            layers,
            marker: parse_marker(
                value
                    .get("marker")
                    .ok_or_else(|| DrcError("DRC violation is missing 'marker'".to_string()))?,
            )?,
            cell: string_field(value, "cell")?.to_string(),
            message: string_field(value, "message")?.to_string(),
        })
    }
}

/// Complete rule-check result for one layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrcReport {
    /// Layout library name.
    pub layout: String,
    /// Violations sorted by rule, marker coordinates, then cell.
    pub violations: Vec<Violation>,
    /// Number of rules evaluated.
    pub checked_rules: usize,
    /// Number of flattened absolute shapes examined.
    pub checked_shapes: usize,
}

impl DrcReport {
    /// Full report JSON, stable key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"layout\":\"{}\",\"violations\":[{}],\"checkedRules\":{},\"checkedShapes\":{}}}",
            escape(&self.layout),
            self.violations
                .iter()
                .map(Violation::to_json)
                .collect::<Vec<_>>()
                .join(","),
            self.checked_rules,
            self.checked_shapes
        )
    }

    /// Parses the canonical JSON written by [`DrcReport::to_json`].
    ///
    /// This is the public reader for persisted reports
    /// (`<project>/.icstudio/drc/<runId>/report.json`). Violations keep their
    /// stored order, which the engine already sorts deterministically.
    pub fn from_json(text: &str) -> Result<Self, DrcError> {
        let value = parse(text)
            .map_err(|error| DrcError(format!("invalid DRC report JSON: {}", error.0)))?;
        let violations = value
            .get("violations")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| DrcError("DRC report is missing 'violations'".to_string()))?
            .iter()
            .enumerate()
            .map(|(index, violation)| {
                Violation::from_json(violation)
                    .map_err(|error| DrcError(format!("violation {index}: {}", error.0)))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(DrcReport {
            layout: string_field(&value, "layout")?.to_string(),
            violations,
            checked_rules: count_field(&value, "checkedRules")?,
            checked_shapes: count_field(&value, "checkedShapes")?,
        })
    }
}

fn string_field<'a>(value: &'a JsonValue, key: &str) -> Result<&'a str, DrcError> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| DrcError(format!("DRC report is missing string field '{key}'")))
}

fn count_field(value: &JsonValue, key: &str) -> Result<usize, DrcError> {
    let count = value
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| DrcError(format!("DRC report is missing integer field '{key}'")))?;
    usize::try_from(count)
        .map_err(|_| DrcError(format!("DRC report field '{key}' is negative: {count}")))
}

fn parse_kind(text: &str) -> Result<RuleKind, DrcError> {
    match text {
        "min_width" => Ok(RuleKind::MinWidth),
        "min_spacing" => Ok(RuleKind::MinSpacing),
        "enclosure" => Ok(RuleKind::Enclosure),
        "spacing_table" => Ok(RuleKind::SpacingTable),
        "min_area" => Ok(RuleKind::MinArea),
        "empty" => Ok(RuleKind::Empty),
        other => Err(DrcError(format!("unknown DRC rule kind '{other}'"))),
    }
}

fn parse_layer(value: &JsonValue) -> Result<LayerSpec, DrcError> {
    Ok(LayerSpec {
        name: string_field(value, "name")?.to_string(),
        layer: layer_number(value, "layer")?,
        datatype: layer_number(value, "datatype")?,
    })
}

fn layer_number(value: &JsonValue, key: &str) -> Result<u16, DrcError> {
    let number = value
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| DrcError(format!("DRC layer is missing integer field '{key}'")))?;
    u16::try_from(number)
        .map_err(|_| DrcError(format!("DRC layer field '{key}' is out of range: {number}")))
}

fn parse_marker(value: &JsonValue) -> Result<Rect, DrcError> {
    let coordinate = |key: &str| {
        value
            .get(key)
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| DrcError(format!("DRC marker is missing integer field '{key}'")))
    };
    Rect::new(
        coordinate("minX")?,
        coordinate("minY")?,
        coordinate("maxX")?,
        coordinate("maxY")?,
    )
    .map_err(|error| DrcError(format!("invalid DRC marker: {}", error.0)))
}

fn layer_json(layer: &LayerSpec) -> String {
    format!(
        "{{\"name\":\"{}\",\"layer\":{},\"datatype\":{}}}",
        escape(&layer.name),
        layer.layer,
        layer.datatype
    )
}

fn marker_json(rect: &Rect) -> String {
    format!(
        "{{\"minX\":{},\"minY\":{},\"maxX\":{},\"maxY\":{}}}",
        rect.min_x, rect.min_y, rect.max_x, rect.max_y
    )
}

/// Escapes a value for inclusion inside a JSON string literal.
fn escape(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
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
fn is_iso_control(character: char) -> bool {
    let value = character as u32;
    value < 0x20 || (0x7f..=0x9f).contains(&value)
}
