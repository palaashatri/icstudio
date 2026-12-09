//! UI-only schematic placement annotations (the fallback placement tier).
//!
//! The schematic IR now carries graphical positions, and those take
//! precedence in the scene: IR position first, then this sidecar, then the
//! deterministic default grid. The sidecar keeps user placement in
//! `.icstudio/ui/schematic-placement/<name>.placement.json` beside the
//! workspace layout: UI session state, never authoritative design data.
//! Deleting the file restores the deterministic auto-layout for instances
//! the IR has not placed. It remains the persistence path for ephemeral
//! (unsaved) schematics, which have no store revision to save an IR
//! position against; store-backed schematics persist moves into the IR
//! instead (see `Workbench::move_selected_instance`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{self, JsonValue};

use crate::schematic_scene::Point;

/// Schema version of the placement file.
pub const SCHEMA_VERSION: i64 = 1;
/// Directory under the project root that holds UI session state.
const STATE_DIRECTORY: &str = ".icstudio";
/// Subdirectory of UI state holding schematic placements.
const DIRECTORY: &str = "schematic-placement";
/// Suffix of one schematic's placement file.
const SUFFIX: &str = "placement.json";

/// Path of one schematic's placement file.
pub fn placement_path(root: &Path, name: &str) -> PathBuf {
    root.join(STATE_DIRECTORY)
        .join("ui")
        .join(DIRECTORY)
        .join(format!("{name}.{SUFFIX}"))
}

/// Loads placements of one schematic; a missing file is an empty map.
pub fn load(root: &Path, name: &str) -> Result<BTreeMap<String, Point>, String> {
    match std::fs::read_to_string(placement_path(root, name)) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(format!("cannot read placement of '{name}': {error}")),
    }
}

/// Writes placements atomically (temp file then rename).
pub fn save(root: &Path, name: &str, placements: &BTreeMap<String, Point>) -> Result<(), String> {
    let path = placement_path(root, name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create '{}': {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, to_json(placements))
        .map_err(|error| format!("cannot write '{}': {error}", temporary.display()))?;
    std::fs::rename(&temporary, &path)
        .map_err(|error| format!("cannot replace '{}': {error}", path.display()))
}

/// Deterministic JSON: schema version then positions in name order.
pub fn to_json(placements: &BTreeMap<String, Point>) -> String {
    let positions = placements
        .iter()
        .map(|(name, point)| format!("{}:{{\"x\":{},\"y\":{}}}", quote(name), point.x, point.y))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"schemaVersion\":{SCHEMA_VERSION},\"positions\":{{{positions}}}}}\n")
}

/// Parses a placement file, rejecting unknown schema versions and
/// malformed positions.
pub fn parse(text: &str) -> Result<BTreeMap<String, Point>, String> {
    let value =
        json::parse(text).map_err(|error| format!("invalid placement JSON: {}", error.0))?;
    let schema = value
        .get("schemaVersion")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "placement is missing schemaVersion".to_string())?;
    if schema != SCHEMA_VERSION {
        return Err(format!(
            "unsupported placement schemaVersion {schema} (expected {SCHEMA_VERSION})"
        ));
    }
    let mut placements = BTreeMap::new();
    if let Some(JsonValue::Object(positions)) = value.get("positions") {
        for (name, position) in positions.iter() {
            let coordinate = |key: &str| {
                position
                    .get(key)
                    .and_then(JsonValue::as_f64)
                    .map(|value| value as f32)
                    .ok_or_else(|| format!("position of '{name}' is missing {key}"))
            };
            placements.insert(
                name.to_string(),
                Point::new(coordinate("x")?, coordinate("y")?),
            );
        }
    }
    Ok(placements)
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
    fn json_round_trips_deterministically() {
        let mut placements = BTreeMap::new();
        placements.insert("R2".to_string(), Point::new(300.0, 120.5));
        placements.insert("M1".to_string(), Point::new(24.0, 24.0));
        let text = to_json(&placements);
        assert_eq!(text, to_json(&placements));
        assert_eq!(parse(&text).expect("round-trip"), placements);
        // Positions are written in name order.
        let first = text.find("\"M1\"").expect("M1");
        let second = text.find("\"R2\"").expect("R2");
        assert!(first < second, "{text}");
    }

    #[test]
    fn corrupt_files_are_rejected_with_a_reason() {
        assert!(parse("not json").is_err());
        assert!(parse("{}").is_err());
        let wrong_schema =
            to_json(&BTreeMap::new()).replace("\"schemaVersion\":1", "\"schemaVersion\":2");
        assert!(parse(&wrong_schema).is_err());
        assert!(parse("{\"schemaVersion\":1,\"positions\":{\"M1\":{\"x\":1}}}").is_err());
    }

    #[test]
    fn file_round_trips_and_a_missing_file_is_empty() {
        let root = std::env::temp_dir().join(format!(
            "icstudio-placement-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("create root");
        assert_eq!(load(&root, "amp").expect("missing file"), BTreeMap::new());

        let mut placements = BTreeMap::new();
        placements.insert("M1".to_string(), Point::new(40.0, 16.0));
        save(&root, "amp", &placements).expect("save");
        assert_eq!(load(&root, "amp").expect("load"), placements);

        std::fs::write(placement_path(&root, "amp"), "{ broken").expect("corrupt");
        assert!(load(&root, "amp").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
