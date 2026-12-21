//! Deterministic LVS report model and JSON rendering.

use std::collections::BTreeMap;

use icstudio_platform::json::{JsonValue, parse};

use crate::LvsError;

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

    /// Inverse of [`Mismatch::to_json`].
    ///
    /// Every field is required; unknown fields are ignored so newer writers can
    /// add data without breaking older readers.
    pub fn from_json(value: &JsonValue) -> Result<Self, LvsError> {
        let kind = parse_kind(string_field(value, "kind", "LVS mismatch")?)?;
        let detail = string_field(value, "detail", "LVS mismatch")?.to_string();
        let extracted = optional_string_field(value, "extracted")?;
        let expected = optional_string_field(value, "expected")?;
        Ok(Mismatch {
            kind,
            detail,
            extracted,
            expected,
        })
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

    /// Parses the canonical JSON written by [`LvsReport::to_json`].
    ///
    /// This is the public reader for persisted reports
    /// (`<project>/.icstudio/lvs/<runId>/report.json`). Mismatches and
    /// correspondence maps keep their parsed values; unknown fields are
    /// ignored so newer writers can add data without breaking older readers.
    pub fn from_json(text: &str) -> Result<Self, LvsError> {
        let value = parse(text)
            .map_err(|error| LvsError(format!("invalid LVS report JSON: {}", error.0)))?;
        if !matches!(value, JsonValue::Object(_)) {
            return Err(LvsError("LVS report JSON must be an object".to_string()));
        }
        let mismatches = value
            .get("mismatches")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| LvsError("LVS report is missing 'mismatches'".to_string()))?
            .iter()
            .enumerate()
            .map(|(index, mismatch)| {
                Mismatch::from_json(mismatch)
                    .map_err(|error| LvsError(format!("mismatch {index}: {}", error.0)))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(LvsReport {
            layout: string_field(&value, "layout", "LVS report")?.to_string(),
            schematic: string_field(&value, "schematic", "LVS report")?.to_string(),
            matched: bool_field(&value, "matched")?,
            extracted_devices: count_field(&value, "extractedDevices")?,
            expected_devices: count_field(&value, "expectedDevices")?,
            matched_devices: count_field(&value, "matchedDevices")?,
            net_correspondence: string_map_field(&value, "netCorrespondence")?,
            device_correspondence: string_map_field(&value, "deviceCorrespondence")?,
            mismatches,
        })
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

fn string_field<'a>(value: &'a JsonValue, key: &str, context: &str) -> Result<&'a str, LvsError> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| LvsError(format!("{context} is missing string field '{key}'")))
}

fn bool_field(value: &JsonValue, key: &str) -> Result<bool, LvsError> {
    match value.get(key) {
        Some(JsonValue::Bool(flag)) => Ok(*flag),
        _ => Err(LvsError(format!(
            "LVS report is missing boolean field '{key}'"
        ))),
    }
}

fn count_field(value: &JsonValue, key: &str) -> Result<usize, LvsError> {
    let count = value
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| LvsError(format!("LVS report is missing integer field '{key}'")))?;
    usize::try_from(count)
        .map_err(|_| LvsError(format!("LVS report field '{key}' is negative: {count}")))
}

fn string_map_field(value: &JsonValue, key: &str) -> Result<BTreeMap<String, String>, LvsError> {
    let JsonValue::Object(object) = value
        .get(key)
        .ok_or_else(|| LvsError(format!("LVS report is missing object field '{key}'")))?
    else {
        return Err(LvsError(format!(
            "LVS report field '{key}' must be an object"
        )));
    };
    let mut map = BTreeMap::new();
    for (entry_key, entry_value) in object.iter() {
        let Some(text) = entry_value.as_str() else {
            return Err(LvsError(format!(
                "LVS report map '{key}' entry '{entry_key}' must be a string"
            )));
        };
        map.insert(entry_key.to_string(), text.to_string());
    }
    Ok(map)
}

fn optional_string_field(value: &JsonValue, key: &str) -> Result<Option<String>, LvsError> {
    match value.get(key) {
        Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(LvsError(format!(
            "LVS mismatch field '{key}' must be string or null"
        ))),
        None => Err(LvsError(format!("LVS mismatch is missing field '{key}'"))),
    }
}

fn parse_kind(text: &str) -> Result<MismatchKind, LvsError> {
    match text {
        "missing_device" => Ok(MismatchKind::MissingDevice),
        "extra_device" => Ok(MismatchKind::ExtraDevice),
        "net_mismatch" => Ok(MismatchKind::NetMismatch),
        "parameter_mismatch" => Ok(MismatchKind::ParameterMismatch),
        "label_conflict" => Ok(MismatchKind::LabelConflict),
        other => Err(LvsError(format!("unknown LVS mismatch kind '{other}'"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lvs_report_json_round_trip_preserves_all_fields() {
        let report = LvsReport {
            layout: "inv\"top\\lib".to_string(),
            schematic: "INV\tCELL".to_string(),
            matched: false,
            extracted_devices: 3,
            expected_devices: 2,
            matched_devices: 1,
            net_correspondence: BTreeMap::from([
                ("N$0".to_string(), "out".to_string()),
                ("vdd".to_string(), "VDD".to_string()),
            ]),
            device_correspondence: BTreeMap::from([("M0".to_string(), "XM1".to_string())]),
            mismatches: vec![
                Mismatch::new(
                    MismatchKind::MissingDevice,
                    "missing device \"XM2\"",
                    None,
                    Some("{\"id\":\"XM2\"}".to_string()),
                ),
                Mismatch::new(
                    MismatchKind::ExtraDevice,
                    "extra line\nnext",
                    Some("{\"id\":\"M2\"}".to_string()),
                    None,
                ),
                Mismatch::new(MismatchKind::NetMismatch, "net A != B", None, None),
                Mismatch::new(
                    MismatchKind::ParameterMismatch,
                    "width 100 != 200",
                    Some("{\"w\":100}".to_string()),
                    Some("{\"w\":200}".to_string()),
                ),
                Mismatch::new(
                    MismatchKind::LabelConflict,
                    "shorted labels\u{001f}",
                    Some("{\"net\":\"N$1\"}".to_string()),
                    Some("{\"labels\":[\"A\",\"B\"]}".to_string()),
                ),
            ],
        };
        let json = report.to_json();
        let decoded = LvsReport::from_json(&json).expect("valid LVS report round-trips");
        assert_eq!(decoded, report);
        assert_eq!(decoded.to_json(), json);
    }

    #[test]
    fn lvs_report_from_json_ignores_unknown_fields() {
        let json = r#"{
            "layout": "inv",
            "schematic": "inv",
            "matched": true,
            "extractedDevices": 2,
            "expectedDevices": 2,
            "matchedDevices": 2,
            "netCorrespondence": {"in": "IN"},
            "deviceCorrespondence": {"M0": "M0"},
            "mismatches": [{
                "kind": "net_mismatch",
                "detail": "ok",
                "extracted": null,
                "expected": "IN",
                "extraItemField": 42
            }],
            "futureVersion": 2
        }"#;
        let parsed = LvsReport::from_json(json).expect("unknown fields ignored");
        assert!(parsed.matched);
        assert_eq!(parsed.mismatches.len(), 1);
        assert_eq!(parsed.mismatches[0].extracted, None);
        assert_eq!(parsed.mismatches[0].expected.as_deref(), Some("IN"));
    }

    #[test]
    fn lvs_report_from_json_rejects_malformed_and_invalid_inputs() {
        assert!(LvsReport::from_json("{not json").is_err());
        assert!(LvsReport::from_json("[]").is_err());

        let missing_matched = r#"{"layout":"a","schematic":"b","extractedDevices":0,"expectedDevices":0,"matchedDevices":0,"netCorrespondence":{},"deviceCorrespondence":{},"mismatches":[]}"#;
        let err = LvsReport::from_json(missing_matched).unwrap_err();
        assert!(err.0.contains("matched"), "{err}");

        let negative_count = r#"{"layout":"a","schematic":"b","matched":true,"extractedDevices":-1,"expectedDevices":0,"matchedDevices":0,"netCorrespondence":{},"deviceCorrespondence":{},"mismatches":[]}"#;
        let err = LvsReport::from_json(negative_count).unwrap_err();
        assert!(err.0.contains("negative"), "{err}");

        let bad_map = r#"{"layout":"a","schematic":"b","matched":true,"extractedDevices":0,"expectedDevices":0,"matchedDevices":0,"netCorrespondence":{"n":123},"deviceCorrespondence":{},"mismatches":[]}"#;
        let err = LvsReport::from_json(bad_map).unwrap_err();
        assert!(err.0.contains("netCorrespondence"), "{err}");

        let bad_kind = r#"{"layout":"a","schematic":"b","matched":false,"extractedDevices":0,"expectedDevices":0,"matchedDevices":0,"netCorrespondence":{},"deviceCorrespondence":{},"mismatches":[{"kind":"unknown","detail":"d","extracted":null,"expected":null}]}"#;
        let err = LvsReport::from_json(bad_kind).unwrap_err();
        assert!(err.0.contains("mismatch 0"), "{err}");

        let bad_optional = r#"{"layout":"a","schematic":"b","matched":false,"extractedDevices":0,"expectedDevices":0,"matchedDevices":0,"netCorrespondence":{},"deviceCorrespondence":{},"mismatches":[{"kind":"net_mismatch","detail":"d","extracted":12,"expected":null}]}"#;
        let err = LvsReport::from_json(bad_optional).unwrap_err();
        assert!(err.0.contains("extracted"), "{err}");
    }
}
