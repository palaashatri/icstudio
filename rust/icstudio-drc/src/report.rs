//! Deterministic DRC report model and JSON rendering.

use icstudio_project::Rect;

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
