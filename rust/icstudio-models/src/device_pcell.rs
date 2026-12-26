//! Deterministic parametric device cells (PCells) over the structural
//! [`DevicePackage`].
//!
//! Every built-in cell implements [`PcellAbi`]:
//!
//! | Cell | Parameters |
//! |---|---|
//! | `nmos`, `pmos` | `w`, `l`, `fingers` (all required) |
//! | `resistor` | `w`, `l` required; `segments` optional (default `1`) |
//! | `capacitor` | `w`, `l` (both required) |
//!
//! Lengths are decimal numbers with an optional unit suffix: `u` for
//! micrometres (the default) or `n` for nanometres, for example `0.15u`,
//! `150n`, or `2`. They are converted *exactly* to integer database units with
//! the package's `dbu_per_micron`; a value that is not a whole number of
//! database units is rejected instead of rounded. Counts (`fingers`,
//! `segments`) are plain positive integers capped at [`MAX_FINGERS`] and
//! [`MAX_SEGMENTS`]. Unknown parameters are rejected by name.
//!
//! Layer numbers come from the structural package's technology through
//! [`PcellLayers::from_device_package`], never from hard-coded PDK values, and
//! the layout database unit follows `dbu_per_micron` as well.
//!
//! # MOSFET topology
//!
//! The device is drawn in one cell with the diffusion at the bottom-left of
//! the coordinate system and `fingers` poly stripes crossing it:
//!
//! - `l` is the gate length (poly stripe width, x) and `w` the channel width
//!   per finger (diffusion height, y).
//! - The source/drain regions between and beside the poly stripes are `2 l`
//!   wide (x); the poly extension beyond the diffusion is `l` on each side.
//! - One `min(l, w)` square contact sits in every source/drain region and one
//!   on every poly finger, each covered by a metal1 pad. Source/drain metal
//!   covers the whole region; the gate pad is exactly the gate contact.
//!
//! `pmos` has the same structural topology as `nmos`: the clean-room packages
//! declare no well or implant layer, so the polarity changes only the cell
//! name. A PDK data pack that adds such layers can extend the generator.
//!
//! # Resistor topology
//!
//! `segments` horizontal diffusion bodies of `l` by `w` are stacked with a gap
//! of `w`; metal1 links consecutive bodies at alternating ends (right end for
//! even indices, left for odd), and the two free ends get a contact plus a
//! metal1 terminal pad.
//!
//! # Capacitor topology
//!
//! A parallel-plate structural capacitor: a poly plate of `l` by `w` at the
//! origin and a diffusion plate of the same size shifted right by `l / 2`
//! (so `l` must be at least 2 database units). The overlap is the plate
//! length minus the offset. Each plate's exposed end carries a contact and a
//! metal1 terminal pad.

use std::collections::BTreeMap;
use std::fmt;

use icstudio_pdk::DevicePackage;
use icstudio_platform::evidence::fnv1a64;
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect, write_gds};

use crate::pcell::{PcellAbi, PcellError};

/// Largest `fingers` value a MOSFET PCell will generate.
pub const MAX_FINGERS: u32 = 64;
/// Largest `segments` value a resistor PCell will generate.
pub const MAX_SEGMENTS: u32 = 64;

// ---------------------------------------------------------------------------
// Layers
// ---------------------------------------------------------------------------

/// One GDS layer/datatype pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerPair {
    pub layer: u16,
    pub datatype: u16,
}

/// The layer/datatype pairs a device PCell draws on.
///
/// [`Self::from_device_package`] resolves them against the package's
/// technology: `diff/drawing`, `poly/drawing` and `metal1/drawing` are
/// required. A `contact/drawing` (or `licon/drawing`, `licon1/drawing`) layer
/// is used for contacts when the package declares one; the structural
/// clean-room packages do not, so they fall back to the package's
/// `metal1/pin` purpose as the documented structural contact marker. Real PDK
/// data packs can supply a proper contact layer without changing the cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcellLayers {
    /// Diffusion/active drawing layer.
    pub diff: LayerPair,
    /// Poly (gate) drawing layer.
    pub poly: LayerPair,
    /// Contact-cut layer.
    pub contact: LayerPair,
    /// Metal1 drawing layer.
    pub metal: LayerPair,
}

impl PcellLayers {
    /// Resolves the structural layers of `package`.
    pub fn from_device_package(package: &DevicePackage) -> Result<Self, PcellError> {
        let technology = package.technology();
        let lookup = |name: &str, purpose: &str| {
            technology.layer(name, purpose).map(|layer| LayerPair {
                layer: layer.gds_layer,
                datatype: layer.gds_datatype,
            })
        };
        let required = |name: &str, purpose: &str| {
            lookup(name, purpose).ok_or_else(|| {
                PcellError::new(
                    package.name(),
                    format!("device package has no '{name}/{purpose}' layer"),
                )
            })
        };
        let diff = required("diff", "drawing")?;
        let poly = required("poly", "drawing")?;
        let metal = required("metal1", "drawing")?;
        let contact = lookup("contact", "drawing")
            .or_else(|| lookup("licon", "drawing"))
            .or_else(|| lookup("licon1", "drawing"))
            .or_else(|| lookup("metal1", "pin"))
            .ok_or_else(|| {
                PcellError::new(
                    package.name(),
                    "device package has no contact layer and no metal1/pin fallback",
                )
            })?;
        Ok(PcellLayers {
            diff,
            poly,
            contact,
            metal,
        })
    }
}

// ---------------------------------------------------------------------------
// Parameter parsing
// ---------------------------------------------------------------------------

/// Rejects parameters outside `accepted`, naming the first unknown one in
/// sorted order.
fn check_parameter_names(
    pcell: &str,
    parameters: &BTreeMap<String, String>,
    accepted: &[&str],
) -> Result<(), PcellError> {
    for name in parameters.keys() {
        if !accepted.contains(&name.as_str()) {
            return Err(PcellError::invalid(
                pcell,
                name,
                format!(
                    "unknown parameter; accepted parameters: {}",
                    accepted.join(", ")
                ),
            ));
        }
    }
    Ok(())
}

/// A required parameter's text value.
fn required<'a>(
    pcell: &str,
    parameters: &'a BTreeMap<String, String>,
    name: &str,
) -> Result<&'a str, PcellError> {
    parameters
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| PcellError::missing(pcell, name))
}

/// Unit suffix of a length parameter.
#[derive(Clone, Copy)]
enum LengthUnit {
    Micrometre,
    Nanometre,
}

/// Exact decimal `(numerator, denominator)` of `text`: `digits` or
/// `digits.digits`, with a non-empty integer part.
fn decimal_parts(text: &str) -> Option<(u128, u128)> {
    let mut parts = text.split('.');
    let whole = parts.next()?;
    let fraction = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let fraction = fraction.unwrap_or("");
    if text.contains('.') && fraction.is_empty() {
        return None;
    }
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let mut numerator: u128 = 0;
    let mut denominator: u128 = 1;
    for byte in whole.bytes().chain(fraction.bytes()) {
        numerator = numerator
            .checked_mul(10)?
            .checked_add(u128::from(byte - b'0'))?;
    }
    for _ in fraction.bytes() {
        denominator = denominator.checked_mul(10)?;
    }
    Some((numerator, denominator))
}

/// Parses a positive length parameter into database units.
///
/// The value is exact: `1u` at 1000 dbu/um is 1000 dbu and `150n` is 150 dbu;
/// `0.0005u` is rejected because it is half a database unit.
fn parse_length(
    pcell: &str,
    parameter: &str,
    text: &str,
    dbu_per_micron: u64,
) -> Result<i64, PcellError> {
    let (digits, unit) = if let Some(rest) = text.strip_suffix('u') {
        (rest, LengthUnit::Micrometre)
    } else if let Some(rest) = text.strip_suffix('n') {
        (rest, LengthUnit::Nanometre)
    } else {
        (text, LengthUnit::Micrometre)
    };
    let (numerator, denominator) = decimal_parts(digits).ok_or_else(|| {
        PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is not a decimal length such as '1.5u' or '150n'"),
        )
    })?;
    let dbu_per_micron = u128::from(dbu_per_micron);
    let (numerator, denominator) = match unit {
        LengthUnit::Micrometre => (numerator.checked_mul(dbu_per_micron), Some(denominator)),
        LengthUnit::Nanometre => (
            numerator.checked_mul(dbu_per_micron),
            denominator.checked_mul(1000),
        ),
    };
    let (Some(numerator), Some(denominator)) = (numerator, denominator) else {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is too large to represent exactly"),
        ));
    };
    if numerator % denominator != 0 {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is not a whole number of database units at {dbu_per_micron} dbu/um"),
        ));
    }
    let dbu = numerator / denominator;
    if dbu == 0 {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            format!("must be positive, found '{text}'"),
        ));
    }
    i64::try_from(dbu).map_err(|_| {
        PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is too large for 64-bit database units"),
        )
    })
}

/// Parses a positive count parameter in `1..=max`.
fn parse_count(pcell: &str, parameter: &str, text: &str, max: u32) -> Result<u32, PcellError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is not a positive integer"),
        ));
    }
    let value: u32 = text.parse().map_err(|_| {
        PcellError::invalid(
            pcell,
            parameter,
            format!("'{text}' is too large; the maximum is {max}"),
        )
    })?;
    if value == 0 {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            "must be at least 1".to_string(),
        ));
    }
    if value > max {
        return Err(PcellError::invalid(
            pcell,
            parameter,
            format!("must be at most {max}, found {value}"),
        ));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// MOSFET
// ---------------------------------------------------------------------------

/// MOSFET polarity of a [`MosPcell`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MosPolarity {
    Nmos,
    Pmos,
}

impl MosPolarity {
    /// Stable lower-case name, also the PCell and cache name.
    pub fn name(self) -> &'static str {
        match self {
            MosPolarity::Nmos => "nmos",
            MosPolarity::Pmos => "pmos",
        }
    }
}

/// Parameterized MOSFET PCell (`w`, `l`, `fingers`).
///
/// See the module documentation for the exact topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MosPcell {
    polarity: MosPolarity,
    layers: PcellLayers,
    dbu_per_micron: u64,
}

impl MosPcell {
    /// A MOSFET PCell over `package`; the package must declare the matching
    /// `nmos`/`pmos` primitive device.
    pub fn new(polarity: MosPolarity, package: &DevicePackage) -> Result<Self, PcellError> {
        require_package_device(package, polarity.name())?;
        Ok(MosPcell {
            polarity,
            layers: PcellLayers::from_device_package(package)?,
            dbu_per_micron: package.technology().dbu_per_micron(),
        })
    }

    /// An n-channel MOSFET PCell.
    pub fn nmos(package: &DevicePackage) -> Result<Self, PcellError> {
        Self::new(MosPolarity::Nmos, package)
    }

    /// A p-channel MOSFET PCell.
    pub fn pmos(package: &DevicePackage) -> Result<Self, PcellError> {
        Self::new(MosPolarity::Pmos, package)
    }

    /// The device polarity.
    pub fn polarity(&self) -> MosPolarity {
        self.polarity
    }

    /// The resolved structural layers.
    pub fn layers(&self) -> &PcellLayers {
        &self.layers
    }

    /// Database units per micrometre of the source package.
    pub fn dbu_per_micron(&self) -> u64 {
        self.dbu_per_micron
    }

    fn dbu_in_meters(&self) -> f64 {
        1.0e-6 / self.dbu_per_micron as f64
    }
}

impl PcellAbi for MosPcell {
    fn name(&self) -> &str {
        self.polarity.name()
    }

    fn evaluate(&self, parameters: &BTreeMap<String, String>) -> Result<Layout, PcellError> {
        let pcell = self.name();
        check_parameter_names(pcell, parameters, &["w", "l", "fingers"])?;
        let w = parse_length(
            pcell,
            "w",
            required(pcell, parameters, "w")?,
            self.dbu_per_micron,
        )?;
        let l = parse_length(
            pcell,
            "l",
            required(pcell, parameters, "l")?,
            self.dbu_per_micron,
        )?;
        let fingers = parse_count(
            pcell,
            "fingers",
            required(pcell, parameters, "fingers")?,
            MAX_FINGERS,
        )?;
        mos_layout(pcell, self.layers, self.dbu_in_meters(), w, l, fingers)
    }
}

// ---------------------------------------------------------------------------
// Resistor
// ---------------------------------------------------------------------------

/// Parameterized resistor PCell (`w`, `l`, optional `segments`).
///
/// See the module documentation for the exact topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResistorPcell {
    layers: PcellLayers,
    dbu_per_micron: u64,
}

impl ResistorPcell {
    /// A resistor PCell over `package`; the package must declare a `res`
    /// primitive device.
    pub fn new(package: &DevicePackage) -> Result<Self, PcellError> {
        require_package_device(package, "res")?;
        Ok(ResistorPcell {
            layers: PcellLayers::from_device_package(package)?,
            dbu_per_micron: package.technology().dbu_per_micron(),
        })
    }

    /// The resolved structural layers.
    pub fn layers(&self) -> &PcellLayers {
        &self.layers
    }

    /// Database units per micrometre of the source package.
    pub fn dbu_per_micron(&self) -> u64 {
        self.dbu_per_micron
    }

    fn dbu_in_meters(&self) -> f64 {
        1.0e-6 / self.dbu_per_micron as f64
    }
}

impl PcellAbi for ResistorPcell {
    fn name(&self) -> &str {
        "resistor"
    }

    fn evaluate(&self, parameters: &BTreeMap<String, String>) -> Result<Layout, PcellError> {
        let pcell = self.name();
        check_parameter_names(pcell, parameters, &["w", "l", "segments"])?;
        let w = parse_length(
            pcell,
            "w",
            required(pcell, parameters, "w")?,
            self.dbu_per_micron,
        )?;
        let l = parse_length(
            pcell,
            "l",
            required(pcell, parameters, "l")?,
            self.dbu_per_micron,
        )?;
        let segments = match parameters.get("segments") {
            Some(text) => parse_count(pcell, "segments", text, MAX_SEGMENTS)?,
            None => 1,
        };
        resistor_layout(pcell, self.layers, self.dbu_in_meters(), w, l, segments)
    }
}

// ---------------------------------------------------------------------------
// Capacitor
// ---------------------------------------------------------------------------

/// Parameterized capacitor PCell (`w`, `l`).
///
/// See the module documentation for the exact topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacitorPcell {
    layers: PcellLayers,
    dbu_per_micron: u64,
}

impl CapacitorPcell {
    /// A capacitor PCell over `package`; the package must declare a `cap`
    /// primitive device.
    pub fn new(package: &DevicePackage) -> Result<Self, PcellError> {
        require_package_device(package, "cap")?;
        Ok(CapacitorPcell {
            layers: PcellLayers::from_device_package(package)?,
            dbu_per_micron: package.technology().dbu_per_micron(),
        })
    }

    /// The resolved structural layers.
    pub fn layers(&self) -> &PcellLayers {
        &self.layers
    }

    /// Database units per micrometre of the source package.
    pub fn dbu_per_micron(&self) -> u64 {
        self.dbu_per_micron
    }

    fn dbu_in_meters(&self) -> f64 {
        1.0e-6 / self.dbu_per_micron as f64
    }
}

impl PcellAbi for CapacitorPcell {
    fn name(&self) -> &str {
        "capacitor"
    }

    fn evaluate(&self, parameters: &BTreeMap<String, String>) -> Result<Layout, PcellError> {
        let pcell = self.name();
        check_parameter_names(pcell, parameters, &["w", "l"])?;
        let w = parse_length(
            pcell,
            "w",
            required(pcell, parameters, "w")?,
            self.dbu_per_micron,
        )?;
        let l = parse_length(
            pcell,
            "l",
            required(pcell, parameters, "l")?,
            self.dbu_per_micron,
        )?;
        capacitor_layout(pcell, self.layers, self.dbu_in_meters(), w, l)
    }
}

// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

/// Name-to-cell registry for PCell lookup.
///
/// Names are unique: registering a second cell under an existing name is an
/// error, and evaluating an unknown name reports the known names.
pub struct PcellRegistry {
    cells: BTreeMap<String, Box<dyn PcellAbi>>,
}

impl PcellRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        PcellRegistry {
            cells: BTreeMap::new(),
        }
    }

    /// The four built-in device PCells (`capacitor`, `nmos`, `pmos`,
    /// `resistor`) over `package`.
    pub fn from_device_package(package: &DevicePackage) -> Result<Self, PcellError> {
        let mut registry = Self::new();
        registry.register(MosPcell::nmos(package)?)?;
        registry.register(MosPcell::pmos(package)?)?;
        registry.register(ResistorPcell::new(package)?)?;
        registry.register(CapacitorPcell::new(package)?)?;
        Ok(registry)
    }

    /// Adds a cell, rejecting a duplicate name.
    pub fn register(&mut self, cell: impl PcellAbi + 'static) -> Result<(), PcellError> {
        let name = cell.name().to_string();
        if self.cells.contains_key(&name) {
            return Err(PcellError::new(
                name.clone(),
                "a PCell with this name is already registered",
            ));
        }
        self.cells.insert(name, Box::new(cell));
        Ok(())
    }

    /// The cell registered under `name`, if any.
    pub fn get(&self, name: &str) -> Option<&dyn PcellAbi> {
        self.cells.get(name).map(Box::as_ref)
    }

    /// Evaluates the cell named `name`, reporting an unknown name with the set
    /// of known cells.
    pub fn evaluate(
        &self,
        name: &str,
        parameters: &BTreeMap<String, String>,
    ) -> Result<Layout, PcellError> {
        let cell = self.cells.get(name).ok_or_else(|| {
            PcellError::new(
                name,
                format!("unknown PCell; known PCells: {}", self.names().join(", ")),
            )
        })?;
        cell.evaluate(parameters)
    }

    /// Registered names in sorted order.
    pub fn names(&self) -> Vec<&str> {
        self.cells.keys().map(String::as_str).collect()
    }

    /// Number of registered cells.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// True when no cell is registered.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }
}

impl Default for PcellRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for PcellRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PcellRegistry")
            .field("cells", &self.names())
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Digests
// ---------------------------------------------------------------------------

/// FNV-1a-64 digest of the canonical GDSII encoding of `layout`.
///
/// The encoding is deterministic (zeroed timestamps, sorted cells), so equal
/// digests mean byte-identical geometry; golden tests pin it for known
/// parameters.
pub fn layout_digest(layout: &Layout) -> Result<String, PcellError> {
    let bytes =
        write_gds(layout).map_err(|error| PcellError::new(&layout.name, error.to_string()))?;
    Ok(fnv1a64(&bytes))
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// The package must declare the primitive device a cell is built for.
fn require_package_device(package: &DevicePackage, device: &str) -> Result<(), PcellError> {
    if package.device(device).is_none() {
        return Err(PcellError::new(
            device,
            format!(
                "device package '{}' declares no '{device}' device",
                package.name()
            ),
        ));
    }
    Ok(())
}

/// Unwraps checked integer arithmetic, reporting overflow.
fn checked(value: Option<i64>, pcell: &str) -> Result<i64, PcellError> {
    value.ok_or_else(|| {
        PcellError::new(
            pcell,
            "parameter combination is too large for 64-bit database units",
        )
    })
}

/// A positive-area rectangle on `pair`.
fn rectangle(
    pair: LayerPair,
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
    pcell: &str,
) -> Result<LayoutShape, PcellError> {
    if min_x >= max_x || min_y >= max_y {
        return Err(PcellError::new(
            pcell,
            format!("degenerate rectangle [{min_x},{min_y}]..[{max_x},{max_y}]"),
        ));
    }
    let rect = Rect::new(min_x, min_y, max_x, max_y)
        .map_err(|error| PcellError::new(pcell, error.to_string()))?;
    Ok(LayoutShape {
        layer: pair.layer,
        datatype: pair.datatype,
        geometry: Geometry::Rectangle(rect),
    })
}

/// Wraps shapes into a single-cell layout and validates it.
fn layout_with_shapes(
    name: &str,
    dbu_in_meters: f64,
    shapes: Vec<LayoutShape>,
) -> Result<Layout, PcellError> {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: name.to_string(),
        shapes,
        instances: Vec::new(),
    };
    let layout = Layout {
        name: name.to_string(),
        dbu_in_meters,
        top: name.to_string(),
        cells: BTreeMap::from([(name.to_string(), cell)]),
    };
    layout
        .validate()
        .map_err(|error| PcellError::new(name, format!("generated layout is invalid: {error}")))?;
    Ok(layout)
}

/// Multi-finger MOSFET topology (see the module documentation).
///
/// Shape order: diffusion, poly fingers left to right, then per source/drain
/// region its contact and metal, then per finger its gate contact and gate
/// metal.
fn mos_layout(
    name: &str,
    layers: PcellLayers,
    dbu_in_meters: f64,
    w: i64,
    l: i64,
    fingers: u32,
) -> Result<Layout, PcellError> {
    let fingers = i64::from(fingers);
    let sd = checked(l.checked_mul(2), name)?;
    let ext = l;
    let contact = l.min(w);
    let pitch = checked(l.checked_add(sd), name)?;
    let total_width = checked(
        fingers
            .checked_mul(pitch)
            .and_then(|span| span.checked_add(sd)),
        name,
    )?;
    let total_height = checked(
        ext.checked_mul(2).and_then(|span| w.checked_add(span)),
        name,
    )?;

    let mut shapes = Vec::new();
    shapes.push(rectangle(layers.diff, 0, ext, total_width, ext + w, name)?);
    for finger in 0..fingers {
        let x = sd + finger * pitch;
        shapes.push(rectangle(layers.poly, x, 0, x + l, total_height, name)?);
    }
    for region in 0..=fingers {
        let x = region * pitch;
        let contact_x = x + (sd - contact) / 2;
        let contact_y = ext + (w - contact) / 2;
        shapes.push(rectangle(
            layers.contact,
            contact_x,
            contact_y,
            contact_x + contact,
            contact_y + contact,
            name,
        )?);
        shapes.push(rectangle(layers.metal, x, ext, x + sd, ext + w, name)?);
    }
    for finger in 0..fingers {
        let x = sd + finger * pitch;
        let contact_x = x + (l - contact) / 2;
        let contact_y = ext + w + (ext - contact) / 2;
        shapes.push(rectangle(
            layers.contact,
            contact_x,
            contact_y,
            contact_x + contact,
            contact_y + contact,
            name,
        )?);
        shapes.push(rectangle(
            layers.metal,
            contact_x,
            contact_y,
            contact_x + contact,
            contact_y + contact,
            name,
        )?);
    }
    layout_with_shapes(name, dbu_in_meters, shapes)
}

/// Stacked-segment resistor topology (see the module documentation).
///
/// Shape order: bodies top to bottom by index, connectors in index order,
/// then the two terminals (contact and metal each).
fn resistor_layout(
    name: &str,
    layers: PcellLayers,
    dbu_in_meters: f64,
    w: i64,
    l: i64,
    segments: u32,
) -> Result<Layout, PcellError> {
    let segments = i64::from(segments);
    let contact = w.min(l);
    let step = checked(w.checked_mul(2), name)?;
    checked(
        segments
            .checked_mul(step)
            .and_then(|height| height.checked_sub(w)),
        name,
    )?;

    let mut shapes = Vec::new();
    for segment in 0..segments {
        let y = segment * step;
        shapes.push(rectangle(layers.diff, 0, y, l, y + w, name)?);
    }
    for connector in 0..segments - 1 {
        let y0 = connector * step + w;
        let y1 = (connector + 1) * step;
        let x = if connector % 2 == 0 { l - contact } else { 0 };
        shapes.push(rectangle(layers.metal, x, y0, x + contact, y1, name)?);
    }
    let contact_y = (w - contact) / 2;
    // Terminal 1: left end of the first body.
    shapes.push(rectangle(
        layers.contact,
        0,
        contact_y,
        contact,
        contact_y + contact,
        name,
    )?);
    shapes.push(rectangle(layers.metal, 0, 0, contact, w, name)?);
    // Terminal 2: the free end of the last body (right for an odd segment
    // count, left for an even one).
    let last_y = (segments - 1) * step;
    let terminal_x = if segments % 2 == 1 { l - contact } else { 0 };
    shapes.push(rectangle(
        layers.contact,
        terminal_x,
        last_y + contact_y,
        terminal_x + contact,
        last_y + contact_y + contact,
        name,
    )?);
    shapes.push(rectangle(
        layers.metal,
        terminal_x,
        last_y,
        terminal_x + contact,
        last_y + w,
        name,
    )?);
    layout_with_shapes(name, dbu_in_meters, shapes)
}

/// Parallel-plate capacitor topology (see the module documentation).
///
/// Shape order: poly plate, diff plate, poly contact, poly metal, diff
/// contact, diff metal.
fn capacitor_layout(
    name: &str,
    layers: PcellLayers,
    dbu_in_meters: f64,
    w: i64,
    l: i64,
) -> Result<Layout, PcellError> {
    let offset = l / 2;
    if offset < 1 {
        return Err(PcellError::invalid(
            name,
            "l",
            format!("must be at least 2 database units, found {l}"),
        ));
    }
    let contact = w.min(offset);
    let right = checked(l.checked_add(offset), name)?;

    let mut shapes = Vec::new();
    shapes.push(rectangle(layers.poly, 0, 0, l, w, name)?);
    shapes.push(rectangle(layers.diff, offset, 0, right, w, name)?);
    let contact_y = (w - contact) / 2;
    let margin_x = (offset - contact) / 2;
    shapes.push(rectangle(
        layers.contact,
        margin_x,
        contact_y,
        margin_x + contact,
        contact_y + contact,
        name,
    )?);
    shapes.push(rectangle(layers.metal, 0, 0, offset, w, name)?);
    let diff_x = l + margin_x;
    shapes.push(rectangle(
        layers.contact,
        diff_x,
        contact_y,
        diff_x + contact,
        contact_y + contact,
        name,
    )?);
    shapes.push(rectangle(layers.metal, l, 0, right, w, name)?);
    layout_with_shapes(name, dbu_in_meters, shapes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn lengths_are_converted_exactly_to_database_units() {
        assert_eq!(parse_length("t", "p", "1u", 1000).unwrap(), 1000);
        assert_eq!(parse_length("t", "p", "0.15u", 1000).unwrap(), 150);
        assert_eq!(parse_length("t", "p", "150n", 1000).unwrap(), 150);
        assert_eq!(parse_length("t", "p", "2", 1000).unwrap(), 2000);
        assert_eq!(parse_length("t", "p", "1n", 2000).unwrap(), 2);
        assert_eq!(parse_length("t", "p", "0.5n", 2000).unwrap(), 1);
    }

    #[test]
    fn inexact_and_malformed_lengths_are_rejected() {
        for text in [
            "0.0005u", "1.5n", "abc", "-1u", "+1u", "1.2.3u", "", ".5u", "1.u", "u", "1x", "1 m",
        ] {
            let error = parse_length("t", "p", text, 1000).unwrap_err();
            assert_eq!(error.parameter.as_deref(), Some("p"), "{text}");
        }
        let error = parse_length("t", "p", "0u", 1000).unwrap_err();
        assert!(error.message.contains("positive"), "{}", error.message);
    }

    #[test]
    fn counts_are_bounded_positive_integers() {
        assert_eq!(parse_count("t", "p", "1", 4).unwrap(), 1);
        assert_eq!(parse_count("t", "p", "4", 4).unwrap(), 4);
        for text in ["0", "5", "x", "-1", "1.0", ""] {
            let error = parse_count("t", "p", text, 4).unwrap_err();
            assert_eq!(error.parameter.as_deref(), Some("p"), "{text}");
        }
    }

    #[test]
    fn layers_come_from_the_structural_package() {
        for package in [DevicePackage::sky130_style(), DevicePackage::gf180_style()] {
            let layers = PcellLayers::from_device_package(&package).unwrap();
            assert_eq!(
                layers.diff,
                LayerPair {
                    layer: 900,
                    datatype: 0
                }
            );
            assert_eq!(
                layers.poly,
                LayerPair {
                    layer: 901,
                    datatype: 0
                }
            );
            assert_eq!(
                layers.metal,
                LayerPair {
                    layer: 68,
                    datatype: 20
                }
            );
            // No contact layer is declared: the documented metal1/pin
            // fallback is used.
            assert_eq!(
                layers.contact,
                LayerPair {
                    layer: 68,
                    datatype: 16
                }
            );
        }
    }

    #[test]
    fn unknown_parameter_names_are_reported() {
        let package = DevicePackage::sky130_style();
        let cell = MosPcell::nmos(&package).unwrap();
        let error = cell
            .evaluate(&parameters(&[
                ("w", "1u"),
                ("l", "1u"),
                ("fingers", "1"),
                ("x", "1"),
            ]))
            .unwrap_err();
        assert_eq!(error.parameter.as_deref(), Some("x"));
        assert!(
            error.message.contains("accepted parameters"),
            "{}",
            error.message
        );
    }
}
