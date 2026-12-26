//! Deterministic draw-list snapshots of the schematic and layout scenes.
//!
//! A draw list is pure data: an ordered list of primitives (rectangles,
//! polygons, polylines, dots, text) in canvas coordinates with an explicit
//! colour. It is the visual QA contract: the same scene always serializes to
//! the same JSON, which is compared against the golden files under
//! `rust/icstudio-ui/tests/golden/`. Regenerate them deliberately with
//! `ICSTUDIO_UPDATE_GOLDEN=1 cargo test -p icstudio-ui draw_list`.
//!
//! No gpui type is involved, so the harness runs headless and the golden
//! files diff cleanly in review.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use icstudio_pdk::{DisplayResources, Layer, Technology};
use icstudio_project::{Layout, LefLibrary};

use crate::layout_scene::{FlightLine, LayoutScene, SceneGeometry};
use crate::schematic_scene::{PIN_RADIUS, SchematicScene, SymbolShape};

/// Deterministic palette cycled by `(layer, datatype)`.
///
/// Owned by the design system so the canvas and the golden snapshots cannot
/// drift apart; re-exported here because the draw list is its QA contract.
pub use crate::design_system::LAYER_COLORS;

/// Deterministic colour of a layer/datatype pair.
pub fn layer_color(layer: u16, datatype: u16) -> u32 {
    let index = (usize::from(layer)
        .wrapping_mul(31)
        .wrapping_add(usize::from(datatype).wrapping_mul(17)))
        % LAYER_COLORS.len();
    LAYER_COLORS[index]
}

/// `0xRRGGBB` value of a display-resources RGB triple.
pub fn rgb_u32(color_rgb: (u8, u8, u8)) -> u32 {
    (u32::from(color_rgb.0) << 16) | (u32::from(color_rgb.1) << 8) | u32::from(color_rgb.2)
}

/// Colour of a layer/datatype pair under explicit display resources.
///
/// A matching display entry wins with its `color_rgb`; every unmatched pair
/// (and every pair when `resources` is `None`) falls back to the design
/// token cycle of [`layer_color`], so the golden snapshots and the canvas
/// keep today's colours whenever no display file is loaded.
pub fn layer_color_with_display(
    resources: Option<&DisplayResources>,
    layer: u16,
    datatype: u16,
) -> u32 {
    resources
        .and_then(|resources| resources.get(i32::from(layer), i32::from(datatype)))
        .map(|display| rgb_u32(display.color_rgb))
        .unwrap_or_else(|| layer_color(layer, datatype))
}

/// Name of the synthesized technology [`synthesized_display_resources`]
/// builds its defaults over.
///
/// The name and the [`SYNTHESIZED_TECHNOLOGY_DBU_PER_MICRON`] below are
/// placeholders of that construction only: `DisplayResources::for_technology`
/// reads just the layer list, so neither value reaches the canvas, the LSW,
/// or any persisted file.
pub const SYNTHESIZED_TECHNOLOGY_NAME: &str = "icstudio-synthesized-display";
/// Database units per micron of the synthesized technology; see
/// [`SYNTHESIZED_TECHNOLOGY_NAME`].
pub const SYNTHESIZED_TECHNOLOGY_DBU_PER_MICRON: u64 = 1000;

/// Synthesized display name of one `(layer, datatype)` pair:
/// `layer{layer}:datatype{datatype}`.
///
/// This is exactly the name `DisplayResources::for_technology` assigns the
/// pair in [`synthesized_display_resources`], whose constructed technology
/// names the layer `layer{layer}` with purpose `datatype{datatype}`; the
/// workbench uses it directly so the LSW can name a row without rebuilding
/// the synthesized set per shape.
pub fn synthesized_display_name(layer: u16, datatype: u16) -> String {
    format!("layer{layer}:datatype{datatype}")
}

/// Display name of a layer/datatype pair: the matching display-resources
/// entry when one is loaded, else the [`synthesized_display_name`].
///
/// This is the display-resources-or-synthesized leg only; it consults no
/// LEF names. The workbench's LSW uses [`layer_display_name_with_lef`],
/// which inserts the attached-technology LEF tier between the two.
pub fn layer_display_name(
    resources: Option<&DisplayResources>,
    layer: u16,
    datatype: u16,
) -> String {
    resources
        .and_then(|resources| resources.get(i32::from(layer), i32::from(datatype)))
        .map(|display| display.name.clone())
        .unwrap_or_else(|| synthesized_display_name(layer, datatype))
}

/// Exact-pair LEF layer `(name, purpose)`s of an attached technology,
/// keyed by `(gds_layer, gds_datatype)`.
///
/// Built canonically from [`LefLibrary::to_technology`]'s layers rather
/// than by re-indexing the LEF file here: MASTERSLICE layers are already
/// excluded by that conversion, included index `i` (in LEF file order)
/// denotes layer `i + 1` with datatype `i`, and ROUTING and CUT layers
/// are both present (CUT layers count in the index). Values are
/// `(layer.name.clone(), layer.purpose.clone())` -- the LEF layer name
/// verbatim plus the canonical purpose `to_technology` assigns it
/// (`"drawing"` for routing, `"cut"` for cut) -- so the LSW can render
/// the canonical `name:purpose` label (see
/// [`layer_display_name_with_lef`]). A pair matches only on an exact
/// `(layer, datatype)` match, so a layout pair from another numbering
/// (for example a foreign `(68, 20)`) simply has no entry.
///
/// Exact-pair matching reduces but cannot eliminate mislabelling: a
/// coincidental foreign-layout pair can match a LEF layer it does not
/// denote. See the conversion documentation in `icstudio_project`'s
/// LEF/DEF module for that caveat and the provenance condition under
/// which the numbering is truthful; this map inherits it unchanged.
pub fn lef_layer_names_exact_pairs(library: &LefLibrary) -> BTreeMap<(u16, u16), (String, String)> {
    library
        .to_technology("")
        .layers
        .iter()
        .map(|layer| {
            (
                (layer.gds_layer, layer.gds_datatype),
                (layer.name.clone(), layer.purpose.clone()),
            )
        })
        .collect()
}

/// LSW display name of a layer/datatype pair under the decided precedence:
/// matching display-resources entry, else attached-technology LEF name
/// for the exact pair in `lef_names` (see
/// [`lef_layer_names_exact_pairs`]), else the
/// [`synthesized_display_name`].
///
/// Display resources still own the name (including its purpose suffix)
/// and the colour where they map a pair; LEF supplies the canonical
/// `name:purpose` label for the exact pair (the purpose from
/// [`LefLibrary::to_technology`], e.g. `metal1:drawing`, `via1:cut`),
/// with no colour effect. An empty `lef_names` (nothing attached, or
/// the cached names could not be refreshed) reproduces
/// [`layer_display_name`] exactly.
pub fn layer_display_name_with_lef(
    resources: Option<&DisplayResources>,
    lef_names: &BTreeMap<(u16, u16), (String, String)>,
    layer: u16,
    datatype: u16,
) -> String {
    resources
        .and_then(|resources| resources.get(i32::from(layer), i32::from(datatype)))
        .map(|display| display.name.clone())
        .or_else(|| {
            lef_names
                .get(&(layer, datatype))
                .map(|(name, purpose)| format!("{name}:{purpose}"))
        })
        .unwrap_or_else(|| synthesized_display_name(layer, datatype))
}

/// Synthesized default display resources for a layout's distinct pairs.
///
/// The pairs are the distinct `(layer, datatype)` of every shape in every
/// cell of `layout`, in sorted order. They become the layers of the
/// synthesized technology documented on [`SYNTHESIZED_TECHNOLOGY_NAME`]
/// (layer name `layer{layer}`, purpose `datatype{datatype}`), and
/// `DisplayResources::for_technology` assigns each pair its deterministic
/// name, palette colour, stipple, outline, and priority. The synthesized
/// names are the LSW's last-resort tier (see
/// [`layer_display_name_with_lef`]: display-resources, then attached LEF,
/// then synthesized) while colours stay on the token cycle until a
/// display file is loaded; see [`layer_color_with_display`].
pub fn synthesized_display_resources(layout: &Layout) -> DisplayResources {
    synthesized_display_resources_for_pairs(layout.cells.values().flat_map(|cell| {
        cell.shapes
            .iter()
            .map(|shape| (shape.layer, shape.datatype))
    }))
}

/// [`synthesized_display_resources`] over an explicit pair set (deduplicated
/// and sorted before the technology is built).
pub fn synthesized_display_resources_for_pairs(
    pairs: impl IntoIterator<Item = (u16, u16)>,
) -> DisplayResources {
    let distinct: BTreeSet<(u16, u16)> = pairs.into_iter().collect();
    let mut technology = match Technology::create(
        SYNTHESIZED_TECHNOLOGY_NAME,
        SYNTHESIZED_TECHNOLOGY_DBU_PER_MICRON,
    ) {
        Ok(technology) => technology,
        Err(_) => return DisplayResources::new(),
    };
    for (layer, datatype) in distinct {
        // Distinct pairs cannot collide on the technology key or the GDS
        // mapping, and both names are short printable identifiers, so the
        // construction cannot fail; fall back to an empty set if it ever did.
        if technology
            .add_layer(Layer::new(
                format!("layer{layer}"),
                format!("datatype{datatype}"),
                layer,
                datatype,
            ))
            .is_err()
        {
            return DisplayResources::new();
        }
    }
    DisplayResources::try_for_technology(&technology).unwrap_or_default()
}

/// Fill of a schematic instance box.
pub const SCHEMATIC_BOX_COLOR: u32 = 0xffffff;
/// Stroke of a schematic wire.
pub const SCHEMATIC_WIRE_COLOR: u32 = 0x71717a;
/// Fill of a schematic terminal pin.
pub const SCHEMATIC_PIN_COLOR: u32 = 0x2563eb;
/// Fill of a schematic bus glyph bar: the design-system pin token, so the
/// golden snapshot and the canvas share one colour source for buses.
pub const SCHEMATIC_BUS_COLOR: u32 = crate::design_system::LIGHT_PALETTE.pin;
/// Colour of plain text.
pub const TEXT_COLOR: u32 = 0x1a1a1a;
/// Stroke of a device symbol drawn inside an instance box.
pub const SCHEMATIC_SYMBOL_COLOR: u32 = 0x3f3f46;
/// Colour of an XL flight-line dash for a probed net that no highlight
/// group colours: the design-system cross-probe token, so the golden
/// snapshot, the canvas, and the theme share one colour source. A grouped
/// net instead takes its [`crate::design_system::HIGHLIGHT_COLORS`] entry.
pub const FLIGHT_LINE_COLOR: u32 = crate::design_system::LIGHT_PALETTE.probe;
/// Stroke width of one flight-line dash in canvas pixels: the strong
/// stroke, so dashes stay visible over filled shapes.
pub const FLIGHT_LINE_WIDTH: f32 = 2.0;

/// One primitive of a draw list, in canvas coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum DrawPrimitive {
    /// Axis-aligned filled rectangle.
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: u32,
        label: String,
    },
    /// Filled polygon; the closing point is implied.
    Polygon {
        points: Vec<(f32, f32)>,
        color: u32,
        label: String,
    },
    /// Open stroked polyline.
    Polyline {
        points: Vec<(f32, f32)>,
        width: f32,
        color: u32,
        label: String,
    },
    /// Filled circle.
    Dot {
        x: f32,
        y: f32,
        radius: f32,
        color: u32,
        label: String,
    },
    /// Text anchored at its top-left corner.
    Text {
        x: f32,
        y: f32,
        text: String,
        color: u32,
    },
}

impl DrawPrimitive {
    /// Stable one-line JSON object with keys in a fixed order.
    fn to_json(&self) -> String {
        match self {
            DrawPrimitive::Rect {
                x,
                y,
                width,
                height,
                color,
                label,
            } => format!(
                "{{\"kind\":\"rect\",\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"color\":\"{}\",\"label\":\"{}\"}}",
                number(*x),
                number(*y),
                number(*width),
                number(*height),
                hex(*color),
                escape(label)
            ),
            DrawPrimitive::Polygon {
                points,
                color,
                label,
            } => format!(
                "{{\"kind\":\"polygon\",\"points\":{},\"color\":\"{}\",\"label\":\"{}\"}}",
                points_json(points),
                hex(*color),
                escape(label)
            ),
            DrawPrimitive::Polyline {
                points,
                width,
                color,
                label,
            } => format!(
                "{{\"kind\":\"polyline\",\"points\":{},\"width\":{},\"color\":\"{}\",\"label\":\"{}\"}}",
                points_json(points),
                number(*width),
                hex(*color),
                escape(label)
            ),
            DrawPrimitive::Dot {
                x,
                y,
                radius,
                color,
                label,
            } => format!(
                "{{\"kind\":\"dot\",\"x\":{},\"y\":{},\"radius\":{},\"color\":\"{}\",\"label\":\"{}\"}}",
                number(*x),
                number(*y),
                number(*radius),
                hex(*color),
                escape(label)
            ),
            DrawPrimitive::Text { x, y, text, color } => format!(
                "{{\"kind\":\"text\",\"x\":{},\"y\":{},\"text\":\"{}\",\"color\":\"{}\"}}",
                number(*x),
                number(*y),
                escape(text),
                hex(*color)
            ),
        }
    }
}

/// Ordered primitives of one canvas snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawList {
    width: f32,
    height: f32,
    primitives: Vec<DrawPrimitive>,
}

impl DrawList {
    /// Empty draw list of the given canvas size.
    pub fn new(width: f32, height: f32) -> Self {
        DrawList {
            width,
            height,
            primitives: Vec::new(),
        }
    }

    /// Canvas width.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Canvas height.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// Primitives in paint order (last is topmost).
    pub fn primitives(&self) -> &[DrawPrimitive] {
        &self.primitives
    }

    /// Appends one primitive.
    pub fn push(&mut self, primitive: DrawPrimitive) {
        self.primitives.push(primitive);
    }

    /// Stable pretty JSON; floats use a fixed number of decimals so the same
    /// scene always produces the same text.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        let _ = writeln!(out, "  \"width\": {},", number(self.width));
        let _ = writeln!(out, "  \"height\": {},", number(self.height));
        out.push_str("  \"primitives\": [");
        for (index, primitive) in self.primitives.iter().enumerate() {
            if index == 0 {
                out.push('\n');
            } else {
                out.push_str(",\n");
            }
            out.push_str("    ");
            out.push_str(&primitive.to_json());
        }
        if !self.primitives.is_empty() {
            out.push('\n');
            out.push_str("  ");
        }
        out.push_str("]\n}\n");
        out
    }
}

/// Draw list of a laid-out schematic: wires (routed net segments and
/// graphical wire segments alike), instance boxes, pins, bus glyphs,
/// labels, and text.
///
/// Graphical wire segments are ordinary entries of [`SchematicScene::wires`],
/// so they paint here as polylines between consecutive segment endpoints;
/// net labels paint last, as text at their anchor positions, so they stay
/// readable over boxes and wires. A scene without graphical data produces
/// exactly the pre-graphical draw list.
pub fn schematic_draw_list(scene: &SchematicScene) -> DrawList {
    let bounds = scene.visual_bounds();
    let mut list = DrawList::new(bounds.right(), bounds.bottom());
    list.push(DrawPrimitive::Text {
        x: 0.0,
        y: 0.0,
        text: format!(
            "schematic {} \u{b7} {} instances \u{b7} {} wires",
            scene.name(),
            scene.instances().len(),
            scene.wires().len()
        ),
        color: TEXT_COLOR,
    });
    for wire in scene.wires() {
        list.push(DrawPrimitive::Polyline {
            points: vec![(wire.from().x, wire.from().y), (wire.to().x, wire.to().y)],
            width: 1.0,
            color: SCHEMATIC_WIRE_COLOR,
            label: wire.net().to_string(),
        });
    }
    for instance in scene.instances() {
        let rect = instance.rect();
        list.push(DrawPrimitive::Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            color: SCHEMATIC_BOX_COLOR,
            label: instance.name().to_string(),
        });
        let name_rect = instance.name_label_rect();
        list.push(DrawPrimitive::Text {
            x: name_rect.x,
            y: name_rect.y,
            text: instance.name().to_string(),
            color: TEXT_COLOR,
        });
        if let Some(model_rect) = instance.model_label_rect() {
            list.push(DrawPrimitive::Text {
                x: model_rect.x,
                y: model_rect.y,
                text: instance.subtitle_text(),
                color: TEXT_COLOR,
            });
        }
        for pin in instance.pins() {
            let position = pin.position();
            list.push(DrawPrimitive::Dot {
                x: position.x,
                y: position.y,
                radius: PIN_RADIUS,
                color: SCHEMATIC_PIN_COLOR,
                label: pin.terminal().to_string(),
            });
            if let Some(annotation) = pin.annotation() {
                let (ann_x, ann_y) = pin
                    .annotation_rect()
                    .map_or((position.x + PIN_RADIUS + 2.0, position.y - 6.0), |r| {
                        (r.x, r.y)
                    });
                list.push(DrawPrimitive::Text {
                    x: ann_x,
                    y: ann_y,
                    text: annotation.to_string(),
                    color: TEXT_COLOR,
                });
            }
        }
        for (index, shape) in instance.symbol_shapes().into_iter().enumerate() {
            // A filled stored rect is a filled rectangle primitive; an
            // outline rect (every hardcoded glyph) keeps the outline
            // polyline below, byte-identical to before.
            if let SymbolShape::Rect { rect, filled: true } = shape {
                list.push(DrawPrimitive::Rect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width,
                    height: rect.height,
                    color: SCHEMATIC_SYMBOL_COLOR,
                    label: format!("{} symbol {index} rect", instance.name()),
                });
                continue;
            }
            let (points, label) = match shape {
                SymbolShape::Line { from, to } => (
                    vec![(from.x, from.y), (to.x, to.y)],
                    format!("{} symbol {index} line", instance.name()),
                ),
                SymbolShape::Rect { rect, .. } => (
                    vec![
                        (rect.x, rect.y),
                        (rect.right(), rect.y),
                        (rect.right(), rect.bottom()),
                        (rect.x, rect.bottom()),
                        (rect.x, rect.y),
                    ],
                    format!("{} symbol {index} rect", instance.name()),
                ),
                SymbolShape::Circle { center, radius } => {
                    let points = (0..=16)
                        .map(|step| {
                            let angle = step as f32 / 16.0 * std::f32::consts::TAU;
                            (
                                center.x + radius * angle.cos(),
                                center.y + radius * angle.sin(),
                            )
                        })
                        .collect();
                    (points, format!("{} symbol {index} circle", instance.name()))
                }
                // Stored-symbol text paints as a plain text
                // primitive at its mapped position (the primitive's
                // documented top-left anchor), in the same plain-text
                // colour every other text primitive here uses (net
                // labels, bus labels, annotations). The primitive
                // carries no size field — like all existing text
                // constructions — so the fixed caption size is
                // pinned by the canvas consumer, mirroring the
                // schematic labels there.
                SymbolShape::Text { position, text } => {
                    list.push(DrawPrimitive::Text {
                        x: position.x,
                        y: position.y,
                        text,
                        color: TEXT_COLOR,
                    });
                    continue;
                }
            };
            list.push(DrawPrimitive::Polyline {
                points,
                width: 1.0,
                color: SCHEMATIC_SYMBOL_COLOR,
                label,
            });
        }
    }
    // Bus glyphs paint after the instance boxes (their bars sit just
    // outside the box edges) and before the net labels, like the canvas.
    // A scene without buses gains no primitives here.
    for glyph in scene.bus_glyphs() {
        let rect = glyph.rect();
        list.push(DrawPrimitive::Rect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            color: SCHEMATIC_BUS_COLOR,
            label: glyph.label().to_string(),
        });
        let label_position = glyph.label_position();
        list.push(DrawPrimitive::Text {
            x: label_position.x,
            y: label_position.y,
            text: glyph.label().to_string(),
            color: TEXT_COLOR,
        });
    }
    for label in scene.labels() {
        list.push(DrawPrimitive::Text {
            x: label.position().x,
            y: label.position().y,
            text: label.net().to_string(),
            color: TEXT_COLOR,
        });
    }
    list
}

/// Draw list of a flattened layout: every clipped shape with its provenance.
///
/// Colours come from the design token cycle ([`layer_color`]); this is the
/// golden-snapshot contract and is unchanged when no display file is loaded.
pub fn layout_draw_list(scene: &LayoutScene) -> DrawList {
    layout_draw_list_with_display(scene, None)
}

/// Draw list of a flattened layout coloured by explicit display resources.
///
/// A shape whose `(layer, datatype)` matches a display entry takes that
/// entry's `color_rgb`; unmatched shapes keep the token colour of
/// [`layer_color`]. With `resources` `None` the result is exactly
/// [`layout_draw_list`].
pub fn layout_draw_list_with_display(
    scene: &LayoutScene,
    resources: Option<&DisplayResources>,
) -> DrawList {
    let viewport = scene.viewport();
    let mut list = DrawList::new(viewport.width, viewport.height);
    list.push(DrawPrimitive::Text {
        x: 0.0,
        y: 0.0,
        text: format!(
            "layout {} \u{b7} {} shapes \u{b7} scale {}",
            scene.top(),
            scene.shapes().len(),
            number(viewport.scale)
        ),
        color: TEXT_COLOR,
    });
    for shape in scene.shapes() {
        let color = layer_color_with_display(resources, shape.layer(), shape.datatype());
        let label = format!(
            "{}#{} {}/{}",
            shape.cell_path_text(),
            shape.shape_index(),
            shape.layer(),
            shape.datatype()
        );
        match shape.geometry() {
            SceneGeometry::Rect(rect) => list.push(DrawPrimitive::Rect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                color,
                label,
            }),
            SceneGeometry::Polygon { points } => list.push(DrawPrimitive::Polygon {
                points: points.iter().map(|point| (point.x, point.y)).collect(),
                color,
                label,
            }),
            SceneGeometry::Polyline { points, width } => list.push(DrawPrimitive::Polyline {
                points: points.iter().map(|point| (point.x, point.y)).collect(),
                width: *width,
                color,
                label,
            }),
        }
    }
    list
}

/// Draw list of a flattened layout with XL flight lines painted on top.
///
/// Each [`FlightLine`] becomes one polyline primitive per dash (see
/// [`FlightLine::dashes`]), labelled `flight <net>`, after every shape
/// primitive so the dashes sit topmost. The caller supplies `color` — a
/// design-system token: the net's highlight-group colour when grouped,
/// otherwise [`FLIGHT_LINE_COLOR`]. With no lines the result is exactly
/// [`layout_draw_list`], which keeps the golden snapshot unchanged for
/// scenes with nothing probed.
pub fn layout_draw_list_with_flight_lines(
    scene: &LayoutScene,
    lines: &[FlightLine],
    color: u32,
) -> DrawList {
    layout_draw_list_with_flight_lines_and_display(scene, lines, color, None)
}

/// [`layout_draw_list_with_flight_lines`] over shapes coloured by explicit
/// display resources; see [`layout_draw_list_with_display`].
pub fn layout_draw_list_with_flight_lines_and_display(
    scene: &LayoutScene,
    lines: &[FlightLine],
    color: u32,
    resources: Option<&DisplayResources>,
) -> DrawList {
    let mut list = layout_draw_list_with_display(scene, resources);
    for line in lines {
        for (from, to) in line.dashes() {
            list.push(DrawPrimitive::Polyline {
                points: vec![(from.x, from.y), (to.x, to.y)],
                width: FLIGHT_LINE_WIDTH,
                color,
                label: format!("flight {}", line.net),
            });
        }
    }
    list
}

/// Directory holding the golden draw lists.
pub fn golden_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("golden")
}

/// Compares `actual` with the golden file `name`, or rewrites it when
/// `ICSTUDIO_UPDATE_GOLDEN=1` is set (the opt-in regeneration path).
pub fn check_golden(name: &str, actual: &str) -> Result<(), String> {
    let path = golden_directory().join(name);
    if std::env::var("ICSTUDIO_UPDATE_GOLDEN").ok().as_deref() == Some("1") {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create '{}': {error}", parent.display()))?;
        }
        std::fs::write(&path, actual)
            .map_err(|error| format!("cannot write golden '{}': {error}", path.display()))?;
        return Ok(());
    }
    let expected = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read golden '{}': {error}", path.display()))?;
    compare_golden_text(&path, &expected, actual)
}

/// Reports the first differing line of a golden comparison.
fn compare_golden_text(path: &Path, expected: &str, actual: &str) -> Result<(), String> {
    if expected == actual {
        return Ok(());
    }
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    match expected_lines
        .iter()
        .zip(actual_lines.iter())
        .position(|(a, b)| a != b)
    {
        Some(index) => Err(format!(
            "draw-list mismatch in '{}' at line {}: expected {:?}, actual {:?}; \
             regenerate with ICSTUDIO_UPDATE_GOLDEN=1",
            path.display(),
            index + 1,
            expected_lines[index],
            actual_lines[index],
        )),
        None => Err(format!(
            "draw-list mismatch in '{}': line counts differ (expected {}, actual {}); \
             regenerate with ICSTUDIO_UPDATE_GOLDEN=1",
            path.display(),
            expected_lines.len(),
            actual_lines.len(),
        )),
    }
}

/// Fixed-point number text: four decimals, no negative zero.
fn number(value: f32) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    if !value.is_finite() {
        return "null".to_string();
    }
    format!("{value:.4}")
}

fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0xff_ffff)
}

fn points_json(points: &[(f32, f32)]) -> String {
    let points: Vec<String> = points
        .iter()
        .map(|(x, y)| format!("[{},{}]", number(*x), number(*y)))
        .collect();
    format!("[{}]", points.join(","))
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_scene::Viewport;
    use icstudio_project::{
        Geometry, Instance as LayoutInstance, Layout, LayoutCell, LayoutShape, Rect as LayoutRect,
        Transform,
    };
    use icstudio_schematic::{
        DeviceKind, Instance, PinDirection, PinShape, Schematic, Symbol, SymbolPin, SymbolShape,
    };
    use std::collections::BTreeMap;

    fn schematic_fixture() -> SchematicScene {
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["in".into(), "out".into()],
            "1k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "2k",
        )
        .expect("R2");
        let schematic = Schematic::new("divider")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2");
        SchematicScene::layout(&schematic)
    }

    fn layout_fixture() -> LayoutScene {
        let leaf = LayoutCell {
            labels: Vec::new(),
            name: "LEAF".to_string(),
            shapes: vec![LayoutShape {
                layer: 10,
                datatype: 2,
                geometry: Geometry::Polygon(vec![(0, 0), (40, 0), (20, 30)]),
            }],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![
                LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry: Geometry::Rectangle(LayoutRect::new(10, 10, 90, 70).unwrap()),
                },
                LayoutShape {
                    layer: 3,
                    datatype: 1,
                    geometry: Geometry::Path {
                        points: vec![(10, 90), (60, 110), (100, 90)],
                        width: 4,
                    },
                },
            ],
            instances: vec![LayoutInstance {
                name: "leaf".to_string(),
                cell: "LEAF".to_string(),
                origin: (100, 20),
                transform: Transform::R90,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        LayoutScene::build(
            &Layout {
                name: "chip".to_string(),
                dbu_in_meters: 1e-9,
                top: "TOP".to_string(),
                cells,
            },
            "TOP",
            Viewport::new(260.0, 200.0, 2.0, 20.0, 190.0),
        )
    }

    #[test]
    fn draw_lists_are_deterministic() {
        assert_eq!(
            schematic_draw_list(&schematic_fixture()),
            schematic_draw_list(&schematic_fixture())
        );
        assert_eq!(
            layout_draw_list(&layout_fixture()),
            layout_draw_list(&layout_fixture())
        );
    }

    #[test]
    fn schematic_draw_list_matches_golden() {
        let json = schematic_draw_list(&schematic_fixture()).to_json();
        check_golden("schematic_scene.json", &json).expect("schematic golden");
    }

    #[test]
    fn layout_draw_list_matches_golden() {
        let json = layout_draw_list(&layout_fixture()).to_json();
        check_golden("layout_scene.json", &json).expect("layout golden");
    }

    fn primitive_color(list: &DrawList, label_suffix: &str) -> u32 {
        list.primitives()
            .iter()
            .find_map(|primitive| match primitive {
                DrawPrimitive::Rect { color, label, .. }
                | DrawPrimitive::Polygon { color, label, .. }
                | DrawPrimitive::Polyline { color, label, .. }
                    if label.ends_with(label_suffix) =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no primitive labelled *{label_suffix}"))
    }

    #[test]
    fn display_resources_recolor_only_matching_shapes() {
        use icstudio_pdk::DisplayCodec;
        let scene = layout_fixture();
        let resources = DisplayCodec::deserialize(
            "ICSTUDIO_DISPLAY\t1\n\
             layer\t1\t0\tmetal1:drawing\t255\t0\t128\tsolid\tfalse\t0\n\
             layer\t10\t2\tpoly:drawing\t1\t2\t3\tsolid\tfalse\t10\n",
        )
        .expect("fixture display resources");

        let list = layout_draw_list_with_display(&scene, Some(&resources));
        // Matched pairs take the file colour, unmatched pairs the token.
        assert_eq!(primitive_color(&list, "1/0"), 0xff0080);
        assert_eq!(primitive_color(&list, "10/2"), 0x010203);
        assert_eq!(primitive_color(&list, "3/1"), layer_color(3, 1));
        assert_eq!(layer_display_name(Some(&resources), 1, 0), "metal1:drawing");
        assert_eq!(layer_display_name(Some(&resources), 10, 2), "poly:drawing");

        // Absent resources (and absent entries) keep the token cycle and
        // the synthesized name, so the golden list is unchanged.
        assert_eq!(
            layer_display_name(Some(&resources), 3, 1),
            "layer3:datatype1"
        );
        assert_eq!(layer_display_name(None, 1, 0), "layer1:datatype0");
        assert_eq!(
            layout_draw_list(&scene),
            layout_draw_list_with_display(&scene, None)
        );
        assert_eq!(
            primitive_color(&layout_draw_list(&scene), "1/0"),
            layer_color(1, 0)
        );
    }

    #[test]
    fn synthesized_display_resources_name_every_layout_pair() {
        let shape = |layer: u16, datatype: u16| LayoutShape {
            layer,
            datatype,
            geometry: Geometry::Rectangle(LayoutRect::new(0, 0, 10, 10).unwrap()),
        };
        let mut cells = BTreeMap::new();
        cells.insert(
            "TOP".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "TOP".to_string(),
                shapes: vec![shape(1, 0), shape(1, 0), shape(3, 1)],
                instances: Vec::new(),
            },
        );
        cells.insert(
            "LEAF".to_string(),
            LayoutCell {
                labels: Vec::new(),
                name: "LEAF".to_string(),
                shapes: vec![shape(10, 2)],
                instances: Vec::new(),
            },
        );
        let layout = Layout {
            name: "chip".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };

        let resources = synthesized_display_resources(&layout);
        resources
            .validate()
            .expect("synthesized resources validate");
        // The duplicate (1, 0) shape collapses to one distinct pair.
        assert_eq!(resources.len(), 3);
        let mut names = Vec::new();
        for (layer, datatype) in [(1, 0), (3, 1), (10, 2)] {
            let display = resources
                .get(i32::from(layer), i32::from(datatype))
                .unwrap_or_else(|| panic!("pair {layer}/{datatype} synthesized"));
            assert_eq!(display.name, synthesized_display_name(layer, datatype));
            assert_eq!(display.name, format!("layer{layer}:datatype{datatype}"));
            names.push(display.name.clone());
        }
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 3, "every pair gets a distinct name");
        assert_eq!(resources, synthesized_display_resources(&layout));
    }

    #[test]
    fn lef_layer_names_exact_pairs_skip_masterslice_and_count_cut() {
        let library = icstudio_project::parse_lef(
            "VERSION 5.8 ;\n\
             UNITS\n\
               DATABASE MICRONS 1000 ;\n\
             END UNITS\n\
             LAYER metal1\n\
               TYPE ROUTING ;\n\
             END metal1\n\
             LAYER via1\n\
               TYPE CUT ;\n\
             END via1\n\
             LAYER OVERLAP\n\
               TYPE MASTERSLICE ;\n\
             END OVERLAP\n\
             LAYER metal2\n\
               TYPE ROUTING ;\n\
             END metal2\n\
             END LIBRARY\n",
        )
        .expect("parse LEF fixture");

        // Included order: metal1 (1, 0), via1 CUT (2, 1), metal2 (3, 2);
        // the interleaved MASTERSLICE layer is excluded before indexing,
        // so it consumes no pair. Values carry the canonical
        // `to_technology` purposes: routing `drawing`, cut `cut`.
        let expected: BTreeMap<(u16, u16), (String, String)> = [
            ((1, 0), ("metal1".to_string(), "drawing".to_string())),
            ((2, 1), ("via1".to_string(), "cut".to_string())),
            ((3, 2), ("metal2".to_string(), "drawing".to_string())),
        ]
        .into_iter()
        .collect();
        assert_eq!(lef_layer_names_exact_pairs(&library), expected);
    }

    #[test]
    fn layer_display_name_with_lef_applies_display_then_lef_then_synthesized() {
        use icstudio_pdk::DisplayCodec;
        let resources = DisplayCodec::deserialize(
            "ICSTUDIO_DISPLAY\t1\n\
             layer\t1\t0\tcustom:drawing\t255\t0\t128\tsolid\tfalse\t0\n",
        )
        .expect("fixture display resources");
        let lef_names: BTreeMap<(u16, u16), (String, String)> = [
            ((1, 0), ("metal1".to_string(), "drawing".to_string())),
            ((2, 1), ("via1".to_string(), "cut".to_string())),
            ((3, 2), ("metal2".to_string(), "drawing".to_string())),
        ]
        .into_iter()
        .collect();

        // Display resources win (name and purpose suffix theirs) over LEF.
        assert_eq!(
            layer_display_name_with_lef(Some(&resources), &lef_names, 1, 0),
            "custom:drawing"
        );
        // LEF exact pairs render `name:purpose` where display resources
        // do not map (CUT included, with its `cut` purpose).
        assert_eq!(
            layer_display_name_with_lef(Some(&resources), &lef_names, 2, 1),
            "via1:cut"
        );
        assert_eq!(
            layer_display_name_with_lef(Some(&resources), &lef_names, 3, 2),
            "metal2:drawing"
        );
        assert_eq!(
            layer_display_name_with_lef(None, &lef_names, 1, 0),
            "metal1:drawing"
        );
        // Foreign and wrong-datatype pairs keep synthesized names.
        assert_eq!(
            layer_display_name_with_lef(Some(&resources), &lef_names, 68, 20),
            "layer68:datatype20"
        );
        assert_eq!(
            layer_display_name_with_lef(Some(&resources), &lef_names, 3, 1),
            "layer3:datatype1"
        );
        // An empty LEF map reproduces the display-or-synthesized leg exactly.
        for pair in [(1, 0), (2, 1), (68, 20)] {
            assert_eq!(
                layer_display_name_with_lef(Some(&resources), &BTreeMap::new(), pair.0, pair.1),
                layer_display_name(Some(&resources), pair.0, pair.1)
            );
            assert_eq!(
                layer_display_name_with_lef(None, &BTreeMap::new(), pair.0, pair.1),
                layer_display_name(None, pair.0, pair.1)
            );
        }
    }

    #[test]
    fn graphical_wire_and_label_appear_in_the_draw_list() {
        use icstudio_schematic::{NetLabel, PinRef, Wire};
        let pin = |instance: &str, index: usize| PinRef {
            instance: instance.to_string(),
            pin: index,
        };
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["in".into(), "".into()],
            "1k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["".into(), "out".into()],
            "2k",
        )
        .expect("R2");
        let schematic = Schematic::new("wired")
            .expect("schematic")
            .with_port("out")
            .expect("port out")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
            .with_position("R1", (0, 0))
            .expect("position R1")
            .with_position("R2", (400, 100))
            .expect("position R2")
            .with_wire(Wire {
                from: pin("R1", 1),
                to: pin("R2", 0),
                via: Vec::new(),
            })
            .expect("wire")
            .with_label(NetLabel {
                net: "out".to_string(),
                position: (150, 100),
            })
            .expect("label");
        let scene = SchematicScene::layout(&schematic);
        let list = schematic_draw_list(&scene);

        // The graphical wire paints as segment polylines labelled wire_0.
        let wire_polylines: Vec<&DrawPrimitive> = list
            .primitives()
            .iter()
            .filter(|primitive| {
                matches!(primitive, DrawPrimitive::Polyline { label, .. } if label == "wire_0")
            })
            .collect();
        assert_eq!(wire_polylines.len(), 3, "{wire_polylines:?}");
        // The label paints as text carrying the net name at its anchor.
        let label_texts: Vec<&DrawPrimitive> = list
            .primitives()
            .iter()
            .filter(
                |primitive| matches!(primitive, DrawPrimitive::Text { text, .. } if text == "out"),
            )
            .collect();
        assert_eq!(label_texts.len(), 1, "{label_texts:?}");
        assert!(matches!(
            label_texts[0],
            DrawPrimitive::Text { x, y, .. }
                if *x == label_position_x() && *y == label_position_y()
        ));
        let json = list.to_json();
        assert!(json.contains("\"label\":\"wire_0\""), "{json}");
        assert!(json.contains("\"text\":\"out\""), "{json}");
    }

    #[test]
    fn bound_filled_stored_rect_paints_as_a_filled_primitive() {
        let x1 = Instance::subcircuit("X1", "invcell", vec!["a".to_string(), "y".to_string()])
            .expect("X1");
        let schematic = Schematic::new("bound")
            .expect("schematic")
            .with_instance(x1)
            .expect("add X1");
        let symbol = Symbol::new("invcell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (0, 0), 100, PinShape::Line).expect("Y"),
            )
            .expect("add Y")
            .with_shape(SymbolShape::Rect {
                a: (-100, -100),
                b: (300, 200),
                filled: true,
            })
            .expect("rect");
        let bound = BTreeMap::from([("X1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        let list = schematic_draw_list(&scene);
        assert!(
            list.primitives().iter().any(|primitive| {
                matches!(primitive, DrawPrimitive::Rect { label, .. } if label == "X1 symbol 0 rect")
            }),
            "filled stored rect missing from draw list: {:?}",
            list.primitives(),
        );
    }

    #[test]
    fn bound_diagonal_stored_line_paints_as_a_polyline_segment() {
        // A diagonal stored line is a scene `Line` segment; the
        // draw list paints it as a two-point polyline between the
        // mapped endpoints instead of falling back to the glyph.
        // The 640x288 extent scaled into the first grid slot is
        // 0.25 with no inset, so (0,0)-(100,100) maps to
        // (49,71)-(74,46).
        let x1 = Instance::subcircuit("X1", "invcell", vec!["a".to_string(), "y".to_string()])
            .expect("X1");
        let schematic = Schematic::new("bounddiag")
            .expect("schematic")
            .with_instance(x1)
            .expect("add X1");
        let symbol = Symbol::new("invcell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, -100), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_shape(SymbolShape::Rect {
                a: (-100, -100),
                b: (540, 188),
                filled: false,
            })
            .expect("rect")
            .with_shape(SymbolShape::Line {
                a: (0, 0),
                b: (100, 100),
            })
            .expect("diagonal");
        let bound = BTreeMap::from([("X1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        assert!(
            scene.instance("X1").expect("X1").uses_stored_symbol(),
            "diagonal stored symbol fell back to the glyph"
        );
        let list = schematic_draw_list(&scene);
        let margin = crate::schematic_scene::MARGIN;
        assert!(
            list.primitives().iter().any(|primitive| {
                matches!(
                    primitive,
                    DrawPrimitive::Polyline { points, width, color, label }
                        if points.as_slice()
                            == [
                                (margin + 25.0, margin + 47.0),
                                (margin + 50.0, margin + 22.0),
                            ]
                            && *width == 1.0
                            && *color == SCHEMATIC_SYMBOL_COLOR
                            && label == "X1 symbol 1 line"
                )
            }),
            "diagonal segment polyline missing from draw list: {:?}",
            list.primitives(),
        );
    }

    #[test]
    fn bound_stored_text_paints_as_a_text_primitive() {
        // The stored text at (0,0) in the 640x288 fixture extent
        // maps to (49,71) at the same 0.25 scale as the diagonal
        // fixture. It paints as a text primitive at that (top-left)
        // position carrying the string verbatim in the plain-text
        // colour; the primitive has no size field, so size is the
        // canvas consumer's fixed caption (see the match arm).
        let x1 = Instance::subcircuit("X1", "invcell", vec!["a".to_string(), "y".to_string()])
            .expect("X1");
        let schematic = Schematic::new("boundtext")
            .expect("schematic")
            .with_instance(x1)
            .expect("add X1");
        let symbol = Symbol::new("invcell")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 100), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new("Y", PinDirection::Output, (400, -100), 100, PinShape::Line)
                    .expect("Y"),
            )
            .expect("add Y")
            .with_shape(SymbolShape::Rect {
                a: (-100, -100),
                b: (540, 188),
                filled: false,
            })
            .expect("rect")
            .with_shape(SymbolShape::Text {
                position: (0, 0),
                text: "hi".to_string(),
            })
            .expect("text");
        let bound = BTreeMap::from([("X1".to_string(), symbol)]);
        let scene = SchematicScene::layout_with_bound_symbols(&schematic, &BTreeMap::new(), &bound);
        assert!(
            scene.instance("X1").expect("X1").uses_stored_symbol(),
            "stored text symbol fell back to the glyph"
        );
        let list = schematic_draw_list(&scene);
        let margin = crate::schematic_scene::MARGIN;
        assert!(
            list.primitives().iter().any(|primitive| {
                matches!(
                    primitive,
                    DrawPrimitive::Text { x, y, text, color }
                        if *x == margin + 25.0
                            && *y == margin + 47.0
                            && text == "hi"
                            && *color == TEXT_COLOR
                )
            }),
            "stored text primitive missing from draw list: {:?}",
            list.primitives(),
        );
        // The rect graphic of the same symbol still paints.
        assert!(
            list.primitives().iter().any(|primitive| {
                matches!(primitive, DrawPrimitive::Polyline { label, .. } if label == "X1 symbol 0 rect")
            }),
            "stored rect missing from draw list: {:?}",
            list.primitives(),
        );
    }

    fn label_position_x() -> f32 {
        crate::schematic_scene::MARGIN + 150.0
    }

    fn label_position_y() -> f32 {
        crate::schematic_scene::MARGIN + 100.0
    }

    #[test]
    fn bus_glyph_appears_in_the_draw_list() {
        let x1 = Instance::subcircuit(
            "X1",
            "buscell",
            vec![
                "data[3]".to_string(),
                "data[2]".to_string(),
                "data[1]".to_string(),
                "data[0]".to_string(),
            ],
        )
        .expect("X1");
        let schematic = Schematic::new("busdraw")
            .expect("schematic")
            .with_instance(x1)
            .expect("add X1");
        let scene = SchematicScene::layout(&schematic);
        let glyph = scene.bus_glyphs().first().expect("one bus glyph");
        let list = schematic_draw_list(&scene);

        let bars: Vec<&DrawPrimitive> = list
            .primitives()
            .iter()
            .filter(|primitive| {
                matches!(primitive, DrawPrimitive::Rect { label, .. } if label == "data[3:0]")
            })
            .collect();
        assert_eq!(bars.len(), 1, "{bars:?}");
        let rect = glyph.rect();
        assert!(matches!(
            bars[0],
            DrawPrimitive::Rect { x, y, width, height, color, .. }
                if *x == rect.x
                    && *y == rect.y
                    && *width == rect.width
                    && *height == rect.height
                    && *color == SCHEMATIC_BUS_COLOR
        ));
        assert_eq!(
            SCHEMATIC_BUS_COLOR,
            crate::design_system::LIGHT_PALETTE.pin,
            "bus bars take the design-system pin token"
        );

        let labels: Vec<&DrawPrimitive> = list
            .primitives()
            .iter()
            .filter(|primitive| {
                matches!(primitive, DrawPrimitive::Text { text, .. } if text == "data[3:0]")
            })
            .collect();
        assert_eq!(labels.len(), 1, "{labels:?}");
        let position = glyph.label_position();
        assert!(matches!(
            labels[0],
            DrawPrimitive::Text { x, y, color, .. }
                if *x == position.x && *y == position.y && *color == TEXT_COLOR
        ));

        let json = list.to_json();
        assert!(json.contains("\"kind\":\"rect\""), "{json}");
        assert!(json.contains("\"label\":\"data[3:0]\""), "{json}");
        assert!(json.contains("\"text\":\"data[3:0]\""), "{json}");
    }

    #[test]
    fn flight_lines_paint_as_dashed_polylines_on_top_of_the_shapes() {
        // Three rectangles under the instance named `out`: centres at
        // (105, 5), (125, 5), (145, 5) in the identity viewport.
        let rect = |min_x: i64| LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(LayoutRect::new(min_x, 0, min_x + 10, 10).unwrap()),
        };
        let leaf = LayoutCell {
            labels: Vec::new(),
            name: "LEAF".to_string(),
            shapes: vec![rect(0), rect(20), rect(40)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: Vec::new(),
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (100, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        let scene = LayoutScene::build(
            &Layout {
                name: "chip".to_string(),
                dbu_in_meters: 1e-9,
                top: "TOP".to_string(),
                cells,
            },
            "TOP",
            Viewport::identity(500.0, 100.0),
        );

        let lines = scene.flight_lines("out");
        assert_eq!(lines.len(), 2);
        let list = layout_draw_list_with_flight_lines(&scene, &lines, FLIGHT_LINE_COLOR);

        // Base list first (title text + 3 shapes), then four dashes: two
        // per 20px line (6px dash, 4px gap).
        let base_len = layout_draw_list(&scene).primitives().len();
        assert_eq!(base_len, 4);
        let dashes: Vec<&DrawPrimitive> = list.primitives()[base_len..].iter().collect();
        assert_eq!(dashes.len(), 4, "{dashes:?}");
        assert_eq!(
            FLIGHT_LINE_COLOR,
            crate::design_system::LIGHT_PALETTE.probe,
            "flight dashes take the design-system probe token"
        );
        assert!(matches!(
            dashes[0],
            DrawPrimitive::Polyline { points, width, color, label }
                if points.as_slice() == [(105.0, 95.0), (111.0, 95.0)]
                    && *width == FLIGHT_LINE_WIDTH
                    && *color == FLIGHT_LINE_COLOR
                    && label == "flight out"
        ));
        let json = list.to_json();
        assert!(json.contains("\"label\":\"flight out\""), "{json}");

        // Nothing probed: no lines, and the snapshot is the base list.
        assert_eq!(
            layout_draw_list_with_flight_lines(&scene, &[], FLIGHT_LINE_COLOR),
            layout_draw_list(&scene)
        );
    }

    #[test]
    fn golden_mismatch_is_reported_with_the_first_differing_line() {
        let expected = "{\n  \"width\": 1.0000\n}\n";
        let actual = "{\n  \"width\": 2.0000\n}\n";
        let error = compare_golden_text(Path::new("golden.json"), expected, actual)
            .expect_err("mismatch must fail");
        assert!(error.contains("line 2"), "{error}");
        assert!(error.contains("ICSTUDIO_UPDATE_GOLDEN=1"), "{error}");
    }

    #[test]
    fn primitives_serialize_with_fixed_keys_and_escaped_text() {
        let mut list = DrawList::new(10.0, 20.0);
        list.push(DrawPrimitive::Rect {
            x: 1.5,
            y: -0.0,
            width: 3.0,
            height: 4.25,
            color: 0x2563eb,
            label: "a \"quoted\"\nlabel".to_string(),
        });
        list.push(DrawPrimitive::Text {
            x: 0.0,
            y: 0.0,
            text: "plain".to_string(),
            color: TEXT_COLOR,
        });
        let json = list.to_json();
        assert!(json.contains("\"x\":1.5000"), "{json}");
        assert!(json.contains("\"y\":0.0000"), "{json}");
        assert!(json.contains("\"color\":\"#2563eb\""), "{json}");
        assert!(json.contains("a \\\"quoted\\\"\\nlabel"), "{json}");
        assert!(json.ends_with("]\n}\n"), "{json}");
    }
}
