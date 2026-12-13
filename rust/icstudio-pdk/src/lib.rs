//! Deterministic technology metadata: units, layer-purpose mappings, and model
//! references, plus structural primitive-device packages ([`DevicePackage`]),
//! display resources ([`DisplayResources`]), and the ICStudio technology-file
//! subset ([`TechnologyInfo`]; not a foundry techfile parser).
//!
//! This crate does not execute PCells, rule decks, or compact models. Rust port
//! of `dev.icstudio.pdk` per ADR-0002, conformance-first against the recorded
//! `oracle/pdk` corpus. No `unsafe`.
//!
//! A [`Layer`] may also carry the optional LEF routing attributes
//! (`preferred_direction` as written, and `width_um`/`spacing_um`/
//! `pitch_um` micrometre minima/first-pitch), each `None` when the source
//! declared no such statement. They enter the canonical type through
//! [`Technology::from_lef_technology`] (from the local
//! `icstudio_project` LEF technology view, which `icstudio-pdk` may
//! import because this crate depends on `icstudio-project`) or directly
//! via [`Layer::with_routing_attributes`]; the technology-file subset
//! conversion does not populate them (its width/spacing rules remain in
//! [`TechnologyInfo`]). Preservation only: no router consumes these
//! canonical fields yet — the router refines its stack by reading a
//! `LefLibrary` directly (opened via `TechnologyStore` in the project
//! crate), and canonical consumption is a later slice. In the version-1
//! [`PdkCodec`] text format, a layer with all four attributes absent
//! serializes as the original five-field row and parses back identically
//! (existing stored files and recorded fixtures are unchanged); a layer
//! carrying any attribute serializes as a nine-field row under the same
//! version-1 header, which older readers reject as malformed.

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
///
/// The four optional routing attributes preserve LEF `DIRECTION`/`WIDTH`/
/// `SPACING`/`PITCH` evidence (see the crate documentation): each is
/// `None` when the source declared no such statement, mirroring the
/// `Option` override pattern of the router's per-layer width/clearance.
/// Distances are micrometres as written in the LEF source, not database
/// units; `pitch_um` is a first `PITCH` value when originating from the
/// bounded LEF subset, which retains no further pitch values.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layer {
    pub name: String,
    pub purpose: String,
    pub gds_layer: u16,
    pub gds_datatype: u16,
    /// Preferred direction token as written in the source (for example
    /// `HORIZONTAL`); `None` when undeclared. Kept as a string so tokens
    /// other than horizontal/vertical (such as `ANY`) are preserved
    /// exactly instead of being collapsed with "absent".
    pub preferred_direction: Option<String>,
    /// Minimum width in micrometres; `None` when undeclared.
    pub width_um: Option<f64>,
    /// Minimum spacing in micrometres; `None` when undeclared.
    pub spacing_um: Option<f64>,
    /// Pitch in micrometres; `None` when undeclared.
    pub pitch_um: Option<f64>,
}

impl Layer {
    /// A layer with no routing attributes (all four optional fields
    /// `None`). Existing call sites keep this exact signature.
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
            preferred_direction: None,
            width_um: None,
            spacing_um: None,
            pitch_um: None,
        }
    }

    /// Attach optional LEF routing attributes to this layer (builder
    /// style on [`Layer::new`]). Invalid combinations
    /// (empty/control-character direction, or a negative/non-finite
    /// distance) are rejected by [`Technology::add_layer`],
    /// [`Technology::validate`], and serialization.
    pub fn with_routing_attributes(
        mut self,
        preferred_direction: Option<String>,
        width_um: Option<f64>,
        spacing_um: Option<f64>,
        pitch_um: Option<f64>,
    ) -> Self {
        self.preferred_direction = preferred_direction;
        self.width_um = width_um;
        self.spacing_um = spacing_um;
        self.pitch_um = pitch_um;
        self
    }

    /// True when any routing attribute is present (the layer needs the
    /// extended nine-field codec row).
    pub fn has_routing_attributes(&self) -> bool {
        self.preferred_direction.is_some()
            || self.width_um.is_some()
            || self.spacing_um.is_some()
            || self.pitch_um.is_some()
    }
}

// Manual `Eq`: the micrometre fields are `f64`, so `Eq` cannot be
// derived, but dropping it would break the `Eq` derives of every
// container type embedding a `Technology`. Every admission path into a
// `Technology` (codec, `add_layer`/`validate`, LEF conversion) rejects
// non-finite distances, so equality over admitted layers is reflexive.
impl Eq for Layer {}

/// Validate a layer's optional routing attributes: a present direction
/// must be a non-empty token without control characters, and a present
/// distance must be finite and non-negative (micrometre semantics of the
/// LEF source; the LEF parser already enforces this for parsed files).
fn validate_routing_attributes(layer: &Layer) -> Result<(), PdkError> {
    if let Some(direction) = &layer.preferred_direction
        && (direction.is_empty() || direction.chars().any(char::is_control))
    {
        return Err(invalid(format!(
            "layer '{}:{}' preferred_direction must be a non-empty token without control characters",
            layer.name, layer.purpose
        )));
    }
    for (kind, value) in [
        ("width_um", layer.width_um),
        ("spacing_um", layer.spacing_um),
        ("pitch_um", layer.pitch_um),
    ] {
        if let Some(value) = value
            && (!value.is_finite() || value < 0.0)
        {
            return Err(invalid(format!(
                "layer '{}:{}' {kind} must be a finite, non-negative micrometre value",
                layer.name, layer.purpose
            )));
        }
    }
    Ok(())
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
        validate_routing_attributes(&layer)?;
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
            validate_routing_attributes(layer)?;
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

    /// Build the canonical technology from the local LEF technology view
    /// (`icstudio_project::lefdef::Technology`, produced by
    /// `LefLibrary::to_technology` in the project crate).
    ///
    /// This is the bridge across the dependency direction: the project
    /// crate cannot import this crate (this crate depends on it), so the
    /// LEF conversion lands in the local mirror type first and this
    /// bridge copies it here. Layers are copied verbatim (name, purpose,
    /// GDS pair, and the four optional routing attributes), except that
    /// any `MASTERSLICE` layer in a hand-built view is skipped, matching
    /// the LEF numbering convention. A non-positive or out-of-range
    /// `dbu_per_micron`, an invalid identifier, invalid routing
    /// attributes, or a duplicate layer-purpose/GDS mapping is an error.
    /// Preservation only: the router does not consume the copied routing
    /// attributes from this canonical type (see the crate documentation).
    pub fn from_lef_technology(
        lef_technology: &icstudio_project::lefdef::Technology,
    ) -> Result<Self, PdkError> {
        let dbu_per_micron = u64::try_from(lef_technology.dbu_per_micron)
            .map_err(|_| invalid("dbu_per_micron must be greater than zero"))?;
        let mut technology = Technology::create(lef_technology.name.clone(), dbu_per_micron)?;
        for layer in &lef_technology.layers {
            if layer.layer_type == icstudio_project::lefdef::LefLayerType::Masterslice {
                continue;
            }
            technology.add_layer(
                Layer::new(
                    layer.name.clone(),
                    layer.purpose.clone(),
                    layer.gds_layer,
                    layer.gds_datatype,
                )
                .with_routing_attributes(
                    layer.preferred_direction.clone(),
                    layer.width_um,
                    layer.spacing_um,
                    layer.pitch_um,
                ),
            )?;
        }
        technology.validate()?;
        Ok(technology)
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
///
/// Layer rows carry routing attributes only when present: five fields
/// when all four are absent (the original, fixture-compatible form) and
/// nine when any is present (see the crate documentation). Both forms
/// parse under the same version-1 header.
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
            if layer.has_routing_attributes() {
                // Extended row (nine fields): the original five, then
                // preferred_direction, width_um, spacing_um, pitch_um.
                // An empty field means `None`. Layers without any routing
                // attribute keep the original five-field row above, so
                // pre-existing version-1 files serialize byte-identically.
                output.push_str(&format!(
                    "layer\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    escape_field(&layer.name),
                    escape_field(&layer.purpose),
                    layer.gds_layer,
                    layer.gds_datatype,
                    layer
                        .preferred_direction
                        .as_deref()
                        .map_or_else(String::new, escape_field),
                    format_optional_um(layer.width_um),
                    format_optional_um(layer.spacing_um),
                    format_optional_um(layer.pitch_um),
                ));
            } else {
                output.push_str(&format!(
                    "layer\t{}\t{}\t{}\t{}\n",
                    escape_field(&layer.name),
                    escape_field(&layer.purpose),
                    layer.gds_layer,
                    layer.gds_datatype
                ));
            }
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
                    // Five fields: original row, routing attributes absent
                    // (`None`). Nine fields: extended row with empty
                    // fields for absent attributes.
                    let layer = match fields.len() {
                        5 => Layer::new(
                            unescape_field(fields[1])?,
                            unescape_field(fields[2])?,
                            parse_gds(fields[3], "GDS layer", index)?,
                            parse_gds(fields[4], "GDS datatype", index)?,
                        ),
                        9 => Layer::new(
                            unescape_field(fields[1])?,
                            unescape_field(fields[2])?,
                            parse_gds(fields[3], "GDS layer", index)?,
                            parse_gds(fields[4], "GDS datatype", index)?,
                        )
                        .with_routing_attributes(
                            if fields[5].is_empty() {
                                None
                            } else {
                                Some(unescape_field(fields[5])?)
                            },
                            parse_optional_um(fields[6], "width_um", index)?,
                            parse_optional_um(fields[7], "spacing_um", index)?,
                            parse_optional_um(fields[8], "pitch_um", index)?,
                        ),
                        _ => return Err(invalid_record(index, line)),
                    };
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

/// Format an optional micrometre distance for the extended layer row:
/// empty for `None`, otherwise Rust `Debug` formatting for `f64` (the
/// shortest representation that round-trips to the identical value, the
/// same choice the LEF writer makes).
fn format_optional_um(value: Option<f64>) -> String {
    value.map_or_else(String::new, |value| format!("{value:?}"))
}

/// Parse an optional micrometre distance field (empty means `None`).
/// Negative and non-finite values (including `inf`/`NaN` spellings that
/// `f64` parsing accepts) are rejected with the line number.
fn parse_optional_um(
    value: &str,
    kind: &str,
    zero_based_index: usize,
) -> Result<Option<f64>, PdkError> {
    if value.is_empty() {
        return Ok(None);
    }
    match value.parse::<f64>() {
        Ok(parsed) if parsed.is_finite() && parsed >= 0.0 => Ok(Some(parsed)),
        _ => Err(invalid(format!(
            "invalid {kind} '{value}' at line {}: expected a finite, non-negative micrometre value",
            zero_based_index + 1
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
    fn routing_attributes_round_trip_and_old_rows_default_to_none() {
        let mut technology = Technology::create("open_demo", 1000).unwrap();
        technology
            .add_layer(
                Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                    Some("HORIZONTAL".to_string()),
                    Some(0.20),
                    Some(0.20),
                    Some(0.40),
                ),
            )
            .unwrap();
        // A layer without attributes keeps the original five-field row.
        technology
            .add_layer(Layer::new("metal1", "pin", 1, 16))
            .unwrap();
        let text = PdkCodec::serialize(&technology).unwrap();
        assert!(
            text.contains("layer\tmetal1\tdrawing\t1\t0\tHORIZONTAL\t0.2\t0.2\t0.4\n"),
            "{text}"
        );
        assert!(text.contains("layer\tmetal1\tpin\t1\t16\n"), "{text}");

        let decoded = PdkCodec::deserialize(&text).unwrap();
        let metal = decoded.layer("metal1", "drawing").unwrap();
        assert_eq!(metal.preferred_direction.as_deref(), Some("HORIZONTAL"));
        assert_eq!(metal.width_um, Some(0.20));
        assert_eq!(metal.spacing_um, Some(0.20));
        assert_eq!(metal.pitch_um, Some(0.40));
        assert!(
            !decoded
                .layer("metal1", "pin")
                .unwrap()
                .has_routing_attributes()
        );
        assert_eq!(PdkCodec::serialize(&decoded).unwrap(), text);

        // Pre-existing five-field files parse unchanged with `None`s and
        // re-serialize byte-identically (recorded fixtures depend on it).
        let old_text = "ICSTUDIO_PDK\t1\n\
                        technology\topen_demo\t1000\n\
                        layer\tmetal1\tdrawing\t68\t20\n";
        let old = PdkCodec::deserialize(old_text).unwrap();
        let layer = old.layer("metal1", "drawing").unwrap();
        assert_eq!(layer.preferred_direction, None);
        assert_eq!(layer.width_um, None);
        assert_eq!(layer.spacing_um, None);
        assert_eq!(layer.pitch_um, None);
        assert_eq!(PdkCodec::serialize(&old).unwrap(), old_text);

        // Direction-only layer (token preserved verbatim, other fields
        // absent): trailing empty fields survive the round trip.
        let mut direction_only = Technology::create("demo", 1000).unwrap();
        direction_only
            .add_layer(
                Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                    Some("ANY".to_string()),
                    None,
                    None,
                    None,
                ),
            )
            .unwrap();
        let decoded =
            PdkCodec::deserialize(&PdkCodec::serialize(&direction_only).unwrap()).unwrap();
        let layer = decoded.layer("metal1", "drawing").unwrap();
        assert_eq!(layer.preferred_direction.as_deref(), Some("ANY"));
        assert_eq!(layer.width_um, None);
        assert_eq!(layer.spacing_um, None);
        assert_eq!(layer.pitch_um, None);
    }

    #[test]
    fn invalid_routing_attributes_are_rejected() {
        let mut technology = Technology::create("demo", 1000).unwrap();
        let error = technology
            .add_layer(
                Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                    None,
                    Some(-0.20),
                    None,
                    None,
                ),
            )
            .unwrap_err();
        assert!(error.0.contains("width_um"), "{}", error.0);

        let mut layer = Layer::new("metal1", "drawing", 1, 0);
        layer.spacing_um = Some(f64::NAN);
        let error = technology.add_layer(layer).unwrap_err();
        assert!(error.0.contains("spacing_um"), "{}", error.0);

        let mut layer = Layer::new("metal1", "drawing", 1, 0);
        layer.preferred_direction = Some(String::new());
        assert!(technology.add_layer(layer).is_err());

        // Malformed extended rows are rejected with the line number.
        let bad = "ICSTUDIO_PDK\t1\n\
                   technology\tdemo\t1000\n\
                   layer\tmetal1\tdrawing\t1\t0\t\t-0.2\t\t\n";
        let error = PdkCodec::deserialize(bad).unwrap_err();
        assert!(error.0.contains("width_um"), "{}", error.0);
        assert!(error.0.contains("line 3"), "{}", error.0);

        let bad = "ICSTUDIO_PDK\t1\ntechnology\tdemo\t1000\nlayer\tmetal1\tdrawing\t1\t0\tHORIZONTAL\t0.2\n";
        assert!(PdkCodec::deserialize(bad).is_err());
    }

    #[test]
    fn from_lef_technology_preserves_routing_attributes_in_canonical_type() {
        let lef = icstudio_project::parse_lef(
            "LAYER metal1\n  TYPE ROUTING ;\n  DIRECTION HORIZONTAL ;\n  WIDTH 0.20 ;\n  SPACING 0.20 ;\n  PITCH 0.40 ;\nEND metal1\n\
             LAYER via1\n  TYPE CUT ;\n  WIDTH 0.20 ;\nEND via1\n\
             LAYER OVERLAP\n  TYPE MASTERSLICE ;\nEND OVERLAP\n",
        )
        .unwrap();
        let technology = Technology::from_lef_technology(&lef.to_technology("demo")).unwrap();

        let metal1 = technology.layer("metal1", "drawing").unwrap();
        assert_eq!(metal1.preferred_direction.as_deref(), Some("HORIZONTAL"));
        assert_eq!(metal1.width_um, Some(0.20));
        assert_eq!(metal1.spacing_um, Some(0.20));
        assert_eq!(metal1.pitch_um, Some(0.40));

        // CUT layer: WIDTH preserved, undeclared statements stay `None`.
        let via1 = technology.layer("via1", "cut").unwrap();
        assert_eq!(via1.preferred_direction, None);
        assert_eq!(via1.width_um, Some(0.20));
        assert_eq!(via1.spacing_um, None);
        assert_eq!(via1.pitch_um, None);

        // Survives the canonical codec unchanged.
        let text = PdkCodec::serialize(&technology).unwrap();
        assert_eq!(PdkCodec::deserialize(&text).unwrap(), technology);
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
