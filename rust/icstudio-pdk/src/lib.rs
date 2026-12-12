//! Deterministic technology metadata: units, layer-purpose mappings, and model
//! references, plus structural primitive-device packages ([`DevicePackage`]),
//! display resources ([`DisplayResources`]), and the ICStudio technology-file
//! subset ([`TechnologyInfo`]; not a foundry techfile parser).
//!
//! This crate does not execute PCells, rule decks, or compact models. Rust port
//! of `dev.icstudio.pdk` per ADR-0002, conformance-first against the recorded
//! `oracle/pdk` corpus. No `unsafe`.

use std::collections::{BTreeMap, BTreeSet};

mod device;
pub mod display;
mod pack;
mod parameter;
pub mod qualification;
pub mod technology_file;

pub use device::{
    DevicePackage, PrimitiveDevice, PrimitiveDeviceKind, PrimitiveTerminal, TerminalDirection,
    default_direction,
};
pub use display::{
    DISPLAY_PRIORITY_MAX, DISPLAY_PRIORITY_MIN, DISPLAY_STIPPLES, DisplayCodec, DisplayLayer,
    DisplayResources, DisplayResourcesCodec,
};
pub use pack::{PdkPack, PdkPackRegistry};
pub use parameter::{ParameterDef, ParameterType};
pub use technology_file::{TechLayer, TechnologyConversion, TechnologyInfo, parse_technology_info};

/// Schema version of the PDK metadata format.
pub const SCHEMA_VERSION: u32 = 1;

const MAX_DBU_PER_MICRON: u64 = 0xFFFF_FFFF;

/// PDK metadata error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdkError(pub String);

impl std::fmt::Display for PdkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PdkError {}

pub(crate) fn invalid(message: impl Into<String>) -> PdkError {
    PdkError(message.into())
}

/// A layer-purpose pair bound to one GDSII layer and datatype.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub name: String,
    pub purpose: String,
    pub gds_layer: u16,
    pub gds_datatype: u16,
}

impl Layer {
    pub fn new(
        name: impl Into<String>,
        purpose: impl Into<String>,
        gds_layer: u16,
        gds_datatype: u16,
    ) -> Self {
        Layer {
            name: name.into(),
            purpose: purpose.into(),
            gds_layer,
            gds_datatype,
        }
    }
}

/// A named model reference; the path is relative and cannot escape the technology directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReference {
    pub name: String,
    pub kind: String,
    pub relative_path: String,
}

impl ModelReference {
    pub fn new(
        name: impl Into<String>,
        kind: impl Into<String>,
        relative_path: impl Into<String>,
    ) -> Self {
        ModelReference {
            name: name.into(),
            kind: kind.into(),
            relative_path: relative_path.into(),
        }
    }
}

/// Deterministic technology metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Technology {
    name: String,
    dbu_per_micron: u64,
    layers: BTreeMap<String, Layer>,
    models: BTreeMap<String, ModelReference>,
}

impl Technology {
    pub fn create(name: impl Into<String>, dbu_per_micron: u64) -> Result<Self, PdkError> {
        let name = name.into();
        validate_identifier("technology", &name)?;
        if dbu_per_micron == 0 || dbu_per_micron > MAX_DBU_PER_MICRON {
            return Err(invalid("dbu_per_micron must be greater than zero"));
        }
        Ok(Technology {
            name,
            dbu_per_micron,
            layers: BTreeMap::new(),
            models: BTreeMap::new(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn dbu_per_micron(&self) -> u64 {
        self.dbu_per_micron
    }

    pub fn layers(&self) -> &BTreeMap<String, Layer> {
        &self.layers
    }

    pub fn models(&self) -> &BTreeMap<String, ModelReference> {
        &self.models
    }

    pub fn add_layer(&mut self, layer: Layer) -> Result<(), PdkError> {
        validate_identifier("layer", &layer.name)?;
        validate_identifier("purpose", &layer.purpose)?;
        let key = layer_key(&layer.name, &layer.purpose);
        if self.layers.contains_key(&key) {
            return Err(invalid(format!(
                "layer-purpose '{}:{}' already exists",
                layer.name, layer.purpose
            )));
        }
        for existing in self.layers.values() {
            if existing.gds_layer == layer.gds_layer && existing.gds_datatype == layer.gds_datatype
            {
                return Err(invalid(format!(
                    "GDS mapping {}/{} is already assigned",
                    layer.gds_layer, layer.gds_datatype
                )));
            }
        }
        self.layers.insert(key, layer);
        Ok(())
    }

    pub fn add_model(&mut self, model: ModelReference) -> Result<(), PdkError> {
        validate_identifier("model", &model.name)?;
        validate_identifier("model kind", &model.kind)?;
        validate_relative_path(&model.relative_path)?;
        if self.models.contains_key(&model.name) {
            return Err(invalid("model name already exists"));
        }
        self.models.insert(model.name.clone(), model);
        Ok(())
    }

    pub fn layer(&self, layer_name: &str, purpose: &str) -> Option<&Layer> {
        self.layers.get(&layer_key(layer_name, purpose))
    }

    /// Re-validates every invariant, including map-key consistency and GDS uniqueness.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_identifier("technology", &self.name)?;
        let mut mappings = BTreeSet::new();
        for (key, layer) in &self.layers {
            validate_identifier("layer", &layer.name)?;
            validate_identifier("purpose", &layer.purpose)?;
            if *key != layer_key(&layer.name, &layer.purpose) {
                return Err(invalid(format!("layer map key '{key}' is inconsistent")));
            }
            if !mappings.insert(format!("{}/{}", layer.gds_layer, layer.gds_datatype)) {
                return Err(invalid(format!(
                    "duplicate GDS mapping {}/{}",
                    layer.gds_layer, layer.gds_datatype
                )));
            }
        }
        for (key, model) in &self.models {
            if *key != model.name {
                return Err(invalid(format!("model map key '{key}' is inconsistent")));
            }
            validate_identifier("model", &model.name)?;
            validate_identifier("model kind", &model.kind)?;
            validate_relative_path(&model.relative_path)?;
        }
        Ok(())
    }
}

pub(crate) fn layer_key(layer_name: &str, purpose: &str) -> String {
    format!("{layer_name}\u{1f}{purpose}")
}

pub(crate) fn validate_identifier(kind: &str, value: &str) -> Result<(), PdkError> {
    if value.is_empty() || value.chars().any(char::is_control) || value.len() > 128 {
        return Err(invalid(format!(
            "{kind} must be 1 to 128 printable characters"
        )));
    }
    Ok(())
}

pub(crate) fn validate_relative_path(path: &str) -> Result<(), PdkError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.split(['/', '\\']).any(|component| component == "..")
        || path.chars().any(char::is_control)
    {
        return Err(invalid(format!(
            "model path '{path}' is not a safe relative path"
        )));
    }
    Ok(())
}

/// Deterministic line-oriented codec for PDK metadata version 1.
pub struct PdkCodec;

impl PdkCodec {
    const MAGIC: &'static str = "ICSTUDIO_PDK";

    pub fn serialize(technology: &Technology) -> Result<String, PdkError> {
        technology.validate()?;
        let mut output = String::new();
        output.push_str(Self::MAGIC);
        output.push('\t');
        output.push_str(&SCHEMA_VERSION.to_string());
        output.push('\n');
        output.push_str(&format!(
            "technology\t{}\t{}\n",
            escape_field(technology.name()),
            technology.dbu_per_micron()
        ));
        for layer in technology.layers().values() {
            output.push_str(&format!(
                "layer\t{}\t{}\t{}\t{}\n",
                escape_field(&layer.name),
                escape_field(&layer.purpose),
                layer.gds_layer,
                layer.gds_datatype
            ));
        }
        for model in technology.models().values() {
            output.push_str(&format!(
                "model\t{}\t{}\t{}\n",
                escape_field(&model.name),
                escape_field(&model.kind),
                escape_field(&model.relative_path)
            ));
        }
        Ok(output)
    }

    pub fn deserialize(input: &str) -> Result<Technology, PdkError> {
        let lines: Vec<&str> = input.lines().collect();
        let Some(header) = lines.first() else {
            return Err(invalid("PDK metadata is empty"));
        };
        if *header != format!("{}\t{}", Self::MAGIC, SCHEMA_VERSION) {
            return Err(invalid(format!("unsupported PDK header '{header}'")));
        }
        if lines.len() < 2 {
            return Err(invalid("technology record is missing"));
        }
        let technology_fields: Vec<&str> = lines[1].split('\t').collect();
        if technology_fields.len() != 3 || technology_fields[0] != "technology" {
            return Err(invalid("invalid technology record"));
        }
        let name = unescape_field(technology_fields[1])?;
        let dbu = parse_unsigned(technology_fields[2], "dbu_per_micron")?;
        let mut technology = Technology::create(name, dbu)?;

        for (index, line) in lines.iter().enumerate().skip(2) {
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            match fields[0] {
                "layer" => {
                    if fields.len() != 5 {
                        return Err(invalid_record(index, line));
                    }
                    let layer = Layer::new(
                        unescape_field(fields[1])?,
                        unescape_field(fields[2])?,
                        parse_gds(fields[3], "GDS layer", index)?,
                        parse_gds(fields[4], "GDS datatype", index)?,
                    );
                    technology.add_layer(layer)?;
                }
                "model" => {
                    if fields.len() != 4 {
                        return Err(invalid_record(index, line));
                    }
                    let model = ModelReference::new(
                        unescape_field(fields[1])?,
                        unescape_field(fields[2])?,
                        unescape_field(fields[3])?,
                    );
                    technology.add_model(model)?;
                }
                _ => return Err(invalid_record(index, line)),
            }
        }
        technology.validate()?;
        Ok(technology)
    }
}

fn invalid_record(zero_based_index: usize, line: &str) -> PdkError {
    invalid(format!(
        "invalid PDK record at line {}: '{line}'",
        zero_based_index + 1
    ))
}

fn parse_unsigned(value: &str, kind: &str) -> Result<u64, PdkError> {
    match value.parse::<u64>() {
        Ok(parsed) if parsed <= MAX_DBU_PER_MICRON => Ok(parsed),
        Ok(_) => Err(invalid(format!(
            "invalid {kind} '{value}': value out of range"
        ))),
        Err(_) => Err(invalid(format!(
            "invalid {kind} '{value}': For input string: \"{value}\""
        ))),
    }
}

fn parse_gds(value: &str, kind: &str, zero_based_index: usize) -> Result<u16, PdkError> {
    match value.parse::<u32>() {
        Ok(parsed) if parsed <= 0xFFFF => Ok(parsed as u16),
        Ok(_) => Err(invalid(format!(
            "invalid {kind} '{value}' at line {}: value out of range",
            zero_based_index + 1
        ))),
        Err(_) => Err(invalid(format!(
            "invalid {kind} '{value}' at line {}: For input string: \"{value}\"",
            zero_based_index + 1
        ))),
    }
}

pub(crate) fn escape_field(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            other => output.push(other),
        }
    }
    output
}

pub(crate) fn unescape_field(value: &str) -> Result<String, PdkError> {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match chars.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some(other) => {
                return Err(invalid(format!("unsupported field escape '\\{other}'")));
            }
            None => return Err(invalid("unterminated field escape")),
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_round_trip_preserves_layer_purposes() {
        let mut technology = Technology::create("open_demo", 1000).unwrap();
        technology
            .add_layer(Layer::new("metal1", "drawing", 68, 20))
            .unwrap();
        technology
            .add_layer(Layer::new("metal1", "pin", 68, 16))
            .unwrap();
        let first = PdkCodec::serialize(&technology).unwrap();
        assert_eq!(
            first,
            PdkCodec::serialize(&PdkCodec::deserialize(&first).unwrap()).unwrap()
        );
        assert_eq!(
            PdkCodec::deserialize(&first)
                .unwrap()
                .layer("metal1", "pin")
                .unwrap()
                .gds_datatype,
            16
        );
    }

    #[test]
    fn duplicate_gds_mapping_is_rejected() {
        let mut technology = Technology::create("demo", 1000).unwrap();
        technology
            .add_layer(Layer::new("metal1", "drawing", 68, 20))
            .unwrap();
        let error = technology
            .add_layer(Layer::new("duplicate", "drawing", 68, 20))
            .unwrap_err();
        assert_eq!(error.0, "GDS mapping 68/20 is already assigned");
    }

    #[test]
    fn unsafe_model_paths_are_rejected() {
        let mut technology = Technology::create("demo", 1000).unwrap();
        assert!(
            technology
                .add_model(ModelReference::new("bad", "spice", "../secret"))
                .is_err()
        );
    }
}
