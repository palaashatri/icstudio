//! Symbol intermediate representation: ordered pins and graphics on a grid.
//!
//! # Coordinates
//!
//! Coordinates are integer database units in a right-handed plane: +x is
//! right and +y is up. Magnitudes are bounded by [`MAX_COORDINATE`] so that
//! geometry arithmetic cannot overflow. A pin's `position` is its electrical
//! connection point (where a wire attaches); the pin body extends `length`
//! units in +x, so its body end is [`SymbolPin::endpoint`]. Every pin position
//! is a multiple of [`SYMBOL_GRID`] on both axes.
//!
//! # Ordering
//!
//! Pins are stored in declaration order. That order is the terminal order a
//! schematic [`Instance`](crate::Instance) binds to (see
//! [`Symbol::bind_instance`]). Shapes are stored in drawing order.

use std::collections::BTreeSet;
use std::fmt;

use crate::ir::validate_name;

/// Pin attachment grid, in database units. Pin positions are multiples of it.
pub const SYMBOL_GRID: i64 = 50;

/// Largest accepted coordinate magnitude on either axis.
pub const MAX_COORDINATE: i64 = 1_000_000_000;

/// Maximum number of pins in one symbol.
pub const MAX_PINS: usize = 1024;

/// Maximum number of graphic shapes in one symbol.
pub const MAX_SHAPES: usize = 4096;

/// Maximum pin-name length, in characters.
pub const MAX_PIN_NAME_CHARS: usize = 128;

/// Maximum pin length, in database units.
pub const MAX_PIN_LENGTH: i64 = 10_000;

/// Maximum text-shape length, in characters.
pub const MAX_TEXT_CHARS: usize = 1024;

/// Symbol IR, codec, store, patch, or binding error with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolError(pub String);

impl fmt::Display for SymbolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SymbolError {}

/// The electrical direction of a pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PinDirection {
    Input,
    Output,
    Bidirectional,
    Passive,
    Power,
}

impl PinDirection {
    /// Every direction, in durable text order.
    pub const ALL: [PinDirection; 5] = [
        PinDirection::Input,
        PinDirection::Output,
        PinDirection::Bidirectional,
        PinDirection::Passive,
        PinDirection::Power,
    ];

    /// Stable lowercase text form used by the codec.
    pub fn text(self) -> &'static str {
        match self {
            PinDirection::Input => "input",
            PinDirection::Output => "output",
            PinDirection::Bidirectional => "bidirectional",
            PinDirection::Passive => "passive",
            PinDirection::Power => "power",
        }
    }

    /// Parses the text form produced by [`PinDirection::text`].
    pub fn parse(text: &str) -> Result<Self, SymbolError> {
        match text {
            "input" => Ok(PinDirection::Input),
            "output" => Ok(PinDirection::Output),
            "bidirectional" => Ok(PinDirection::Bidirectional),
            "passive" => Ok(PinDirection::Passive),
            "power" => Ok(PinDirection::Power),
            other => Err(SymbolError(format!("unknown pin direction '{other}'"))),
        }
    }
}

impl From<icstudio_pdk::TerminalDirection> for PinDirection {
    fn from(direction: icstudio_pdk::TerminalDirection) -> Self {
        match direction {
            icstudio_pdk::TerminalDirection::Input => PinDirection::Input,
            icstudio_pdk::TerminalDirection::Output => PinDirection::Output,
            icstudio_pdk::TerminalDirection::Bidirectional => PinDirection::Bidirectional,
            icstudio_pdk::TerminalDirection::Passive => PinDirection::Passive,
            icstudio_pdk::TerminalDirection::Power => PinDirection::Power,
        }
    }
}

/// The graphic decoration drawn at a pin's body end.
///
/// * `Line` is a plain pin.
/// * `Inverted` adds an inversion bubble.
/// * `Clock` adds a clock wedge.
/// * `InvertedClock` combines both.
/// * `NonLogic` marks a non-logic (analog) pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PinShape {
    Line,
    Inverted,
    Clock,
    InvertedClock,
    NonLogic,
}

impl PinShape {
    /// Every shape, in durable text order.
    pub const ALL: [PinShape; 5] = [
        PinShape::Line,
        PinShape::Inverted,
        PinShape::Clock,
        PinShape::InvertedClock,
        PinShape::NonLogic,
    ];

    /// Stable lowercase text form used by the codec.
    pub fn text(self) -> &'static str {
        match self {
            PinShape::Line => "line",
            PinShape::Inverted => "inverted",
            PinShape::Clock => "clock",
            PinShape::InvertedClock => "inverted_clock",
            PinShape::NonLogic => "non_logic",
        }
    }

    /// Parses the text form produced by [`PinShape::text`].
    pub fn parse(text: &str) -> Result<Self, SymbolError> {
        match text {
            "line" => Ok(PinShape::Line),
            "inverted" => Ok(PinShape::Inverted),
            "clock" => Ok(PinShape::Clock),
            "inverted_clock" => Ok(PinShape::InvertedClock),
            "non_logic" => Ok(PinShape::NonLogic),
            other => Err(SymbolError(format!("unknown pin shape '{other}'"))),
        }
    }
}

/// One ordered pin of a symbol.
///
/// `position` is the electrical connection point; the body extends `length`
/// units in +x. Pin names are unique inside a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolPin {
    name: String,
    direction: PinDirection,
    position: (i64, i64),
    length: i64,
    shape: PinShape,
}

impl SymbolPin {
    /// A validated pin.
    pub fn new(
        name: impl Into<String>,
        direction: PinDirection,
        position: (i64, i64),
        length: i64,
        shape: PinShape,
    ) -> Result<Self, SymbolError> {
        let pin = SymbolPin {
            name: name.into(),
            direction,
            position,
            length,
            shape,
        };
        pin.validate()?;
        Ok(pin)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn direction(&self) -> PinDirection {
        self.direction
    }

    pub fn position(&self) -> (i64, i64) {
        self.position
    }

    pub fn length(&self) -> i64 {
        self.length
    }

    pub fn shape(&self) -> PinShape {
        self.shape
    }

    /// The electrical connection point (the stored position).
    pub fn anchor(&self) -> (i64, i64) {
        self.position
    }

    /// The body end of the pin: anchor shifted `length` units in +x.
    pub fn endpoint(&self) -> (i64, i64) {
        (self.position.0 + self.length, self.position.1)
    }

    /// Re-checks the pin invariants (constructors already enforce them).
    pub fn validate(&self) -> Result<(), SymbolError> {
        validate_pin_name(&self.name)?;
        validate_grid_position("pin", &self.name, self.position)?;
        if self.length <= 0 || self.length > MAX_PIN_LENGTH {
            return Err(SymbolError(format!(
                "pin '{}' length {} is not in 1..={MAX_PIN_LENGTH}",
                self.name, self.length
            )));
        }
        Ok(())
    }

    /// Moves the anchor; the new position must be on the grid.
    pub(crate) fn set_position(&mut self, position: (i64, i64)) -> Result<(), SymbolError> {
        validate_grid_position("pin", &self.name, position)?;
        self.position = position;
        Ok(())
    }
}

/// An axis-aligned integer extent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    min: (i64, i64),
    max: (i64, i64),
}

impl Bounds {
    fn new(min: (i64, i64), max: (i64, i64)) -> Self {
        Bounds { min, max }
    }

    /// Lower-left corner.
    pub fn min(&self) -> (i64, i64) {
        self.min
    }

    /// Upper-right corner.
    pub fn max(&self) -> (i64, i64) {
        self.max
    }

    /// Width along x.
    pub fn width(&self) -> i64 {
        self.max.0 - self.min.0
    }

    /// Height along y.
    pub fn height(&self) -> i64 {
        self.max.1 - self.min.1
    }

    fn include(&mut self, point: (i64, i64)) {
        self.min = (self.min.0.min(point.0), self.min.1.min(point.1));
        self.max = (self.max.0.max(point.0), self.max.1.max(point.1));
    }
}

/// One graphic element of a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SymbolShape {
    /// A straight segment from `a` to `b`.
    Line { a: (i64, i64), b: (i64, i64) },
    /// An axis-aligned rectangle between opposite corners `a` and `b`.
    Rect {
        a: (i64, i64),
        b: (i64, i64),
        filled: bool,
    },
    /// A circle with a positive radius.
    Circle { center: (i64, i64), radius: i64 },
    /// A text label anchored at `position`.
    Text { position: (i64, i64), text: String },
}

impl SymbolShape {
    /// Re-checks the shape invariants.
    pub fn validate(&self) -> Result<(), SymbolError> {
        match self {
            SymbolShape::Line { a, b } => {
                validate_shape_coordinate("line start", *a)?;
                validate_shape_coordinate("line end", *b)?;
                if a == b {
                    return Err(SymbolError(
                        "line shape has identical start and end".to_string(),
                    ));
                }
            }
            SymbolShape::Rect { a, b, .. } => {
                validate_shape_coordinate("rectangle corner", *a)?;
                validate_shape_coordinate("rectangle corner", *b)?;
                if a == b {
                    return Err(SymbolError(
                        "rectangle shape has identical corners".to_string(),
                    ));
                }
            }
            SymbolShape::Circle { center, radius } => {
                validate_shape_coordinate("circle center", *center)?;
                if *radius <= 0 || *radius > MAX_COORDINATE {
                    return Err(SymbolError(format!(
                        "circle radius {radius} is not in 1..={MAX_COORDINATE}"
                    )));
                }
            }
            SymbolShape::Text { position, text } => {
                validate_shape_coordinate("text position", *position)?;
                if text.is_empty() {
                    return Err(SymbolError("text shape is empty".to_string()));
                }
                if text.chars().count() > MAX_TEXT_CHARS {
                    return Err(SymbolError(format!(
                        "text shape is longer than {MAX_TEXT_CHARS} characters"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Integer extent of the shape; text contributes its anchor point.
    pub fn bounds(&self) -> Bounds {
        match self {
            SymbolShape::Line { a, b } | SymbolShape::Rect { a, b, .. } => {
                Bounds::new((a.0.min(b.0), a.1.min(b.1)), (a.0.max(b.0), a.1.max(b.1)))
            }
            SymbolShape::Circle { center, radius } => Bounds::new(
                (center.0 - radius, center.1 - radius),
                (center.0 + radius, center.1 + radius),
            ),
            SymbolShape::Text { position, .. } => Bounds::new(*position, *position),
        }
    }
}

/// A named, revisioned symbol drawing with ordered pins and graphics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    name: String,
    revision: u64,
    pins: Vec<SymbolPin>,
    graphics: Vec<SymbolShape>,
}

impl Symbol {
    /// An empty symbol with a validated name and revision zero.
    pub fn new(name: impl Into<String>) -> Result<Self, SymbolError> {
        let name = name.into();
        validate_name("symbol", &name).map_err(|error| SymbolError(error.0))?;
        Ok(Symbol {
            name,
            revision: 0,
            pins: Vec::new(),
            graphics: Vec::new(),
        })
    }

    /// Sets the durable revision; only the store assigns revisions.
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Appends a validated pin; duplicate names are rejected.
    pub fn with_pin(mut self, pin: SymbolPin) -> Result<Self, SymbolError> {
        self.add_pin(pin)?;
        Ok(self)
    }

    /// Appends a validated shape.
    pub fn with_shape(mut self, shape: SymbolShape) -> Result<Self, SymbolError> {
        self.add_shape(shape)?;
        Ok(self)
    }

    fn add_pin(&mut self, pin: SymbolPin) -> Result<(), SymbolError> {
        pin.validate()?;
        if self
            .pins
            .iter()
            .any(|existing| existing.name() == pin.name())
        {
            return Err(SymbolError(format!(
                "pin '{}' already exists in symbol '{}'",
                pin.name(),
                self.name
            )));
        }
        if self.pins.len() >= MAX_PINS {
            return Err(SymbolError(format!(
                "symbol '{}' has more than {MAX_PINS} pins",
                self.name
            )));
        }
        self.pins.push(pin);
        Ok(())
    }

    fn add_shape(&mut self, shape: SymbolShape) -> Result<(), SymbolError> {
        shape.validate()?;
        if self.graphics.len() >= MAX_SHAPES {
            return Err(SymbolError(format!(
                "symbol '{}' has more than {MAX_SHAPES} shapes",
                self.name
            )));
        }
        self.graphics.push(shape);
        Ok(())
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn pins(&self) -> &[SymbolPin] {
        &self.pins
    }

    pub fn graphics(&self) -> &[SymbolShape] {
        &self.graphics
    }

    /// The pin named `name`, if any.
    pub fn pin(&self, name: &str) -> Option<&SymbolPin> {
        self.pins.iter().find(|pin| pin.name() == name)
    }

    /// The declaration index of the pin named `name`, if any.
    pub fn pin_index(&self, name: &str) -> Option<usize> {
        self.pins.iter().position(|pin| pin.name() == name)
    }

    /// Integer extent of the drawing: pin anchors and body ends plus shapes.
    pub fn bounds(&self) -> Option<Bounds> {
        let mut bounds: Option<Bounds> = None;
        for pin in &self.pins {
            include(&mut bounds, pin.anchor());
            include(&mut bounds, pin.endpoint());
        }
        for shape in &self.graphics {
            let shape_bounds = shape.bounds();
            include(&mut bounds, shape_bounds.min());
            include(&mut bounds, shape_bounds.max());
        }
        bounds
    }

    /// Re-checks the symbol invariants (constructors already enforce them).
    pub fn validate(&self) -> Result<(), SymbolError> {
        validate_name("symbol", &self.name).map_err(|error| SymbolError(error.0))?;
        if self.pins.len() > MAX_PINS {
            return Err(SymbolError(format!(
                "symbol '{}' has more than {MAX_PINS} pins",
                self.name
            )));
        }
        if self.graphics.len() > MAX_SHAPES {
            return Err(SymbolError(format!(
                "symbol '{}' has more than {MAX_SHAPES} shapes",
                self.name
            )));
        }
        let mut names = BTreeSet::new();
        for pin in &self.pins {
            pin.validate()?;
            if !names.insert(pin.name()) {
                return Err(SymbolError(format!(
                    "duplicate pin name '{}' in symbol '{}'",
                    pin.name(),
                    self.name
                )));
            }
        }
        for shape in &self.graphics {
            shape.validate()?;
        }
        Ok(())
    }

    /// Removes a pin, erroring when it does not exist.
    pub(crate) fn remove_pin(&mut self, name: &str) -> Result<(), SymbolError> {
        match self.pin_index(name) {
            Some(index) => {
                self.pins.remove(index);
                Ok(())
            }
            None => Err(SymbolError(format!(
                "pin '{name}' does not exist in symbol '{}'",
                self.name
            ))),
        }
    }

    /// Moves a pin anchor, erroring when the pin does not exist.
    pub(crate) fn move_pin(&mut self, name: &str, position: (i64, i64)) -> Result<(), SymbolError> {
        let index = self.pin_index(name).ok_or_else(|| {
            SymbolError(format!(
                "pin '{name}' does not exist in symbol '{}'",
                self.name
            ))
        })?;
        self.pins[index].set_position(position)
    }

    /// Removes the shape at `index`, erroring when it is out of range.
    pub(crate) fn remove_shape(&mut self, index: usize) -> Result<(), SymbolError> {
        if index >= self.graphics.len() {
            return Err(SymbolError(format!(
                "shape index {index} is out of range for symbol '{}' with {} shapes",
                self.name,
                self.graphics.len()
            )));
        }
        self.graphics.remove(index);
        Ok(())
    }

    /// Renames the symbol.
    pub(crate) fn rename(&mut self, name: &str) -> Result<(), SymbolError> {
        validate_name("symbol", name).map_err(|error| SymbolError(error.0))?;
        self.name = name.to_string();
        Ok(())
    }
}

/// Validates a pin name: 1..=[`MAX_PIN_NAME_CHARS`] printable characters.
pub(crate) fn validate_pin_name(name: &str) -> Result<(), SymbolError> {
    if name.is_empty() {
        return Err(SymbolError("pin name must not be empty".to_string()));
    }
    if name.chars().count() > MAX_PIN_NAME_CHARS {
        return Err(SymbolError(format!(
            "pin name '{name}' is longer than {MAX_PIN_NAME_CHARS} characters"
        )));
    }
    if let Some(character) = name.chars().find(|character| character.is_control()) {
        return Err(SymbolError(format!(
            "pin name '{name}' contains the control character {character:?}"
        )));
    }
    Ok(())
}

/// Validates a pin position: bounded and on the [`SYMBOL_GRID`].
pub(crate) fn validate_grid_position(
    what: &str,
    name: &str,
    position: (i64, i64),
) -> Result<(), SymbolError> {
    let (x, y) = position;
    for coordinate in [x, y] {
        if !(-MAX_COORDINATE..=MAX_COORDINATE).contains(&coordinate) {
            return Err(SymbolError(format!(
                "{what} '{name}' coordinate {coordinate} is outside ±{MAX_COORDINATE}"
            )));
        }
    }
    if x % SYMBOL_GRID != 0 || y % SYMBOL_GRID != 0 {
        return Err(SymbolError(format!(
            "{what} '{name}' position ({x}, {y}) is off the {SYMBOL_GRID}-unit grid"
        )));
    }
    Ok(())
}

fn validate_shape_coordinate(what: &str, point: (i64, i64)) -> Result<(), SymbolError> {
    let (x, y) = point;
    for coordinate in [x, y] {
        if !(-MAX_COORDINATE..=MAX_COORDINATE).contains(&coordinate) {
            return Err(SymbolError(format!(
                "{what} ({x}, {y}) is outside ±{MAX_COORDINATE}"
            )));
        }
    }
    Ok(())
}

/// Grows `bounds` so that it contains `point`.
fn include(bounds: &mut Option<Bounds>, point: (i64, i64)) {
    match bounds {
        Some(current) => current.include(point),
        None => *bounds = Some(Bounds::new(point, point)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_and_shape_text_round_trip() {
        for direction in PinDirection::ALL {
            assert_eq!(PinDirection::parse(direction.text()).unwrap(), direction);
        }
        for shape in PinShape::ALL {
            assert_eq!(PinShape::parse(shape.text()).unwrap(), shape);
        }
        assert!(PinDirection::parse("nope").is_err());
        assert!(PinShape::parse("nope").is_err());
    }

    #[test]
    fn pdk_terminal_direction_converts_to_pin_direction() {
        use icstudio_pdk::TerminalDirection;
        for (pdk_direction, expected) in [
            (TerminalDirection::Input, PinDirection::Input),
            (TerminalDirection::Output, PinDirection::Output),
            (
                TerminalDirection::Bidirectional,
                PinDirection::Bidirectional,
            ),
            (TerminalDirection::Passive, PinDirection::Passive),
            (TerminalDirection::Power, PinDirection::Power),
        ] {
            let converted = PinDirection::from(pdk_direction);
            assert_eq!(converted, expected);
            assert_eq!(converted.text(), pdk_direction.text());
        }
    }

    #[test]
    fn pin_endpoint_extends_along_positive_x() {
        let pin =
            SymbolPin::new("A", PinDirection::Input, (100, -50), 150, PinShape::Line).unwrap();
        assert_eq!(pin.anchor(), (100, -50));
        assert_eq!(pin.endpoint(), (250, -50));
    }
}
