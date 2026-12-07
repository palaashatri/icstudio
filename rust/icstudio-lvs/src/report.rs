//! Deterministic LVS report model and JSON rendering.

use std::collections::BTreeMap;

/// Why a mismatch was reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MismatchKind {
    /// A netlist device has no extracted counterpart.
    MissingDevice,
    /// An extracted device has no netlist counterpart.
    ExtraDevice,
    /// A net or terminal maps to a differently-named net.
    NetMismatch,
    /// A device's W/L is outside the tolerance.
    ParameterMismatch,
    /// A label names several nets or a net carries several labels.
    LabelConflict,
}

impl MismatchKind {
    /// Canonical JSON spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            MismatchKind::MissingDevice => "missing_device",
            MismatchKind::ExtraDevice => "extra_device",
            MismatchKind::NetMismatch => "net_mismatch",
            MismatchKind::ParameterMismatch => "parameter_mismatch",
            MismatchKind::LabelConflict => "label_conflict",
        }
    }
}

/// One diagnosed difference between the extracted and the expected graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    pub kind: MismatchKind,
    pub detail: String,
    /// Compact JSON description of the extracted side, when there is one.
    pub extracted: Option<String>,
    /// Compact JSON description of the expected side, when there is one.
    pub expected: Option<String>,
}

impl Mismatch {
    /// Construct one mismatch.
    pub fn new(
        kind: MismatchKind,
        detail: impl Into<String>,
        extracted: Option<String>,
        expected: Option<String>,
    ) -> Self {
        Mismatch {
            kind,
            detail: detail.into(),
            extracted,
            expected,
        }
    }

    /// One compact JSON object, stable key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"kind\":\"{}\",\"detail\":\"{}\",\"extracted\":{},\"expected\":{}}}",
            self.kind.as_str(),
            escape(&self.detail),
            optional_json(&self.extracted),
            optional_json(&self.expected)
        )
    }
}

/// Complete LVS result for one layout/netlist/deck triple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LvsReport {
    /// Layout library name.
    pub layout: String,
    /// Top circuit name of the compared netlist.
    pub schematic: String,
    /// True when every device and every labelled net matched.
    pub matched: bool,
    /// Number of devices recognised in the layout.
    pub extracted_devices: usize,
    /// Number of devices in the netlist graph.
    pub expected_devices: usize,
    /// Number of extracted devices paired with a netlist device.
    pub matched_devices: usize,
    /// Extracted net name to netlist net name.
    pub net_correspondence: BTreeMap<String, String>,
    /// Extracted device id to netlist instance name.
    pub device_correspondence: BTreeMap<String, String>,
    /// Diagnosed differences, deterministic order.
    pub mismatches: Vec<Mismatch>,
}

impl LvsReport {
    /// Full report JSON, stable key order.
    pub fn to_json(&self) -> String {
        format!(
            "{{\"layout\":\"{}\",\"schematic\":\"{}\",\"matched\":{},\
\"extractedDevices\":{},\"expectedDevices\":{},\"matchedDevices\":{},\
\"netCorrespondence\":{},\"deviceCorrespondence\":{},\"mismatches\":[{}]}}",
            escape(&self.layout),
            escape(&self.schematic),
            self.matched,
            self.extracted_devices,
            self.expected_devices,
            self.matched_devices,
            string_map_json(&self.net_correspondence),
            string_map_json(&self.device_correspondence),
            self.mismatches
                .iter()
                .map(Mismatch::to_json)
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    /// Bounded summary JSON: counts plus the first [`MAX_SUMMARY_MISMATCHES`]
    /// mismatch entries.
    pub fn summary_json(&self) -> String {
        self.summary_json_with(MAX_SUMMARY_MISMATCHES)
    }

    /// Summary JSON with an explicit mismatch cap.
    pub fn summary_json_with(&self, maximum: usize) -> String {
        format!(
            "{{\"layout\":\"{}\",\"schematic\":\"{}\",\"matched\":{},\
\"extractedDevices\":{},\"matchedDevices\":{},\"mismatchCount\":{},\"mismatches\":[{}]}}",
            escape(&self.layout),
            escape(&self.schematic),
            self.matched,
            self.extracted_devices,
            self.matched_devices,
            self.mismatches.len(),
            self.mismatches
                .iter()
                .take(maximum)
                .map(Mismatch::to_json)
                .collect::<Vec<_>>()
                .join(",")
        )
    }
}

/// Maximum mismatch entries in one bounded summary.
pub const MAX_SUMMARY_MISMATCHES: usize = 16;

fn string_map_json(map: &BTreeMap<String, String>) -> String {
    let entries = map
        .iter()
        .map(|(key, value)| format!("\"{}\":\"{}\"", escape(key), escape(value)))
        .collect::<Vec<_>>();
    format!("{{{}}}", entries.join(","))
}

fn optional_json(value: &Option<String>) -> String {
    match value {
        Some(text) => format!("\"{}\"", escape(text)),
        None => "null".to_string(),
    }
}

/// Escapes a value for inclusion inside a JSON string literal.
pub(crate) fn escape(value: &str) -> String {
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
