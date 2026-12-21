//! Display resources: how each layer-purpose pair is drawn.
//!
//! A [`DisplayResources`] set binds GDS layer/datatype numbers to a display
//! name, an RGB colour, a stipple (fill pattern) name, an outline flag, and a
//! draw priority. The on-disk form is the deterministic `ICSTUDIO_DISPLAY`
//! text codec described below; there is no other persisted state.
//!
//! # Text format version 1
//!
//! ```text
//! ICSTUDIO_DISPLAY<TAB>1
//! layer<TAB>LAYER<TAB>DATATYPE<TAB>NAME<TAB>R<TAB>G<TAB>B<TAB>STIPPLE<TAB>OUTLINE<TAB>PRIORITY
//! ```
//!
//! - The header line 1 is exactly `ICSTUDIO_DISPLAY` + TAB + `1`.
//! - Every later non-empty line is a `layer` record with exactly 10 TAB
//!   fields. `NAME` and `STIPPLE` are escaped like [`crate::PdkCodec`] fields
//!   (`\\`, `\t`, `\n`, `\r`).
//! - `LAYER` / `DATATYPE`: decimal integers in `0..=65535` (the GDSII range),
//!   carried as `i32` in [`DisplayLayer`] so callers can hold them alongside
//!   signed geometry coordinates.
//! - `R` / `G` / `B`: decimal integers in `0..=255`.
//! - `STIPPLE`: one of [`DISPLAY_STIPPLES`].
//! - `OUTLINE`: the writer emits `true` / `false`; the reader also accepts
//!   `1` / `0`.
//! - `PRIORITY`: decimal integer in
//!   [`DISPLAY_PRIORITY_MIN`]..=[`DISPLAY_PRIORITY_MAX`]. Lower priorities
//!   are drawn first.
//!
//! The writer emits records sorted by `(LAYER, DATATYPE)`; the reader accepts
//! records in any order but rejects duplicates. All validation failures on
//! read carry the 1-based line number.

use std::collections::BTreeMap;

use crate::{PdkError, Technology, escape_field, invalid, unescape_field, validate_identifier};

/// Minimum valid [`DisplayLayer::priority`].
pub const DISPLAY_PRIORITY_MIN: i32 = 0;
/// Maximum valid [`DisplayLayer::priority`].
pub const DISPLAY_PRIORITY_MAX: i32 = 255;

/// The documented stipple (fill pattern) names accepted by
/// [`DisplayLayer::validate`] and the display codec.
///
/// - `solid`: fully filled;
/// - `hatch`: single-direction diagonal hatching;
/// - `cross_hatch`: both diagonal directions;
/// - `dots`: sparse dots;
/// - `grid`: orthogonal grid;
/// - `diagonal_up` / `diagonal_down`: single diagonal strokes;
/// - `outline_only`: no fill, outline only;
/// - `none`: no fill and no stipple (the outline flag still applies).
pub const DISPLAY_STIPPLES: &[&str] = &[
    "solid",
    "hatch",
    "cross_hatch",
    "dots",
    "grid",
    "diagonal_up",
    "diagonal_down",
    "outline_only",
    "none",
];

const DISPLAY_MAGIC: &str = "ICSTUDIO_DISPLAY";

/// Display appearance of one GDS layer/datatype pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayLayer {
    /// GDSII layer number, `0..=65535`.
    pub layer: i32,
    /// GDSII datatype number, `0..=65535`.
    pub datatype: i32,
    /// Human-readable display name (for example `metal1:drawing`).
    pub name: String,
    /// RGB fill colour, one byte per channel.
    pub color_rgb: (u8, u8, u8),
    /// Fill pattern name; must be one of [`DISPLAY_STIPPLES`].
    pub stipple: String,
    /// Whether the shape outline is stroked.
    pub outline: bool,
    /// Draw priority, [`DISPLAY_PRIORITY_MIN`]..=[`DISPLAY_PRIORITY_MAX`];
    /// lower values are drawn first.
    pub priority: i32,
}

impl DisplayLayer {
    pub fn new(
        layer: i32,
        datatype: i32,
        name: impl Into<String>,
        color_rgb: (u8, u8, u8),
        stipple: impl Into<String>,
        outline: bool,
        priority: i32,
    ) -> Result<Self, PdkError> {
        let display_layer = DisplayLayer {
            layer,
            datatype,
            name: name.into(),
            color_rgb,
            stipple: stipple.into(),
            outline,
            priority,
        };
        display_layer.validate()?;
        Ok(display_layer)
    }

    /// True when `name` is one of the documented [`DISPLAY_STIPPLES`].
    pub fn is_valid_stipple(name: &str) -> bool {
        DISPLAY_STIPPLES.contains(&name)
    }

    /// Checks the GDS range, the name identifier, the stipple set, and the
    /// priority range.
    pub fn validate(&self) -> Result<(), PdkError> {
        if !(0..=0xFFFF).contains(&self.layer) {
            return Err(invalid(format!(
                "display layer {} is out of range 0..=65535",
                self.layer
            )));
        }
        if !(0..=0xFFFF).contains(&self.datatype) {
            return Err(invalid(format!(
                "display datatype {} is out of range 0..=65535",
                self.datatype
            )));
        }
        validate_identifier("display layer name", &self.name)?;
        if !Self::is_valid_stipple(&self.stipple) {
            return Err(invalid(format!(
                "invalid display stipple '{}': expected one of {}",
                self.stipple,
                DISPLAY_STIPPLES.join(", ")
            )));
        }
        if !(DISPLAY_PRIORITY_MIN..=DISPLAY_PRIORITY_MAX).contains(&self.priority) {
            return Err(invalid(format!(
                "display priority {} is out of range {DISPLAY_PRIORITY_MIN}..={DISPLAY_PRIORITY_MAX}",
                self.priority
            )));
        }
        Ok(())
    }
}

/// A validated set of [`DisplayLayer`]s keyed by `(layer, datatype)`.
///
/// The map key ordering is the canonical writer ordering, so serialization
/// is deterministic regardless of insertion order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayResources {
    layers: BTreeMap<(i32, i32), DisplayLayer>,
}

impl DisplayResources {
    pub fn new() -> Self {
        DisplayResources {
            layers: BTreeMap::new(),
        }
    }

    /// Adds a validated display layer; a duplicate `(layer, datatype)` pair
    /// is rejected.
    pub fn add_layer(&mut self, layer: DisplayLayer) -> Result<(), PdkError> {
        layer.validate()?;
        let key = (layer.layer, layer.datatype);
        if self.layers.contains_key(&key) {
            return Err(invalid(format!(
                "display layer {}/{} already exists",
                layer.layer, layer.datatype
            )));
        }
        self.layers.insert(key, layer);
        Ok(())
    }

    /// Alias for [`Self::add_layer`].
    pub fn add(&mut self, layer: DisplayLayer) -> Result<(), PdkError> {
        self.add_layer(layer)
    }

    /// All display layers keyed by `(layer, datatype)`, in sorted order.
    pub fn layers(&self) -> &BTreeMap<(i32, i32), DisplayLayer> {
        &self.layers
    }

    /// Display layers in `(layer, datatype)` order.
    pub fn values(&self) -> impl Iterator<Item = &DisplayLayer> {
        self.layers.values()
    }

    pub fn get(&self, layer: i32, datatype: i32) -> Option<&DisplayLayer> {
        self.layers.get(&(layer, datatype))
    }

    pub fn len(&self) -> usize {
        self.layers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Re-validates every entry, including map-key consistency.
    pub fn validate(&self) -> Result<(), PdkError> {
        for (key, layer) in &self.layers {
            if *key != (layer.layer, layer.datatype) {
                return Err(invalid(format!(
                    "display layer map key '{}/{}' is inconsistent with '{}/{}'",
                    key.0, key.1, layer.layer, layer.datatype
                )));
            }
            layer.validate()?;
        }
        Ok(())
    }

    /// Deterministic text form; see the module documentation and
    /// [`DisplayCodec::serialize`].
    pub fn to_text(&self) -> Result<String, PdkError> {
        DisplayCodec::serialize(self)
    }

    /// Parses the deterministic text form; see [`DisplayCodec::deserialize`].
    pub fn from_text(text: &str) -> Result<Self, PdkError> {
        DisplayCodec::deserialize(text)
    }

    /// Builds a default palette for `technology`, deterministically.
    ///
    /// Layers are visited in the technology's own sorted order (layer name,
    /// then purpose, because [`Technology`] stores layers in a `BTreeMap`
    /// keyed by `name` + U+001F + `purpose`). For the layer at sorted index
    /// `i`:
    ///
    /// - name is `"{layer}:{purpose}"`;
    /// - colour cycles through a fixed 16-entry palette by `i`;
    /// - stipple is `solid` for purpose `drawing`, `outline_only` for
    ///   `pin`, `dots` for `label`/`text`, and `hatch` otherwise;
    /// - outline is `false` for `drawing` purposes and `true` otherwise;
    /// - priority is `i mod 256`.
    ///
    /// The same technology always yields the same resources and the same
    /// serialized text.
    pub fn for_technology(technology: &Technology) -> Self {
        Self::try_for_technology(technology)
            .expect("a valid technology yields a valid default display palette")
    }

    /// Fallible form of [`Self::for_technology`]: re-validates the
    /// technology first instead of assuming it is valid.
    pub fn try_for_technology(technology: &Technology) -> Result<Self, PdkError> {
        technology.validate()?;
        let mut resources = DisplayResources::new();
        for (index, layer) in technology.layers().values().enumerate() {
            let stipple = match layer.purpose.as_str() {
                "drawing" => "solid",
                "pin" => "outline_only",
                "label" | "text" => "dots",
                _ => "hatch",
            };
            let display_layer = DisplayLayer {
                layer: i32::from(layer.gds_layer),
                datatype: i32::from(layer.gds_datatype),
                name: format!("{}:{}", layer.name, layer.purpose),
                color_rgb: DEFAULT_PALETTE[index % DEFAULT_PALETTE.len()],
                stipple: stipple.to_string(),
                outline: layer.purpose != "drawing",
                priority: (index % (DISPLAY_PRIORITY_MAX as usize + 1)) as i32,
            };
            resources.add_layer(display_layer)?;
        }
        resources.validate()?;
        Ok(resources)
    }
}

/// Fixed 16-colour default palette (index-cycled; order is part of the
/// deterministic palette contract).
const DEFAULT_PALETTE: [(u8, u8, u8); 16] = [
    (0x4C, 0xAF, 0x50),
    (0x21, 0x96, 0xF3),
    (0xFF, 0x98, 0x00),
    (0x9C, 0x27, 0xB0),
    (0x00, 0xBC, 0xD4),
    (0xF4, 0x43, 0x36),
    (0x8B, 0xC3, 0x4A),
    (0x3F, 0x51, 0xB5),
    (0xFF, 0xEB, 0x3B),
    (0x00, 0x96, 0x88),
    (0xE9, 0x1E, 0x63),
    (0xFF, 0x57, 0x22),
    (0x60, 0x7D, 0x8B),
    (0xCD, 0xDC, 0x39),
    (0x79, 0x5C, 0x6A),
    (0x19, 0x76, 0xD2),
];

/// Deterministic line-oriented codec for display resources version 1.
pub struct DisplayCodec;

impl DisplayCodec {
    pub fn serialize(resources: &DisplayResources) -> Result<String, PdkError> {
        resources.validate()?;
        let mut output = String::new();
        output.push_str(DISPLAY_MAGIC);
        output.push_str("\t1\n");
        for layer in resources.layers.values() {
            output.push_str(&format!(
                "layer\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                layer.layer,
                layer.datatype,
                escape_field(&layer.name),
                layer.color_rgb.0,
                layer.color_rgb.1,
                layer.color_rgb.2,
                escape_field(&layer.stipple),
                layer.outline,
                layer.priority
            ));
        }
        Ok(output)
    }

    pub fn deserialize(input: &str) -> Result<DisplayResources, PdkError> {
        let lines: Vec<&str> = input.lines().collect();
        let Some(header) = lines.first() else {
            return Err(invalid("display resources are empty"));
        };
        if *header != format!("{DISPLAY_MAGIC}\t1") {
            return Err(invalid(format!("unsupported display header '{header}'")));
        }
        let mut resources = DisplayResources::new();
        for (index, line) in lines.iter().enumerate().skip(1) {
            let line_number = index + 1;
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() != 10 || fields[0] != "layer" {
                return Err(invalid(format!(
                    "invalid display record at line {line_number}: '{line}'"
                )));
            }
            let layer_number = parse_i32_field(fields[1], "display layer", line_number)?;
            let datatype = parse_i32_field(fields[2], "display datatype", line_number)?;
            let name = unescape_field(fields[3]).map_err(|error| with_line(error, line_number))?;
            let red = parse_color(fields[4], line_number)?;
            let green = parse_color(fields[5], line_number)?;
            let blue = parse_color(fields[6], line_number)?;
            let stipple =
                unescape_field(fields[7]).map_err(|error| with_line(error, line_number))?;
            let outline = parse_outline(fields[8], line_number)?;
            let priority = parse_i32_field(fields[9], "display priority", line_number)?;
            let display_layer = DisplayLayer {
                layer: layer_number,
                datatype,
                name,
                color_rgb: (red, green, blue),
                stipple,
                outline,
                priority,
            };
            resources
                .add_layer(display_layer)
                .map_err(|error| with_line(error, line_number))?;
        }
        resources.validate()?;
        Ok(resources)
    }
}

/// Alias matching the codec name used for [`crate::PdkCodec`]-style callers.
pub type DisplayResourcesCodec = DisplayCodec;

fn with_line(error: PdkError, line_number: usize) -> PdkError {
    invalid(format!("{} at line {line_number}", error.0))
}

fn parse_i32_field(value: &str, kind: &str, line_number: usize) -> Result<i32, PdkError> {
    value.parse::<i32>().map_err(|_| {
        invalid(format!(
            "invalid {kind} '{value}' at line {line_number}: For input string: \"{value}\""
        ))
    })
}

fn parse_color(value: &str, line_number: usize) -> Result<u8, PdkError> {
    match value.parse::<i32>() {
        Ok(parsed) if (0..=255).contains(&parsed) => Ok(parsed as u8),
        Ok(_) => Err(invalid(format!(
            "invalid display color component '{value}' at line {line_number}: value out of range 0..=255"
        ))),
        Err(_) => Err(invalid(format!(
            "invalid display color component '{value}' at line {line_number}: For input string: \"{value}\""
        ))),
    }
}

fn parse_outline(value: &str, line_number: usize) -> Result<bool, PdkError> {
    match value {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(invalid(format!(
            "invalid display outline '{other}' at line {line_number}: expected 'true', 'false', '1', or '0'"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Layer, Technology};

    fn display_layer(layer: i32, datatype: i32, name: &str) -> DisplayLayer {
        DisplayLayer::new(layer, datatype, name, (255, 0, 0), "solid", false, 0).unwrap()
    }

    fn sample_technology() -> Technology {
        let mut technology = Technology::create("open_demo", 1000).unwrap();
        technology
            .add_layer(Layer::new("metal1", "drawing", 68, 20))
            .unwrap();
        technology
            .add_layer(Layer::new("metal1", "pin", 68, 16))
            .unwrap();
        technology
            .add_layer(Layer::new("poly", "drawing", 2, 0))
            .unwrap();
        technology
    }

    #[test]
    fn codec_round_trip_preserves_every_field() {
        let mut resources = DisplayResources::new();
        resources
            .add_layer(
                DisplayLayer::new(68, 20, "metal1:drawing", (76, 175, 80), "solid", false, 10)
                    .unwrap(),
            )
            .unwrap();
        resources
            .add_layer(
                DisplayLayer::new(
                    68,
                    16,
                    "metal1:pin",
                    (33, 150, 243),
                    "outline_only",
                    true,
                    20,
                )
                .unwrap(),
            )
            .unwrap();

        let text = DisplayCodec::serialize(&resources).unwrap();
        assert!(text.starts_with("ICSTUDIO_DISPLAY\t1\n"), "{text}");
        let decoded = DisplayCodec::deserialize(&text).unwrap();
        assert_eq!(decoded, resources);
        assert_eq!(DisplayCodec::serialize(&decoded).unwrap(), text);

        let metal = decoded.get(68, 20).unwrap();
        assert_eq!(metal.name, "metal1:drawing");
        assert_eq!(metal.color_rgb, (76, 175, 80));
        assert_eq!(metal.stipple, "solid");
        assert!(!metal.outline);
        assert_eq!(metal.priority, 10);
        assert!(decoded.get(68, 16).unwrap().outline);
    }

    #[test]
    fn codec_output_is_sorted_regardless_of_insertion_order() {
        let mut first = DisplayResources::new();
        first.add_layer(display_layer(68, 20, "b")).unwrap();
        first.add_layer(display_layer(2, 0, "a")).unwrap();
        first.add_layer(display_layer(68, 16, "c")).unwrap();

        let mut second = DisplayResources::new();
        second.add_layer(display_layer(2, 0, "a")).unwrap();
        second.add_layer(display_layer(68, 16, "c")).unwrap();
        second.add_layer(display_layer(68, 20, "b")).unwrap();

        assert_eq!(first, second);
        let text = DisplayCodec::serialize(&first).unwrap();
        assert_eq!(text, DisplayCodec::serialize(&second).unwrap());
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "ICSTUDIO_DISPLAY\t1");
        assert!(lines[1].starts_with("layer\t2\t0\t"), "{}", lines[1]);
        assert!(lines[2].starts_with("layer\t68\t16\t"), "{}", lines[2]);
        assert!(lines[3].starts_with("layer\t68\t20\t"), "{}", lines[3]);
    }

    #[test]
    fn empty_resources_round_trip_as_header_only() {
        let resources = DisplayResources::new();
        let text = DisplayCodec::serialize(&resources).unwrap();
        assert_eq!(text, "ICSTUDIO_DISPLAY\t1\n");
        assert_eq!(DisplayCodec::deserialize(&text).unwrap(), resources);
        assert_eq!(resources.to_text().unwrap(), text);
        assert_eq!(DisplayResources::from_text(&text).unwrap(), resources);
    }

    #[test]
    fn duplicate_layer_datatype_is_rejected() {
        let mut resources = DisplayResources::new();
        resources.add_layer(display_layer(68, 20, "one")).unwrap();
        let error = resources
            .add_layer(display_layer(68, 20, "two"))
            .unwrap_err();
        assert!(error.0.contains("already exists"), "{}", error.0);

        let text = "ICSTUDIO_DISPLAY\t1\n\
            layer\t68\t20\tone\t1\t2\t3\tsolid\tfalse\t0\n\
            layer\t68\t20\ttwo\t1\t2\t3\tsolid\tfalse\t0\n";
        let error = DisplayCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line 3"), "{}", error.0);
    }

    #[test]
    fn invalid_stipple_is_rejected() {
        let error = DisplayLayer::new(1, 0, "x", (0, 0, 0), "plaid", false, 0).unwrap_err();
        assert!(
            error.0.contains("invalid display stipple 'plaid'"),
            "{}",
            error.0
        );
        for stipple in DISPLAY_STIPPLES {
            assert!(DisplayLayer::is_valid_stipple(stipple), "{stipple}");
            assert!(
                DisplayLayer::new(1, 0, "x", (0, 0, 0), *stipple, false, 0).is_ok(),
                "{stipple}"
            );
        }

        let text = "ICSTUDIO_DISPLAY\t1\nlayer\t1\t0\tx\t0\t0\t0\tplaid\tfalse\t0\n";
        let error = DisplayCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);
        assert!(error.0.contains("plaid"), "{}", error.0);
    }

    #[test]
    fn priority_out_of_range_is_rejected() {
        for priority in [-1, 256, 10_000] {
            let error =
                DisplayLayer::new(1, 0, "x", (0, 0, 0), "solid", false, priority).unwrap_err();
            assert!(error.0.contains("out of range"), "{} ({priority})", error.0);
        }
        assert!(
            DisplayLayer::new(1, 0, "x", (0, 0, 0), "solid", false, DISPLAY_PRIORITY_MIN).is_ok()
        );
        assert!(
            DisplayLayer::new(1, 0, "x", (0, 0, 0), "solid", false, DISPLAY_PRIORITY_MAX).is_ok()
        );

        let text = "ICSTUDIO_DISPLAY\t1\nlayer\t1\t0\tx\t0\t0\t0\tsolid\tfalse\t256\n";
        let error = DisplayCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);
    }

    #[test]
    fn layer_and_datatype_ranges_are_validated() {
        assert!(DisplayLayer::new(-1, 0, "x", (0, 0, 0), "solid", false, 0).is_err());
        assert!(DisplayLayer::new(65_536, 0, "x", (0, 0, 0), "solid", false, 0).is_err());
        assert!(DisplayLayer::new(0, -1, "x", (0, 0, 0), "solid", false, 0).is_err());
        assert!(DisplayLayer::new(0, 65_536, "x", (0, 0, 0), "solid", false, 0).is_err());
    }

    #[test]
    fn malformed_display_text_is_rejected_with_line_numbers() {
        assert_eq!(
            DisplayCodec::deserialize("").unwrap_err().0,
            "display resources are empty"
        );
        let error = DisplayCodec::deserialize("ICSTUDIO_DISPLAY\t2\n").unwrap_err();
        assert!(
            error.0.contains("unsupported display header"),
            "{}",
            error.0
        );

        let error = DisplayCodec::deserialize("ICSTUDIO_DISPLAY\t1\nlayer\t1\t0\n").unwrap_err();
        assert!(
            error.0.contains("invalid display record at line 2"),
            "{}",
            error.0
        );

        let text = "ICSTUDIO_DISPLAY\t1\nlayer\t1\t0\tx\t256\t0\t0\tsolid\tfalse\t0\n";
        let error = DisplayCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);

        let text = "ICSTUDIO_DISPLAY\t1\nlayer\t1\t0\tx\t0\t0\t0\tsolid\tmaybe\t0\n";
        let error = DisplayCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line 2"), "{}", error.0);
    }

    #[test]
    fn outline_accepts_numeric_spellings_on_read() {
        let text = "ICSTUDIO_DISPLAY\t1\n\
            layer\t1\t0\ta\t0\t0\t0\tsolid\t1\t0\n\
            layer\t2\t0\tb\t0\t0\t0\tsolid\t0\t0\n";
        let decoded = DisplayCodec::deserialize(text).unwrap();
        assert!(decoded.get(1, 0).unwrap().outline);
        assert!(!decoded.get(2, 0).unwrap().outline);
        // The writer canonicalizes to true/false.
        assert!(
            DisplayCodec::serialize(&decoded)
                .unwrap()
                .contains("\ttrue\t")
        );
    }

    #[test]
    fn default_palette_covers_technology_layers_deterministically() {
        let technology = sample_technology();
        let first = DisplayResources::for_technology(&technology);
        let second = DisplayResources::for_technology(&technology);
        assert_eq!(first, second);
        assert_eq!(
            DisplayCodec::serialize(&first).unwrap(),
            DisplayCodec::serialize(&second).unwrap()
        );
        first.validate().unwrap();
        assert_eq!(first.len(), technology.layers().len());

        // Technology storage order is by composite key: metal1:drawing,
        // metal1:pin, poly:drawing; the palette assigns indices 0, 1, 2.
        let metal = first.get(68, 20).unwrap();
        assert_eq!(metal.name, "metal1:drawing");
        assert_eq!(metal.color_rgb, DEFAULT_PALETTE[0]);
        assert_eq!(metal.stipple, "solid");
        assert!(!metal.outline);
        assert_eq!(metal.priority, 0);

        let pin = first.get(68, 16).unwrap();
        assert_eq!(pin.name, "metal1:pin");
        assert_eq!(pin.color_rgb, DEFAULT_PALETTE[1]);
        assert_eq!(pin.stipple, "outline_only");
        assert!(pin.outline);
        assert_eq!(pin.priority, 1);

        let poly = first.get(2, 0).unwrap();
        assert_eq!(poly.name, "poly:drawing");
        assert_eq!(poly.color_rgb, DEFAULT_PALETTE[2]);
        assert_eq!(poly.priority, 2);
    }

    #[test]
    fn default_palette_is_empty_for_an_empty_technology() {
        let technology = Technology::create("empty", 1000).unwrap();
        let resources = DisplayResources::for_technology(&technology);
        assert!(resources.is_empty());
        assert_eq!(
            DisplayCodec::serialize(&resources).unwrap(),
            "ICSTUDIO_DISPLAY\t1\n"
        );
    }
}
