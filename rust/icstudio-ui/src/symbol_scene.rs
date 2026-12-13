//! Pure symbol canvas scene: deterministic placement and hit testing for the
//! workbench symbol editor.
//!
//! This module deliberately contains no gpui types and performs no file
//! access, so the whole canvas model is unit-testable; the workbench only
//! paints what the scene describes.
//!
//! Symbol coordinates are integer database units on the [`SYMBOL_GRID`] with
//! +y up (see [`icstudio_schematic::Symbol`]). The scene maps them to canvas
//! coordinates (origin top-left, +y down) by flipping y and translating the
//! drawing so its extent starts at [`MARGIN`]. One database unit is one canvas
//! unit. Pins keep their declaration order and shapes their drawing order;
//! hit testing walks both lists from the end, so the most recently drawn
//! element wins, and pins win over shapes.
//!
//! [`SYMBOL_GRID`]: icstudio_schematic::SYMBOL_GRID

use icstudio_schematic::{PinDirection, PinShape, Symbol, SymbolShape};

/// Margin kept around the drawing, in canvas units.
pub const MARGIN: f32 = 24.0;
/// Gap between a pin body end and its label.
pub const LABEL_GAP: f32 = 6.0;
/// Estimated advance of one label character, in canvas units.
pub const LABEL_CHAR_WIDTH: f32 = 6.0;
/// Height of one pin label line.
pub const LABEL_HEIGHT: f32 = 12.0;
/// Width reserved for a pin direction glyph.
pub const GLYPH_WIDTH: f32 = 12.0;
/// Width reserved for a pin-shape decoration.
pub const DECORATION_WIDTH: f32 = 10.0;
/// Click tolerance around thin geometry, in canvas units.
pub const HIT_TOLERANCE: f32 = 5.0;

/// A point in canvas coordinates (origin at the canvas top-left, +y down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f32,
    /// Vertical coordinate.
    pub y: f32,
}

impl Point {
    /// Creates a point.
    pub const fn new(x: f32, y: f32) -> Self {
        Point { x, y }
    }
}

/// An axis-aligned rectangle in canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Width.
    pub width: f32,
    /// Height.
    pub height: f32,
}

impl Rect {
    /// The empty rectangle at the origin.
    pub const ZERO: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
    };

    /// Creates a rectangle from its origin and size.
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The rectangle spanned by two opposite corners, in any order.
    pub fn from_points(a: Point, b: Point) -> Self {
        Rect::new(
            a.x.min(b.x),
            a.y.min(b.y),
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        )
    }

    /// Right edge.
    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    /// Bottom edge.
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Whether the point lies inside the half-open rectangle
    /// `[x, right) x [y, bottom)`.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Grown by `amount` on every side.
    pub fn expanded(&self, amount: f32) -> Rect {
        Rect::new(
            self.x - amount,
            self.y - amount,
            self.width + 2.0 * amount,
            self.height + 2.0 * amount,
        )
    }

    /// Smallest rectangle containing both.
    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Rect::new(x, y, right - x, bottom - y)
    }
}

/// One clickable element of a symbol canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SymbolElement {
    /// A pin, by declaration index.
    Pin(usize),
    /// A graphic shape, by drawing index.
    Shape(usize),
}

/// The direction glyph drawn at a pin's electrical anchor.
///
/// Inputs point into the symbol body, outputs away from it, and the remaining
/// directions have their own neutral marks.
pub fn direction_glyph(direction: PinDirection) -> &'static str {
    match direction {
        PinDirection::Input => "\u{2192}",
        PinDirection::Output => "\u{2190}",
        PinDirection::Bidirectional => "\u{2194}",
        PinDirection::Passive => "\u{2013}",
        PinDirection::Power => "\u{2191}",
    }
}

/// The decoration drawn at a pin's body end for its graphic shape.
pub fn shape_decoration(shape: PinShape) -> &'static str {
    match shape {
        PinShape::Line => "",
        PinShape::Inverted => "o",
        PinShape::Clock => ">",
        PinShape::InvertedClock => "o>",
        PinShape::NonLogic => "\u{25c7}",
    }
}

/// One pin placed on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenePin {
    index: usize,
    name: String,
    direction: PinDirection,
    shape: PinShape,
    grid_position: (i64, i64),
    length: i64,
    anchor: Point,
    endpoint: Point,
    glyph: &'static str,
    glyph_position: Point,
    decoration: &'static str,
    decoration_position: Point,
    label: String,
    label_position: Point,
    hit_rect: Rect,
}

impl ScenePin {
    /// Declaration index in the symbol.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Pin name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Electrical direction.
    pub fn direction(&self) -> PinDirection {
        self.direction
    }

    /// Graphic shape decoration.
    pub fn shape(&self) -> PinShape {
        self.shape
    }

    /// Stored anchor in database units (the grid-enforced connection point).
    pub fn grid_position(&self) -> (i64, i64) {
        self.grid_position
    }

    /// Stored pin length in database units.
    pub fn length(&self) -> i64 {
        self.length
    }

    /// Electrical connection point in canvas coordinates.
    pub fn anchor(&self) -> Point {
        self.anchor
    }

    /// Body end in canvas coordinates.
    pub fn endpoint(&self) -> Point {
        self.endpoint
    }

    /// Direction glyph text.
    pub fn glyph(&self) -> &'static str {
        self.glyph
    }

    /// Top-left of the direction glyph.
    pub fn glyph_position(&self) -> Point {
        self.glyph_position
    }

    /// Shape decoration text.
    pub fn decoration(&self) -> &'static str {
        self.decoration
    }

    /// Top-left of the shape decoration.
    pub fn decoration_position(&self) -> Point {
        self.decoration_position
    }

    /// Pin label (the pin name).
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Top-left of the pin label.
    pub fn label_position(&self) -> Point {
        self.label_position
    }

    /// Clickable extent: the stub, the glyph, the decoration, and the label.
    pub fn hit_rect(&self) -> Rect {
        self.hit_rect
    }
}

/// Canvas geometry of one graphic shape.
#[derive(Debug, Clone, PartialEq)]
pub enum SceneShapeKind {
    /// A straight segment.
    Line {
        /// Segment start.
        a: Point,
        /// Segment end.
        b: Point,
    },
    /// An axis-aligned rectangle.
    Rect {
        /// One corner.
        a: Point,
        /// Opposite corner.
        b: Point,
        /// Whether the interior is filled.
        filled: bool,
    },
    /// A circle.
    Circle {
        /// Centre.
        center: Point,
        /// Radius in canvas units.
        radius: f32,
    },
    /// A text label anchored at its top-left.
    Text {
        /// Anchor.
        position: Point,
        /// Label text.
        text: String,
    },
}

impl SceneShapeKind {
    /// Integer extent of the shape in canvas coordinates.
    pub fn bounds(&self) -> Rect {
        match self {
            SceneShapeKind::Line { a, b } | SceneShapeKind::Rect { a, b, .. } => {
                Rect::from_points(*a, *b)
            }
            SceneShapeKind::Circle { center, radius } => Rect::new(
                center.x - radius,
                center.y - radius,
                radius * 2.0,
                radius * 2.0,
            ),
            SceneShapeKind::Text { position, text } => Rect::new(
                position.x,
                position.y,
                text.chars().count() as f32 * LABEL_CHAR_WIDTH,
                LABEL_HEIGHT,
            ),
        }
    }

    /// Whether the point hits the shape, using [`HIT_TOLERANCE`] for thin
    /// geometry and the exact interior for filled rectangles.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        match self {
            SceneShapeKind::Line { a, b } => distance_to_segment((x, y), *a, *b) <= HIT_TOLERANCE,
            SceneShapeKind::Rect { a, b, filled } => {
                let rect = Rect::from_points(*a, *b);
                if *filled {
                    return rect.contains(x, y);
                }
                if !rect.expanded(HIT_TOLERANCE).contains(x, y) {
                    return false;
                }
                (x - rect.x).abs() <= HIT_TOLERANCE
                    || (x - rect.right()).abs() <= HIT_TOLERANCE
                    || (y - rect.y).abs() <= HIT_TOLERANCE
                    || (y - rect.bottom()).abs() <= HIT_TOLERANCE
            }
            SceneShapeKind::Circle { center, radius } => {
                let distance = ((x - center.x).powi(2) + (y - center.y).powi(2)).sqrt();
                (distance - radius).abs() <= HIT_TOLERANCE
            }
            SceneShapeKind::Text { .. } => self.bounds().expanded(HIT_TOLERANCE).contains(x, y),
        }
    }
}

/// One graphic shape placed on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneShape {
    index: usize,
    kind: SceneShapeKind,
    description: String,
}

impl SceneShape {
    /// Drawing index in the symbol.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Canvas geometry.
    pub fn kind(&self) -> &SceneShapeKind {
        &self.kind
    }

    /// Extent in canvas coordinates.
    pub fn bounds(&self) -> Rect {
        self.kind.bounds()
    }

    /// Durable description used by the inspector and accessibility label.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Whether the point hits the shape.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.kind.contains(x, y)
    }
}

/// A fully laid-out symbol canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct SymbolScene {
    name: String,
    revision: u64,
    pins: Vec<ScenePin>,
    shapes: Vec<SceneShape>,
    bounds: Rect,
}

impl SymbolScene {
    /// Lays a symbol out deterministically.
    pub fn layout(symbol: &Symbol) -> Self {
        let (minimum, maximum) = world_extent(symbol);
        let map = |x: i64, y: i64| {
            Point::new(
                MARGIN + (x - minimum.0) as f32,
                MARGIN + (maximum.1 - y) as f32,
            )
        };

        let pins: Vec<ScenePin> = symbol
            .pins()
            .iter()
            .enumerate()
            .map(|(index, pin)| {
                let anchor = map(pin.position().0, pin.position().1);
                let endpoint = map(pin.endpoint().0, pin.endpoint().1);
                let label = pin.name().to_string();
                let glyph = direction_glyph(pin.direction());
                let decoration = shape_decoration(pin.shape());
                let glyph_position = Point::new(
                    anchor.x - GLYPH_WIDTH - LABEL_GAP,
                    anchor.y - LABEL_HEIGHT / 2.0,
                );
                let decoration_position =
                    Point::new(endpoint.x + LABEL_GAP, endpoint.y - LABEL_HEIGHT / 2.0);
                let label_position = Point::new(
                    decoration_position.x + DECORATION_WIDTH,
                    endpoint.y - LABEL_HEIGHT / 2.0,
                );
                let stub = Rect::new(
                    anchor.x.min(endpoint.x),
                    anchor.y - HIT_TOLERANCE,
                    (endpoint.x - anchor.x).abs(),
                    2.0 * HIT_TOLERANCE,
                );
                let hit_rect = stub
                    .union(&Rect::new(
                        glyph_position.x,
                        glyph_position.y,
                        GLYPH_WIDTH,
                        LABEL_HEIGHT,
                    ))
                    .union(&Rect::new(
                        decoration_position.x,
                        decoration_position.y,
                        DECORATION_WIDTH,
                        LABEL_HEIGHT,
                    ))
                    .union(&Rect::new(
                        label_position.x,
                        label_position.y,
                        label_width(&label),
                        LABEL_HEIGHT,
                    ));
                ScenePin {
                    index,
                    name: label.clone(),
                    direction: pin.direction(),
                    shape: pin.shape(),
                    grid_position: pin.position(),
                    length: pin.length(),
                    anchor,
                    endpoint,
                    glyph,
                    glyph_position,
                    decoration,
                    decoration_position,
                    label,
                    label_position,
                    hit_rect,
                }
            })
            .collect();

        let shapes: Vec<SceneShape> = symbol
            .graphics()
            .iter()
            .enumerate()
            .map(|(index, shape)| {
                let kind = match shape {
                    SymbolShape::Line { a, b } => SceneShapeKind::Line {
                        a: map(a.0, a.1),
                        b: map(b.0, b.1),
                    },
                    SymbolShape::Rect { a, b, filled } => SceneShapeKind::Rect {
                        a: map(a.0, a.1),
                        b: map(b.0, b.1),
                        filled: *filled,
                    },
                    SymbolShape::Circle { center, radius } => SceneShapeKind::Circle {
                        center: map(center.0, center.1),
                        radius: *radius as f32,
                    },
                    SymbolShape::Text { position, text } => SceneShapeKind::Text {
                        position: map(position.0, position.1),
                        text: text.clone(),
                    },
                };
                SceneShape {
                    index,
                    description: describe_shape(shape),
                    kind,
                }
            })
            .collect();

        let mut content: Option<Rect> = None;
        for pin in &pins {
            content = Some(match content {
                Some(current) => current.union(&pin.hit_rect),
                None => pin.hit_rect,
            });
        }
        for shape in &shapes {
            content = Some(match content {
                Some(current) => current.union(&shape.bounds()),
                None => shape.bounds(),
            });
        }
        let bounds = match content {
            Some(content) => content.expanded(MARGIN),
            None => Rect::new(0.0, 0.0, 2.0 * MARGIN, 2.0 * MARGIN),
        };

        SymbolScene {
            name: symbol.name().to_string(),
            revision: symbol.revision(),
            pins,
            shapes,
            bounds,
        }
    }

    /// Symbol name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Symbol revision the scene was laid out from.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Placed pins in declaration order.
    pub fn pins(&self) -> &[ScenePin] {
        &self.pins
    }

    /// Placed shapes in drawing order.
    pub fn shapes(&self) -> &[SceneShape] {
        &self.shapes
    }

    /// `true` when the symbol has no pins and no shapes.
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty() && self.shapes.is_empty()
    }

    /// Extent of every element plus the margin.
    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    /// One pin by declaration index.
    pub fn pin(&self, index: usize) -> Option<&ScenePin> {
        self.pins.get(index)
    }

    /// One shape by drawing index.
    pub fn shape(&self, index: usize) -> Option<&SceneShape> {
        self.shapes.get(index)
    }

    /// The topmost element at a canvas point.
    ///
    /// Pins are tested first and both lists are walked from the end, so the
    /// result is deterministic: the last drawn element wins, and a pin always
    /// wins over a shape beneath it.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<SymbolElement> {
        if let Some(pin) = self
            .pins
            .iter()
            .rev()
            .find(|pin| pin.hit_rect.contains(x, y))
        {
            return Some(SymbolElement::Pin(pin.index));
        }
        self.shapes
            .iter()
            .rev()
            .find(|shape| shape.contains(x, y))
            .map(|shape| SymbolElement::Shape(shape.index))
    }
}

/// Extent of the symbol drawing in database units, or the origin when empty.
fn world_extent(symbol: &Symbol) -> ((i64, i64), (i64, i64)) {
    let mut minimum = (i64::MAX, i64::MAX);
    let mut maximum = (i64::MIN, i64::MIN);
    let mut include = |point: (i64, i64)| {
        minimum = (minimum.0.min(point.0), minimum.1.min(point.1));
        maximum = (maximum.0.max(point.0), maximum.1.max(point.1));
    };
    for pin in symbol.pins() {
        include(pin.anchor());
        include(pin.endpoint());
    }
    for shape in symbol.graphics() {
        let bounds = shape.bounds();
        include(bounds.min());
        include(bounds.max());
    }
    if minimum.0 > maximum.0 {
        ((0, 0), (0, 0))
    } else {
        (minimum, maximum)
    }
}

/// Estimated width of a label, in canvas units.
fn label_width(label: &str) -> f32 {
    (label.chars().count() as f32 * LABEL_CHAR_WIDTH).max(LABEL_CHAR_WIDTH)
}

/// Durable one-line description of a shape, matching the codec vocabulary.
fn describe_shape(shape: &SymbolShape) -> String {
    match shape {
        SymbolShape::Line { a, b } => format!("line ({},{})-({},{})", a.0, a.1, b.0, b.1),
        SymbolShape::Rect { a, b, filled } => format!(
            "rect ({},{})-({},{}) {}",
            a.0,
            a.1,
            b.0,
            b.1,
            if *filled { "filled" } else { "outline" }
        ),
        SymbolShape::Circle { center, radius } => {
            format!("circle center ({},{}) r={radius}", center.0, center.1)
        }
        SymbolShape::Text { position, text } => {
            format!("text at ({},{}): {text}", position.0, position.1)
        }
    }
}

/// Distance from a point to a segment.
fn distance_to_segment(point: (f32, f32), a: Point, b: Point) -> f32 {
    let (px, py) = point;
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return ((px - a.x).powi(2) + (py - a.y).powi(2)).sqrt();
    }
    let t = (((px - a.x) * dx + (py - a.y) * dy) / length_squared).clamp(0.0, 1.0);
    let closest_x = a.x + t * dx;
    let closest_y = a.y + t * dy;
    ((px - closest_x).powi(2) + (py - closest_y).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_schematic::SymbolPin;

    /// Pin A at the origin, pin Y one grid row below, and a rectangle that
    /// overlaps A's stub so hit-test precedence is observable.
    fn fixture() -> Symbol {
        Symbol::new("inv")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 0), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new(
                    "Y",
                    PinDirection::Output,
                    (0, -100),
                    100,
                    PinShape::Inverted,
                )
                .expect("Y"),
            )
            .expect("add Y")
            .with_shape(SymbolShape::Rect {
                a: (-10, -10),
                b: (50, 10),
                filled: false,
            })
            .expect("rect")
            .with_shape(SymbolShape::Text {
                position: (120, -120),
                text: "out".to_string(),
            })
            .expect("text")
    }

    #[test]
    fn pin_geometry_keeps_lengths_and_flips_y() {
        let scene = SymbolScene::layout(&fixture());
        let a = scene.pin(0).expect("A");
        let y = scene.pin(1).expect("Y");
        assert_eq!(a.name(), "A");
        assert_eq!(a.grid_position(), (0, 0));
        assert_eq!(a.length(), 100);
        assert_eq!(a.anchor().y, a.endpoint().y);
        assert_eq!(a.endpoint().x - a.anchor().x, 100.0);
        // Y is below A in the symbol (-100 in y-up), so below on canvas too.
        assert!(y.anchor().y > a.anchor().y);
        assert_eq!(y.anchor().y - a.anchor().y, 100.0);
        // The rectangle reaches x=-10, so it is the leftmost content and its
        // left border lands exactly on the margin; A's anchor is 10 units in.
        assert_eq!(scene.shape(0).expect("rect").bounds().x, MARGIN);
        assert_eq!(a.anchor().x, MARGIN + 10.0);
    }

    #[test]
    fn bounds_contain_every_element_and_the_margin() {
        let scene = SymbolScene::layout(&fixture());
        let bounds = scene.bounds();
        assert!(bounds.x <= 0.0 && bounds.y <= 0.0);
        for pin in scene.pins() {
            for point in [pin.anchor(), pin.endpoint(), pin.label_position()] {
                assert!(
                    bounds.expanded(0.0).contains(point.x, point.y)
                        || bounds.contains(point.x, point.y),
                    "{point:?} escapes {bounds:?}"
                );
            }
        }
        for shape in scene.shapes() {
            let b = shape.bounds();
            assert!(b.x >= bounds.x && b.right() <= bounds.right());
            assert!(b.y >= bounds.y && b.bottom() <= bounds.bottom());
        }
        let empty = SymbolScene::layout(&Symbol::new("empty").expect("symbol"));
        assert!(empty.is_empty());
        assert_eq!(
            empty.bounds(),
            Rect::new(0.0, 0.0, 2.0 * MARGIN, 2.0 * MARGIN)
        );
    }

    #[test]
    fn hit_test_prefers_pins_then_recent_shapes() {
        let scene = SymbolScene::layout(&fixture());
        let a = scene.pin(0).expect("A");
        // A point on A's stub, inside the rectangle's x span but above its top.
        let on_stub = (a.anchor().x + 25.0, a.anchor().y);
        assert_eq!(
            scene.hit_test(on_stub.0, on_stub.1),
            Some(SymbolElement::Pin(0))
        );

        // The rectangle's bottom border is hit when no pin covers it.
        let rect = scene.shape(0).expect("rect");
        assert_eq!(
            scene.hit_test(rect.bounds().x + 5.0, rect.bounds().bottom() - 1.0),
            Some(SymbolElement::Shape(0))
        );
        // The text shape is hit inside its label box.
        let text = scene.shape(1).expect("text");
        assert_eq!(
            scene.hit_test(text.bounds().x + 1.0, text.bounds().y + 1.0),
            Some(SymbolElement::Shape(1))
        );
        assert_eq!(scene.hit_test(-1_000.0, -1_000.0), None);
    }

    #[test]
    fn layout_is_deterministic_and_preserves_declaration_order() {
        let symbol = fixture();
        let scene = SymbolScene::layout(&symbol);
        assert_eq!(scene, SymbolScene::layout(&symbol));
        let names: Vec<&str> = scene.pins().iter().map(ScenePin::name).collect();
        assert_eq!(names, ["A", "Y"]);
        let indices: Vec<usize> = scene.shapes().iter().map(SceneShape::index).collect();
        assert_eq!(indices, [0, 1]);
        assert_eq!(scene.name(), "inv");
        assert_eq!(scene.revision(), 0);
    }

    #[test]
    fn direction_and_shape_glyphs_are_total() {
        for direction in PinDirection::ALL {
            assert!(!direction_glyph(direction).is_empty());
        }
        for shape in PinShape::ALL {
            let _ = shape_decoration(shape);
        }
        assert_eq!(direction_glyph(PinDirection::Input), "\u{2192}");
        assert_eq!(direction_glyph(PinDirection::Output), "\u{2190}");
    }
}
