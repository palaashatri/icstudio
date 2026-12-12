//! Schematic intermediate representation: schematics, instances, and masters.
//!
//! Names follow the structural netlist contract used by `icstudio-netlist`:
//! 1..=128 UTF-8 bytes with no whitespace or control characters. Model/value
//! and parameter values are non-empty tokens without whitespace or control
//! characters, so they can be emitted as SPICE tokens unchanged.
//!
//! Ports and instance terminals are stored as plain strings, but they are
//! recognised as net references ([`NetRef`]): a scalar `name`, a bit-select
//! `name[i]`, or a bus range `name[msb:lsb]`. The stored string is never
//! rewritten; the parsed, normalized view is used for validation and
//! netlisting.
//!
//! A schematic may also carry optional graphical data: instance
//! `positions` on the [`SCHEMATIC_GRID`], per-instance `orientations`
//! (rotate/mirror, presentational only: pin identity stays by terminal
//! index), pin-to-pin `wires` (each wire
//! may carry editable via points, presentational only), and
//! `labels` naming nets, and per-port electrical `port_directions`
//! ([`PinDirection`]; absent means [`PinDirection::Bidirectional`],
//! presentational only for netlisting). An instance terminal stored as `""` is
//! connected only through wires (and, through them, a label or another
//! named terminal); every field defaults to empty, so a schematic
//! without graphical data is exactly a pre-graphical (v1) schematic.

use std::collections::BTreeMap;

use icstudio_netlist::DeviceKind;
use icstudio_pdk::DevicePackage;

use crate::SchematicError;
use crate::symbol::PinDirection;

/// Longest accepted name, in UTF-8 bytes (mirrors `icstudio-netlist`).
pub const MAX_NAME_BYTES: usize = 128;

/// What an instance is an instance of: a primitive device or a subcircuit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Master {
    /// A primitive structural device (resistor, capacitor, voltage source,
    /// current source, MOSFET).
    Primitive(DeviceKind),
    /// A schematic referenced by name from the netlister library.
    Subcircuit(String),
}

impl Master {
    /// Human-readable master name: the subcircuit name or device canonical name.
    pub fn name(&self) -> &str {
        match self {
            Master::Primitive(kind) => kind.canonical_name(),
            Master::Subcircuit(name) => name,
        }
    }

    /// Durable text form: `primitive:<device>` or `subckt:<name>`.
    pub fn text(&self) -> String {
        match self {
            Master::Primitive(kind) => format!("primitive:{}", kind.canonical_name()),
            Master::Subcircuit(name) => format!("subckt:{name}"),
        }
    }

    /// Parses the durable text form produced by [`Master::text`].
    pub fn parse(text: &str) -> Result<Self, SchematicError> {
        if let Some(device) = text.strip_prefix("primitive:") {
            let kind = match device {
                "resistor" => DeviceKind::Resistor,
                "capacitor" => DeviceKind::Capacitor,
                "voltage_source" => DeviceKind::VoltageSource,
                // `current_source` extends the device list beyond the
                // frozen `schemas/schematic-v1.txt` enumeration (which
                // names only resistor/capacitor/voltage_source/mosfet);
                // the schema cannot change in this slice, so the
                // extension is documented here. A current source carries
                // the same `waveform` parameter convention as a voltage
                // source (see the spice binder), and the GUI palette in
                // `icstudio-ui` offers one (DevicePalette::CurrentSource).
                "current_source" => DeviceKind::CurrentSource,
                "mosfet" => DeviceKind::Mosfet,
                other => {
                    return Err(SchematicError(format!(
                        "unknown primitive master '{other}'"
                    )));
                }
            };
            return Ok(Master::Primitive(kind));
        }
        if let Some(name) = text.strip_prefix("subckt:") {
            validate_name("subcircuit", name)?;
            return Ok(Master::Subcircuit(name.to_string()));
        }
        Err(SchematicError(format!(
            "master '{text}' is not 'primitive:<device>' or 'subckt:<name>'"
        )))
    }
}

/// Validates a name: non-empty, at most [`MAX_NAME_BYTES`] bytes, no whitespace
/// or control characters.
pub(crate) fn validate_name(kind: &str, value: &str) -> Result<(), SchematicError> {
    if value.is_empty()
        || value.len() > MAX_NAME_BYTES
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(SchematicError(format!("{kind} name '{value}' is invalid")));
    }
    Ok(())
}

/// Validates a value token: non-empty, no whitespace or control characters.
pub(crate) fn validate_value(kind: &str, value: &str) -> Result<(), SchematicError> {
    if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(SchematicError(format!("{kind} value '{value}' is invalid")));
    }
    Ok(())
}

/// Largest bus or bit index accepted in a net reference (`0..=255`).
pub const MAX_BUS_INDEX: u16 = 255;

/// Grid step for graphical instance positions, in database units.
///
/// Every instance position coordinate is a multiple of this step (label
/// anchor positions are bounded, see [`MAX_GRAPHICAL_COORDINATE`], but are
/// not grid-snapped). The value matches the symbol editor grid
/// (`SYMBOL_GRID`) so schematic and symbol coordinates share one snap.
pub const SCHEMATIC_GRID: i64 = 50;

/// Largest accepted graphical coordinate magnitude on either axis.
///
/// Applies to instance positions and label positions; it matches the
/// symbol editor bound so geometry arithmetic cannot overflow.
pub const MAX_GRAPHICAL_COORDINATE: i64 = 1_000_000_000;

/// Maximum number of editable via points on one graphical wire.
///
/// Via points are presentational only (see [`Wire::via`]); the cap keeps a
/// stored wire bounded exactly like the other graphical collections.
pub const MAX_WIRE_VIA_POINTS: usize = 64;

/// Graphical orientation of one schematic instance: a rotation angle
/// in quarter turns plus a mirror bit, spelled with the eight
/// conventional tokens.
///
/// The decomposition is (angle, mirrored): `R0`/`R90`/`R180`/`R270`
/// are the unmirrored quarter turns, `MX`/`MXR90`/`MY`/`MYR90` are the
/// same angles (0/90/180/270 degrees) with the mirror bit set.
/// [`rotate90`](Orientation::rotate90) advances the angle by 90
/// degrees preserving the mirror bit, and
/// [`mirrored`](Orientation::mirrored) toggles the mirror bit
/// preserving the angle, so rotations cycle
/// `R0 -> R90 -> R180 -> R270 -> R0` and
/// `MX -> MXR90 -> MY -> MYR90 -> MX`, and mirroring pairs
/// `R0<->MX`, `R90<->MXR90`, `R180<->MY`, `R270<->MYR90`.
///
/// Orientation is presentational only: an instance keeps its
/// terminals in index order under every orientation, so connectivity
/// and netlisting never look at it. `R0` is the default (no record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum Orientation {
    /// No rotation, not mirrored (the default).
    #[default]
    R0,
    /// 90 degrees, not mirrored.
    R90,
    /// 180 degrees, not mirrored.
    R180,
    /// 270 degrees, not mirrored.
    R270,
    /// 0 degrees, mirrored.
    MX,
    /// 180 degrees, mirrored.
    MY,
    /// 90 degrees, mirrored.
    MXR90,
    /// 270 degrees, mirrored.
    MYR90,
}

impl Orientation {
    /// Every orientation, in token order.
    pub const ALL: [Orientation; 8] = [
        Orientation::R0,
        Orientation::R90,
        Orientation::R180,
        Orientation::R270,
        Orientation::MX,
        Orientation::MY,
        Orientation::MXR90,
        Orientation::MYR90,
    ];

    /// Durable token: `R0`, `R90`, `R180`, `R270`, `MX`, `MY`,
    /// `MXR90`, or `MYR90`.
    pub fn text(self) -> &'static str {
        match self {
            Orientation::R0 => "R0",
            Orientation::R90 => "R90",
            Orientation::R180 => "R180",
            Orientation::R270 => "R270",
            Orientation::MX => "MX",
            Orientation::MY => "MY",
            Orientation::MXR90 => "MXR90",
            Orientation::MYR90 => "MYR90",
        }
    }

    /// Parses a durable token produced by [`text`](Orientation::text).
    pub fn parse(text: &str) -> Result<Self, SchematicError> {
        match text {
            "R0" => Ok(Orientation::R0),
            "R90" => Ok(Orientation::R90),
            "R180" => Ok(Orientation::R180),
            "R270" => Ok(Orientation::R270),
            "MX" => Ok(Orientation::MX),
            "MY" => Ok(Orientation::MY),
            "MXR90" => Ok(Orientation::MXR90),
            "MYR90" => Ok(Orientation::MYR90),
            other => Err(SchematicError(format!("unknown orientation '{other}'"))),
        }
    }

    /// Rotation angle in degrees (`0`, `90`, `180`, or `270`),
    /// ignoring the mirror bit.
    pub fn angle_degrees(self) -> u16 {
        match self {
            Orientation::R0 | Orientation::MX => 0,
            Orientation::R90 | Orientation::MXR90 => 90,
            Orientation::R180 | Orientation::MY => 180,
            Orientation::R270 | Orientation::MYR90 => 270,
        }
    }

    /// Whether the mirror bit is set.
    pub fn is_mirrored(self) -> bool {
        matches!(
            self,
            Orientation::MX | Orientation::MY | Orientation::MXR90 | Orientation::MYR90
        )
    }

    /// The orientation one quarter turn (+90 degrees) on: the angle
    /// advances by 90 degrees and the mirror bit is preserved.
    pub fn rotate90(self) -> Self {
        match self {
            Orientation::R0 => Orientation::R90,
            Orientation::R90 => Orientation::R180,
            Orientation::R180 => Orientation::R270,
            Orientation::R270 => Orientation::R0,
            Orientation::MX => Orientation::MXR90,
            Orientation::MXR90 => Orientation::MY,
            Orientation::MY => Orientation::MYR90,
            Orientation::MYR90 => Orientation::MX,
        }
    }

    /// This orientation with the mirror bit toggled; the angle is
    /// preserved.
    pub fn mirrored(self) -> Self {
        match self {
            Orientation::R0 => Orientation::MX,
            Orientation::MX => Orientation::R0,
            Orientation::R90 => Orientation::MXR90,
            Orientation::MXR90 => Orientation::R90,
            Orientation::R180 => Orientation::MY,
            Orientation::MY => Orientation::R180,
            Orientation::R270 => Orientation::MYR90,
            Orientation::MYR90 => Orientation::R270,
        }
    }
}

impl std::fmt::Display for Orientation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// A reference to one instance terminal (pin), by instance name and
/// zero-based pin index into that instance's terminals.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PinRef {
    /// Name of the referenced instance.
    pub instance: String,
    /// Zero-based terminal index on the instance.
    pub pin: usize,
}

impl PinRef {
    /// A validated pin reference (the instance name must be a valid name;
    /// existence and pin range are schematic-wide checks made later).
    pub fn new(instance: impl Into<String>, pin: usize) -> Result<Self, SchematicError> {
        let instance = instance.into();
        validate_name("instance", &instance)?;
        Ok(PinRef { instance, pin })
    }
}

/// One graphical wire joining two instance pins.
///
/// Wires are electrically undirected: endpoint order carries no meaning,
/// so a wire and its reversal are the same wire for duplicate detection
/// and removal (see [`Schematic::validate`]). The stored endpoint order
/// is preserved as written.
///
/// `via` holds editable intermediate routing points in IR database units
/// (on the [`SCHEMATIC_GRID`], at most [`MAX_WIRE_VIA_POINTS`]). Via
/// points are presentational only: connectivity, net naming, and
/// netlisting ignore them, so a wire with via points joins exactly the
/// same pins as the same wire with an empty `via`. An empty `via` (the
/// default) keeps the plain endpoint-only wire and its historical
/// encoding unchanged.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Wire {
    /// First joined pin.
    pub from: PinRef,
    /// Second joined pin.
    pub to: PinRef,
    /// Editable via (bend) points between the endpoints, in stored order.
    pub via: Vec<(i64, i64)>,
}

impl Wire {
    /// A validated wire with no via points (both endpoint instance names
    /// must be valid; existence and pin range are schematic-wide checks
    /// made later).
    pub fn new(from: PinRef, to: PinRef) -> Result<Self, SchematicError> {
        validate_pin_ref(&from)?;
        validate_pin_ref(&to)?;
        Ok(Wire {
            from,
            to,
            via: Vec::new(),
        })
    }

    /// A validated wire carrying editable via points. The via list is
    /// checked exactly as [`validate_wire`] checks it (count, grid, and
    /// bounds); endpoint existence is a schematic-wide check made later.
    pub fn with_via_points(
        from: PinRef,
        to: PinRef,
        via: Vec<(i64, i64)>,
    ) -> Result<Self, SchematicError> {
        let wire = Wire { from, to, via };
        validate_wire(&wire)?;
        Ok(wire)
    }

    /// Returns this wire with its via list replaced (validated).
    pub fn with_via(mut self, via: Vec<(i64, i64)>) -> Result<Self, SchematicError> {
        validate_via_points(&via, &self.from, &self.to)?;
        self.via = via;
        Ok(self)
    }

    /// The endpoint-order-independent identity of this wire.
    pub(crate) fn canonical_key(&self) -> (PinRef, PinRef) {
        if self.from <= self.to {
            (self.from.clone(), self.to.clone())
        } else {
            (self.to.clone(), self.from.clone())
        }
    }

    /// Whether `other` joins the same two pins, in either order.
    pub(crate) fn same_wire(&self, other: &Wire) -> bool {
        self.canonical_key() == other.canonical_key()
    }
}

impl From<(PinRef, PinRef)> for Wire {
    fn from((from, to): (PinRef, PinRef)) -> Self {
        Wire {
            from,
            to,
            via: Vec::new(),
        }
    }
}

/// A net label: a net reference spelled at a graphical anchor position.
///
/// The label names the electrical component that contains a terminal
/// (or port) using that net; see the netlister for the naming priority.
/// The anchor position is bounded ([`MAX_GRAPHICAL_COORDINATE`]) but is
/// not required to sit on the instance-position grid.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetLabel {
    /// The net reference this label names (scalar, bit-select, or bus).
    pub net: String,
    /// Graphical anchor position in database units.
    pub position: (i64, i64),
}

impl NetLabel {
    /// A validated label: `net` must be a valid net reference and the
    /// position must be bounded.
    pub fn new(net: impl Into<String>, position: (i64, i64)) -> Result<Self, SchematicError> {
        let label = NetLabel {
            net: net.into(),
            position,
        };
        validate_label(&label)?;
        Ok(label)
    }

    /// The `(canonical net, position)` identity used for duplicate
    /// detection: bus ranges compare in normalized (`high:low`) form.
    pub(crate) fn canonical_key(&self) -> Result<(String, (i64, i64)), SchematicError> {
        Ok((
            parse_net_ref("label", &self.net)?.to_string(),
            self.position,
        ))
    }
}

/// Convenience conversion used by label-by-net patch operations: a bare
/// net name becomes a label anchored at the origin. Label removal first
/// tries an exact `(net, position)` match and otherwise falls back to
/// the first label carrying that net (see `PatchOp::remove_label`).
impl From<&str> for NetLabel {
    fn from(net: &str) -> Self {
        NetLabel {
            net: net.to_string(),
            position: (0, 0),
        }
    }
}

impl From<String> for NetLabel {
    fn from(net: String) -> Self {
        NetLabel {
            net,
            position: (0, 0),
        }
    }
}

/// Validates a pin reference's instance-name syntax.
pub(crate) fn validate_pin_ref(pin_ref: &PinRef) -> Result<(), SchematicError> {
    validate_name("instance", &pin_ref.instance)
}

/// Validates a wire's endpoint-name syntax and its via list (existence
/// of the endpoints is checked against a schematic, not here).
pub(crate) fn validate_wire(wire: &Wire) -> Result<(), SchematicError> {
    validate_pin_ref(&wire.from)?;
    validate_pin_ref(&wire.to)?;
    validate_via_points(&wire.via, &wire.from, &wire.to)
}

/// Validates one wire's via list: at most [`MAX_WIRE_VIA_POINTS`] points,
/// every point on the [`SCHEMATIC_GRID`] and within
/// [`MAX_GRAPHICAL_COORDINATE`] on both axes. The endpoints naming the
/// wire in the error are only context; the endpoints themselves are
/// unchanged by via validation.
pub(crate) fn validate_via_points(
    via: &[(i64, i64)],
    from: &PinRef,
    to: &PinRef,
) -> Result<(), SchematicError> {
    validate_via_list(via).map_err(|error| {
        SchematicError(format!(
            "wire between '{}' pin {} and '{}' pin {}: {}",
            from.instance, from.pin, to.instance, to.pin, error.0
        ))
    })
}

/// Validates a via list without endpoint context (used by the
/// index-addressed `set_wire_via` patch builder, where the endpoints are
/// only known at apply time).
pub(crate) fn validate_via_list(via: &[(i64, i64)]) -> Result<(), SchematicError> {
    if via.len() > MAX_WIRE_VIA_POINTS {
        return Err(SchematicError(format!(
            "wire has {} via points, at most {MAX_WIRE_VIA_POINTS} are allowed",
            via.len()
        )));
    }
    for point in via {
        validate_bounded_coordinate("wire via point", &format!("{point:?}"), *point)?;
        if point.0 % SCHEMATIC_GRID != 0 || point.1 % SCHEMATIC_GRID != 0 {
            return Err(SchematicError(format!(
                "wire via point ({}, {}) is off the {SCHEMATIC_GRID}-unit grid",
                point.0, point.1
            )));
        }
    }
    Ok(())
}

/// Validates a label's intrinsic invariants: a valid net reference and a
/// bounded anchor position. Whether the net is used is a schematic-wide
/// check made by [`Schematic::validate`].
pub(crate) fn validate_label(label: &NetLabel) -> Result<(), SchematicError> {
    parse_net_ref("label", &label.net)?;
    validate_bounded_coordinate("label", &label.net, label.position)
}

/// Validates one graphical coordinate pair for boundedness.
fn validate_bounded_coordinate(
    kind: &str,
    name: &str,
    position: (i64, i64),
) -> Result<(), SchematicError> {
    for coordinate in [position.0, position.1] {
        if !(-MAX_GRAPHICAL_COORDINATE..=MAX_GRAPHICAL_COORDINATE).contains(&coordinate) {
            return Err(SchematicError(format!(
                "{kind} '{name}' coordinate {coordinate} is outside \
                 ±{MAX_GRAPHICAL_COORDINATE}"
            )));
        }
    }
    Ok(())
}

/// Validates an instance position: a valid instance name, bounded, and
/// on the [`SCHEMATIC_GRID`]. Whether the instance exists is a
/// schematic-wide check made by [`Schematic::validate`] (or immediately
/// by the patch operation that sets a position).
pub(crate) fn validate_instance_position(
    instance: &str,
    position: (i64, i64),
) -> Result<(), SchematicError> {
    validate_name("instance", instance)?;
    validate_bounded_coordinate("position for instance", instance, position)?;
    if position.0 % SCHEMATIC_GRID != 0 || position.1 % SCHEMATIC_GRID != 0 {
        return Err(SchematicError(format!(
            "position for instance '{instance}' ({}, {}) is off the \
             {SCHEMATIC_GRID}-unit grid",
            position.0, position.1
        )));
    }
    Ok(())
}

/// A parsed port or terminal net reference.
///
/// The stored schematic strings stay exactly as written; this is the parsed
/// view used by validation and netlisting. Two spellings are recognised:
///
/// * a bit-select `name[i]`, and
/// * a bus range `name[first:second]`.
///
/// A trailing bracket group is reserved for this syntax when the whole string
/// is `base[inner]`, the brackets are the only brackets present, and `inner`
/// consists only of digits, `:` and `-` with at least one digit. Reserved
/// spellings must be well-formed (a non-empty valid base name, indices in
/// `0..=255`); any other bracket-containing name, such as `foo[bar]`, remains
/// an ordinary scalar net and is percent-encoded by the netlister so it
/// cannot collide with an expanded bus bit.
///
/// # Bit order (normalization)
///
/// Ranges are normalized to `high >= low`, regardless of the written
/// direction, and [`NetRef::bits`] expands a bus from the high index down to
/// the low index. Both `data[3:0]` and `data[0:3]` therefore expand to
/// `data[3], data[2], data[1], data[0]`, and connecting two buses pairs bits
/// by position in this normalized (descending-index) order, so a bit keeps
/// its index when both sides are written in opposite directions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetRef {
    /// A single scalar net, stored verbatim.
    Scalar(String),
    /// One bit of a bus: `base[index]`.
    Bit {
        /// The bus base name.
        base: String,
        /// The selected bit index (`0..=255`).
        index: u16,
    },
    /// A whole bus range, normalized so `high >= low`: `base[high:low]`.
    Bus {
        /// The bus base name.
        base: String,
        /// The highest bit index.
        high: u16,
        /// The lowest bit index.
        low: u16,
    },
}

impl NetRef {
    /// Parses a net reference, applying the reserved-syntax rules above.
    pub fn parse(value: &str) -> Result<Self, SchematicError> {
        parse_net_ref("net", value)
    }

    /// The base name: the scalar name itself, or the bus name.
    pub fn base(&self) -> &str {
        match self {
            NetRef::Scalar(name) => name,
            NetRef::Bit { base, .. } | NetRef::Bus { base, .. } => base,
        }
    }

    /// How many scalar nets this reference expands to.
    pub fn width(&self) -> usize {
        match self {
            NetRef::Scalar(_) | NetRef::Bit { .. } => 1,
            NetRef::Bus { high, low, .. } => usize::from(high - low) + 1,
        }
    }

    /// The canonical expanded scalar net names, in normalized bit order:
    /// descending index for a bus, the single name for a scalar or bit.
    pub fn bits(&self) -> Vec<String> {
        match self {
            NetRef::Scalar(name) => vec![name.clone()],
            NetRef::Bit { base, index } => vec![format!("{base}[{index}]")],
            NetRef::Bus { base, high, low } => (*low..=*high)
                .rev()
                .map(|index| format!("{base}[{index}]"))
                .collect(),
        }
    }

    pub(crate) fn is_bus_like(&self) -> bool {
        !matches!(self, NetRef::Scalar(_))
    }
}

impl std::fmt::Display for NetRef {
    /// The canonical (normalized) spelling: a bus always reads `base[high:low]`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetRef::Scalar(name) => f.write_str(name),
            NetRef::Bit { base, index } => write!(f, "{base}[{index}]"),
            NetRef::Bus { base, high, low } => write!(f, "{base}[{high}:{low}]"),
        }
    }
}

/// Parses and validates a port/terminal net reference.
pub(crate) fn validate_net_ref(kind: &str, value: &str) -> Result<NetRef, SchematicError> {
    parse_net_ref(kind, value)
}

fn parse_net_ref(kind: &str, value: &str) -> Result<NetRef, SchematicError> {
    validate_name(kind, value)?;
    if !is_reserved_bus_syntax(value) {
        return Ok(NetRef::Scalar(value.to_string()));
    }
    let open = value.find('[').expect("reserved syntax has one '['");
    let base = &value[..open];
    let inner = &value[open + 1..value.len() - 1];
    if base.is_empty() {
        return Err(SchematicError(format!(
            "{kind} net reference '{value}' has an empty bus base name"
        )));
    }
    validate_name("net", base).map_err(|_| {
        SchematicError(format!(
            "{kind} net reference '{value}' has invalid bus base name '{base}'"
        ))
    })?;
    let parse_index = |part: &str| -> Result<u16, SchematicError> {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(SchematicError(format!(
                "{kind} net reference '{value}' is malformed: indices must be decimal integers in 0..={MAX_BUS_INDEX}"
            )));
        }
        match part.parse::<u32>() {
            Ok(index) if index <= u32::from(MAX_BUS_INDEX) => Ok(index as u16),
            _ => Err(SchematicError(format!(
                "{kind} net reference '{value}' is out of range: indices must be in 0..={MAX_BUS_INDEX}"
            ))),
        }
    };
    match inner.split_once(':') {
        Some((first, second)) => {
            if second.contains(':') {
                return Err(SchematicError(format!(
                    "{kind} net reference '{value}' is malformed: a bus range has exactly one ':'"
                )));
            }
            let first = parse_index(first)?;
            let second = parse_index(second)?;
            Ok(NetRef::Bus {
                base: base.to_string(),
                high: first.max(second),
                low: first.min(second),
            })
        }
        None => Ok(NetRef::Bit {
            base: base.to_string(),
            index: parse_index(inner)?,
        }),
    }
}

/// Whether `value` uses the reserved trailing bracket syntax of a bus or bit
/// reference (see [`NetRef`]); other bracket-containing names stay scalar.
fn is_reserved_bus_syntax(value: &str) -> bool {
    let Some(open) = value.find('[') else {
        return false;
    };
    if !value.ends_with(']') || value.matches('[').count() != 1 || value.matches(']').count() != 1 {
        return false;
    }
    let inner = &value[open + 1..value.len() - 1];
    !inner.is_empty()
        && inner.bytes().any(|byte| byte.is_ascii_digit())
        && inner
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b':' || byte == b'-')
}

/// The SPICE terminal count of a primitive device kind.
///
/// `DeviceKind::Subcircuit` returns `None`: it is not a primitive.
fn primitive_terminal_count(kind: DeviceKind) -> Option<usize> {
    match kind {
        DeviceKind::Resistor
        | DeviceKind::Capacitor
        | DeviceKind::VoltageSource
        | DeviceKind::CurrentSource => Some(2),
        DeviceKind::Mosfet => Some(4),
        DeviceKind::Subcircuit => None,
    }
}

/// One instance of a primitive device or of a subcircuit.
///
/// Terminals are positional net names: for a subcircuit, terminal `i` binds to
/// port `i` of the master. For primitives the count must match the SPICE
/// device (two for R/C/V/I, four for M). A terminal stored as `""` carries
/// no net name of its own: it is connected only through wires (and,
/// through them, a label or another named terminal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    name: String,
    master: Master,
    terminals: Vec<String>,
    model_or_value: String,
    parameters: BTreeMap<String, String>,
}

impl Instance {
    fn new(
        name: impl Into<String>,
        master: Master,
        terminals: Vec<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("instance", &name)?;
        if terminals.is_empty() {
            return Err(SchematicError(format!(
                "instance '{name}' has no terminals"
            )));
        }
        let mut references = Vec::with_capacity(terminals.len());
        for terminal in &terminals {
            // An empty terminal is wire-connected only; it has no net
            // reference of its own.
            references.push(if terminal.is_empty() {
                None
            } else {
                Some(parse_net_ref("net", terminal)?)
            });
        }
        match &master {
            Master::Primitive(kind) => {
                let Some(expected) = primitive_terminal_count(*kind) else {
                    return Err(SchematicError(format!(
                        "instance '{name}' uses the subcircuit device kind as a primitive master"
                    )));
                };
                if terminals.len() != expected {
                    return Err(SchematicError(format!(
                        "instance '{name}' of kind '{}' requires {expected} terminals, found {}",
                        kind.canonical_name(),
                        terminals.len()
                    )));
                }
                // A primitive SPICE line has one net per terminal, so a bus
                // reference (which expands to many nets) cannot bind here;
                // a bit-select binds that one bit only.
                for (terminal, reference) in terminals.iter().zip(&references) {
                    if matches!(reference, Some(NetRef::Bus { .. })) {
                        return Err(SchematicError(format!(
                            "instance '{name}' terminal '{terminal}' is a bus reference but primitive '{}' takes one scalar or bit net per terminal",
                            kind.canonical_name()
                        )));
                    }
                }
            }
            Master::Subcircuit(master_name) => validate_name("subcircuit", master_name)?,
        }
        Ok(Instance {
            name,
            master,
            terminals,
            model_or_value: String::new(),
            parameters: BTreeMap::new(),
        })
    }

    /// A primitive device instance with its model or value.
    pub fn primitive(
        name: impl Into<String>,
        kind: DeviceKind,
        terminals: Vec<String>,
        model_or_value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        Self::new(name, Master::Primitive(kind), terminals)?.with_model_or_value(model_or_value)
    }

    /// A subcircuit instance whose terminals bind positionally to the master's ports.
    pub fn subcircuit(
        name: impl Into<String>,
        master: impl Into<String>,
        terminals: Vec<String>,
    ) -> Result<Self, SchematicError> {
        Self::new(name, Master::Subcircuit(master.into()), terminals)
    }

    /// Builds an instance from decoded parts, enforcing the same invariants.
    ///
    /// Primitive masters require a non-empty model or value; subcircuits
    /// require it to be empty.
    pub fn from_parts(
        name: impl Into<String>,
        master: Master,
        terminals: Vec<String>,
        model_or_value: impl Into<String>,
        parameters: BTreeMap<String, String>,
    ) -> Result<Self, SchematicError> {
        let mut instance = Self::new(name, master, terminals)?;
        let model_or_value = model_or_value.into();
        if matches!(instance.master, Master::Primitive(_)) {
            validate_value("model or value", &model_or_value)?;
            instance.model_or_value = model_or_value;
        } else if !model_or_value.is_empty() {
            return Err(SchematicError(format!(
                "subcircuit instance '{}' does not take a model or value",
                instance.name
            )));
        }
        for (key, value) in parameters {
            instance = instance.with_parameter(key, value)?;
        }
        Ok(instance)
    }

    /// Sets the model or value of a primitive instance.
    pub fn with_model_or_value(mut self, value: impl Into<String>) -> Result<Self, SchematicError> {
        if matches!(self.master, Master::Subcircuit(_)) {
            return Err(SchematicError(format!(
                "subcircuit instance '{}' does not take a model or value",
                self.name
            )));
        }
        let value = value.into();
        validate_value("model or value", &value)?;
        self.model_or_value = value;
        Ok(self)
    }

    /// Adds a parameter; duplicate names are rejected.
    pub fn with_parameter(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        let value = value.into();
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        if self.parameters.contains_key(&name) {
            return Err(SchematicError(format!(
                "parameter '{name}' already exists on instance '{}'",
                self.name
            )));
        }
        self.parameters.insert(name, value);
        Ok(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn master(&self) -> &Master {
        &self.master
    }

    pub fn terminals(&self) -> &[String] {
        &self.terminals
    }

    pub fn model_or_value(&self) -> &str {
        &self.model_or_value
    }

    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    /// Inserts or replaces a parameter (patch semantics).
    pub(crate) fn set_parameter(&mut self, name: &str, value: &str) -> Result<(), SchematicError> {
        validate_name("parameter", name)?;
        validate_value("parameter", value)?;
        self.parameters.insert(name.to_string(), value.to_string());
        Ok(())
    }

    /// Re-checks the instance invariants (constructors already enforce them).
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_name("instance", &self.name)?;
        if self.terminals.is_empty() {
            return Err(SchematicError(format!(
                "instance '{}' has no terminals",
                self.name
            )));
        }
        let mut references = Vec::with_capacity(self.terminals.len());
        for terminal in &self.terminals {
            references.push(if terminal.is_empty() {
                None
            } else {
                Some(parse_net_ref("net", terminal)?)
            });
        }
        match &self.master {
            Master::Primitive(kind) => {
                let Some(expected) = primitive_terminal_count(*kind) else {
                    return Err(SchematicError(format!(
                        "instance '{}' uses the subcircuit device kind as a primitive master",
                        self.name
                    )));
                };
                if self.terminals.len() != expected {
                    return Err(SchematicError(format!(
                        "instance '{}' of kind '{}' requires {expected} terminals, found {}",
                        self.name,
                        kind.canonical_name(),
                        self.terminals.len()
                    )));
                }
                for (terminal, reference) in self.terminals.iter().zip(&references) {
                    if matches!(reference, Some(NetRef::Bus { .. })) {
                        return Err(SchematicError(format!(
                            "instance '{}' terminal '{terminal}' is a bus reference but primitive '{}' takes one scalar or bit net per terminal",
                            self.name,
                            kind.canonical_name()
                        )));
                    }
                }
                validate_value("model or value", &self.model_or_value)?;
            }
            Master::Subcircuit(master_name) => {
                validate_name("subcircuit", master_name)?;
                if !self.model_or_value.is_empty() {
                    return Err(SchematicError(format!(
                        "subcircuit instance '{}' does not take a model or value",
                        self.name
                    )));
                }
            }
        }
        for (name, value) in &self.parameters {
            validate_name("parameter", name)?;
            validate_value("parameter", value)?;
        }
        Ok(())
    }
}

/// The declared type of a schematic parameter.
///
/// This is a generic, typed parameter schema only: a type tag, an
/// optional enumeration of allowed values (for
/// [`Enum`](ParameterType::Enum)), optional numeric bounds (for
/// [`Integer`](ParameterType::Integer) and
/// [`Number`](ParameterType::Number)), and a visibility flag. There
/// are no callbacks and no expressions of any kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParameterType {
    /// An opaque token: any non-empty value without whitespace or
    /// control characters (SPICE literals and parameter references
    /// such as `{w}` are tokens).
    Token,
    /// A strict decimal integer (no SPICE suffixes), optionally
    /// bounded by `min`/`max`.
    Integer,
    /// A finite SPICE number (optional scale suffix), optionally
    /// bounded by `min`/`max`.
    Number,
    /// One of an enumerated set of allowed token values.
    Enum,
}

impl ParameterType {
    /// Durable token: `token`, `integer`, `number`, or `enum`.
    pub fn text(self) -> &'static str {
        match self {
            ParameterType::Token => "token",
            ParameterType::Integer => "integer",
            ParameterType::Number => "number",
            ParameterType::Enum => "enum",
        }
    }

    /// Parses a durable token produced by [`text`](ParameterType::text).
    pub fn parse(text: &str) -> Result<Self, SchematicError> {
        match text {
            "token" => Ok(ParameterType::Token),
            "integer" => Ok(ParameterType::Integer),
            "number" => Ok(ParameterType::Number),
            "enum" => Ok(ParameterType::Enum),
            other => Err(SchematicError(format!(
                "unknown parameter type '{other}' (expected token, integer, number, or enum)"
            ))),
        }
    }
}

impl std::fmt::Display for ParameterType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// The typed definition of one declared schematic parameter.
///
/// A definition names a parameter in the schematic's declared
/// `parameters` map (see [`Schematic::validate`]); the declared value
/// is the default, and this definition constrains the values instance
/// parameters (and overrides) may take. `min`/`max` are persisted as
/// exact strings and parsed only at validation time: strict `i64`
/// decimals for [`ParameterType::Integer`], finite SPICE numbers for
/// [`ParameterType::Number`]. `values` carries the allowed tokens for
/// [`ParameterType::Enum`] and must be empty for every other type.
/// `visible` is presentational (whether a form shows the parameter);
/// a hidden parameter is still validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterDef {
    /// Name of the declared parameter this definition constrains.
    pub name: String,
    /// The declared type.
    pub param_type: ParameterType,
    /// Allowed values, for `enum` definitions only (in declaration
    /// order); empty for every other type.
    pub values: Vec<String>,
    /// Lower bound as written, for `integer`/`number` definitions only.
    pub min: Option<String>,
    /// Upper bound as written, for `integer`/`number` definitions only.
    pub max: Option<String>,
    /// Whether the parameter is shown by parameter forms. Hidden
    /// definitions are validated exactly like visible ones.
    pub visible: bool,
}

impl ParameterDef {
    /// A definition with no values, no bounds, and `visible` set.
    ///
    /// Only the name syntax is checked here; the semantic rules
    /// (enum values, bounds, whether the named parameter is declared)
    /// are checked by [`Schematic::validate`] / [`ParameterDef::validate`],
    /// mirroring the deferred-existence builder patterns of
    /// [`Schematic::with_position`].
    pub fn new(name: impl Into<String>, param_type: ParameterType) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("parameter", &name)?;
        Ok(ParameterDef {
            name,
            param_type,
            values: Vec::new(),
            min: None,
            max: None,
            visible: true,
        })
    }

    /// Checks this definition's intrinsic rules (see
    /// `validate_parameter_def`); whether its name is a declared
    /// parameter is a schematic-wide check made by
    /// [`Schematic::validate`].
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_parameter_def(self)
    }
}

/// Checks one parameter definition's intrinsic rules: a valid name;
/// value tokens (non-empty, no whitespace or control characters);
/// `enum` values present and duplicate-free, `values` empty for every
/// other type; `min`/`max` only on `integer`/`number`, each parseable
/// in its type (strict `i64` for `integer`, finite SPICE number for
/// `number`) with `min <= max` by parsed comparison. The persisted
/// bound strings are never rewritten. Errors name the parameter.
pub(crate) fn validate_parameter_def(def: &ParameterDef) -> Result<(), SchematicError> {
    validate_name("parameter", &def.name)?;
    for value in &def.values {
        if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(SchematicError(format!(
                "parameter definition '{}' has invalid value '{value}': values must be \
                 non-empty tokens without whitespace or control characters",
                def.name
            )));
        }
    }
    if matches!(def.param_type, ParameterType::Token | ParameterType::Enum)
        && (def.min.is_some() || def.max.is_some())
    {
        return Err(SchematicError(format!(
            "parameter definition '{}' of type {} must not have min or max bounds \
             (bounds apply only to integer and number parameters)",
            def.name,
            def.param_type.text()
        )));
    }
    match def.param_type {
        ParameterType::Enum => {
            if def.values.is_empty() {
                return Err(SchematicError(format!(
                    "parameter definition '{}' of type enum must declare at least one value",
                    def.name
                )));
            }
            let mut seen = std::collections::BTreeSet::new();
            for value in &def.values {
                if !seen.insert(value) {
                    return Err(SchematicError(format!(
                        "parameter definition '{}' of type enum has duplicate value '{value}'",
                        def.name
                    )));
                }
            }
        }
        other => {
            if !def.values.is_empty() {
                return Err(SchematicError(format!(
                    "parameter definition '{}' of type {} must not declare values \
                     (values apply only to enum parameters)",
                    def.name,
                    other.text()
                )));
            }
        }
    }
    match def.param_type {
        ParameterType::Integer => {
            let min = def
                .min
                .as_deref()
                .map(|bound| {
                    parse_strict_integer(bound).ok_or_else(|| {
                        SchematicError(format!(
                            "parameter definition '{}' has invalid integer min bound \
                             '{bound}': expected a strict i64 decimal",
                            def.name
                        ))
                    })
                })
                .transpose()?;
            let max = def
                .max
                .as_deref()
                .map(|bound| {
                    parse_strict_integer(bound).ok_or_else(|| {
                        SchematicError(format!(
                            "parameter definition '{}' has invalid integer max bound \
                             '{bound}': expected a strict i64 decimal",
                            def.name
                        ))
                    })
                })
                .transpose()?;
            if let (Some(min), Some(max)) = (min, max)
                && min > max
            {
                return Err(SchematicError(format!(
                    "parameter definition '{}' has min '{}' greater than max '{}'",
                    def.name,
                    def.min.as_deref().unwrap_or_default(),
                    def.max.as_deref().unwrap_or_default()
                )));
            }
        }
        ParameterType::Number => {
            let min = def
                .min
                .as_deref()
                .map(|bound| {
                    parse_spice_number(bound).ok_or_else(|| {
                        SchematicError(format!(
                            "parameter definition '{}' has invalid number min bound \
                             '{bound}': expected a finite SPICE number",
                            def.name
                        ))
                    })
                })
                .transpose()?;
            let max = def
                .max
                .as_deref()
                .map(|bound| {
                    parse_spice_number(bound).ok_or_else(|| {
                        SchematicError(format!(
                            "parameter definition '{}' has invalid number max bound \
                             '{bound}': expected a finite SPICE number",
                            def.name
                        ))
                    })
                })
                .transpose()?;
            if let (Some(min), Some(max)) = (min, max)
                && min > max
            {
                return Err(SchematicError(format!(
                    "parameter definition '{}' has min '{}' greater than max '{}'",
                    def.name,
                    def.min.as_deref().unwrap_or_default(),
                    def.max.as_deref().unwrap_or_default()
                )));
            }
        }
        ParameterType::Token | ParameterType::Enum => {}
    }
    Ok(())
}

/// Parses a strict decimal `i64`: `str::parse::<i64>` accepts an
/// optional sign and digits only, so suffixes (`1k`), decimals
/// (`1.0`), exponents (`1e3`), and overflow are all rejected.
fn parse_strict_integer(text: &str) -> Option<i64> {
    text.parse::<i64>().ok()
}

/// Parses a finite SPICE number with an optional scale suffix.
///
/// This deliberately duplicates the small parser in
/// `icstudio_spice::parse_spice_value` (see that function for the
/// suffix rules): `icstudio-spice` depends on `icstudio-schematic`,
/// so this crate cannot call it (dependency cycle), and relocating
/// the original into `icstudio-netlist` would change its error type
/// from `SimError` to `NetlistError`, breaking every existing
/// `icstudio-spice` caller. Keep the two parsers in parity; the
/// `parameter_defs` integration tests exercise the `icstudio-spice`
/// test cases (`1k`, `2.5u`, `1meg`, `10m`, `1e-9`, `1kohm`, `2um`,
/// `150nm`, `1.8V`, `10ohm`, `1kHz`, `1mil`, `nope`) through this one.
fn parse_spice_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut split = text.len();
    while split > 0 {
        if let Ok(number) = text[..split].parse::<f64>() {
            let suffix = text[split..].to_ascii_lowercase();
            let scale = spice_scale(&suffix)?;
            let value = number * scale;
            return value.is_finite().then_some(value);
        }
        split -= 1;
        while split > 0 && !text.is_char_boundary(split) {
            split -= 1;
        }
    }
    None
}

/// Scale factor of a SPICE suffix; see [`parse_spice_number`].
fn spice_scale(suffix: &str) -> Option<f64> {
    if suffix.is_empty() {
        return Some(1.0);
    }
    if suffix.starts_with("meg") {
        return Some(1e6);
    }
    if suffix.starts_with("mil") {
        return Some(25.4e-6);
    }
    match suffix.chars().next().unwrap() {
        't' => Some(1e12),
        'g' => Some(1e9),
        'k' => Some(1e3),
        'm' => Some(1e-3),
        'u' => Some(1e-6),
        'n' => Some(1e-9),
        'p' => Some(1e-12),
        'f' => Some(1e-15),
        'a' => Some(1e-18),
        'v' | 'h' | 'z' | 'o' | 's' | 'w' => Some(1.0),
        _ => None,
    }
}

/// Validates `instance`'s parameters against the typed definitions
/// on `master` (a schematic acting as a subcircuit master).
///
/// For each instance parameter that has a [`ParameterDef`] on
/// `master`, the value must satisfy that definition:
///
/// * `token`: the existing token rules (non-empty, no whitespace or
///   control characters), so SPICE literals and parameter references
///   pass unchanged;
/// * `integer`: a strict `i64` decimal (no suffixes) within
///   `[min, max]` when bounds are declared;
/// * `number`: a finite SPICE number (suffixes allowed) within
///   `[min, max]` when bounds are declared;
/// * `enum`: one of the declared `values`.
///
/// Parameters with no definition on `master` pass through untouched
/// (a documented passthrough: undeclared instance parameters keep
/// their historical behaviour). Hidden definitions
/// (`visible == false`) are validated exactly like visible ones.
/// Errors name the instance, the parameter, and the expected form.
/// This is a pure check: neither value is modified, and netlist
/// output is unchanged by definition validation.
pub fn validate_instance_parameters(
    instance: &Instance,
    master: &Schematic,
) -> Result<(), SchematicError> {
    for (name, value) in instance.parameters() {
        let Some(def) = master.parameter_def(name) else {
            continue;
        };
        let fail = |expected: String| {
            SchematicError(format!(
                "instance '{}' parameter '{name}': expected {expected}, found '{value}'",
                instance.name()
            ))
        };
        match def.param_type {
            ParameterType::Token => {
                if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(fail(
                        "a token value (non-empty, no whitespace or control characters)"
                            .to_string(),
                    ));
                }
            }
            ParameterType::Integer => {
                let Some(parsed) = parse_strict_integer(value) else {
                    return Err(fail("an integer value (strict i64 decimal)".to_string()));
                };
                let min = optional_bound(
                    def.min.as_deref(),
                    name,
                    "integer min",
                    parse_strict_integer,
                    "a strict i64 decimal",
                )?;
                let max = optional_bound(
                    def.max.as_deref(),
                    name,
                    "integer max",
                    parse_strict_integer,
                    "a strict i64 decimal",
                )?;
                if let Some(min) = min
                    && parsed < min
                {
                    return Err(fail(format!(
                        "an integer value >= '{}' (min bound of parameter definition '{name}')",
                        def.min.as_deref().unwrap_or_default()
                    )));
                }
                if let Some(max) = max
                    && parsed > max
                {
                    return Err(fail(format!(
                        "an integer value <= '{}' (max bound of parameter definition '{name}')",
                        def.max.as_deref().unwrap_or_default()
                    )));
                }
            }
            ParameterType::Number => {
                let Some(parsed) = parse_spice_number(value) else {
                    return Err(fail("a finite number (SPICE value)".to_string()));
                };
                let min = optional_bound(
                    def.min.as_deref(),
                    name,
                    "number min",
                    parse_spice_number,
                    "a finite SPICE number",
                )?;
                let max = optional_bound(
                    def.max.as_deref(),
                    name,
                    "number max",
                    parse_spice_number,
                    "a finite SPICE number",
                )?;
                if let Some(min) = min
                    && parsed < min
                {
                    return Err(fail(format!(
                        "a number >= '{}' (min bound of parameter definition '{name}')",
                        def.min.as_deref().unwrap_or_default()
                    )));
                }
                if let Some(max) = max
                    && parsed > max
                {
                    return Err(fail(format!(
                        "a number <= '{}' (max bound of parameter definition '{name}')",
                        def.max.as_deref().unwrap_or_default()
                    )));
                }
            }
            ParameterType::Enum => {
                if !def.values.iter().any(|allowed| allowed == value) {
                    let allowed = def
                        .values
                        .iter()
                        .map(|allowed| format!("'{allowed}'"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(fail(format!("one of {allowed}")));
                }
            }
        }
    }
    Ok(())
}

/// Parses an optional definition bound for
/// [`validate_instance_parameters`], naming the parameter when the
/// persisted bound does not parse in its declared type.
fn optional_bound<T>(
    bound: Option<&str>,
    parameter: &str,
    kind: &str,
    parse: fn(&str) -> Option<T>,
    expected: &str,
) -> Result<Option<T>, SchematicError> {
    bound
        .map(|text| {
            parse(text).ok_or_else(|| {
                SchematicError(format!(
                    "parameter definition '{parameter}' has invalid {kind} bound \
                     '{text}': expected {expected}"
                ))
            })
        })
        .transpose()
}

/// An ordered-port schematic cell with parameters, named instances, and
/// optional graphical data (instance positions and orientations,
/// wires, and net labels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schematic {
    name: String,
    revision: u64,
    ports: Vec<String>,
    /// Non-default per-port electrical directions by port name; the
    /// default [`PinDirection::Bidirectional`] is represented by
    /// absence, never by a stored record.
    port_directions: BTreeMap<String, PinDirection>,
    parameters: BTreeMap<String, String>,
    /// Typed definitions of declared parameters, in declaration
    /// order; empty for a schematic without a parameter schema
    /// (the historical state, serialized as format v1/v2).
    parameter_defs: Vec<ParameterDef>,
    instances: BTreeMap<String, Instance>,
    positions: BTreeMap<String, (i64, i64)>,
    /// Non-default orientations by instance name; the default `R0`
    /// is represented by absence, never by a stored record.
    orientations: BTreeMap<String, Orientation>,
    wires: Vec<Wire>,
    labels: Vec<NetLabel>,
}

impl Schematic {
    /// An empty schematic with a validated name and revision zero.
    pub fn new(name: impl Into<String>) -> Result<Self, SchematicError> {
        let name = name.into();
        validate_name("schematic", &name)?;
        Ok(Schematic {
            name,
            revision: 0,
            ports: Vec::new(),
            port_directions: BTreeMap::new(),
            parameters: BTreeMap::new(),
            parameter_defs: Vec::new(),
            instances: BTreeMap::new(),
            positions: BTreeMap::new(),
            orientations: BTreeMap::new(),
            wires: Vec::new(),
            labels: Vec::new(),
        })
    }

    /// Sets the durable revision; only the store assigns revisions.
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Appends a port; duplicates are rejected.
    ///
    /// The port string is stored verbatim: a bus port `data[3:0]` or a bit
    /// port `data[2]` keeps its spelling and is expanded only when
    /// netlisting. Only the reference syntax is checked here; schematic-wide
    /// bus rules (scalar/bus collisions, bit ranges) are checked by
    /// [`validate`](Schematic::validate).
    pub fn with_port(mut self, port: impl Into<String>) -> Result<Self, SchematicError> {
        let port = port.into();
        parse_net_ref("port", &port)?;
        if self.ports.contains(&port) {
            return Err(SchematicError(format!(
                "port '{port}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.ports.push(port);
        Ok(self)
    }

    /// Sets the electrical direction of a port (set semantics: an
    /// existing direction is replaced, and the default
    /// [`PinDirection::Bidirectional`] clears the record so absence
    /// and `Bidirectional` are one canonical state).
    ///
    /// The port net-reference syntax is checked here; whether the
    /// port exists is a schematic-wide check made by
    /// [`validate`](Schematic::validate), so a direction may be
    /// recorded before its port is added.
    pub fn with_port_direction(
        mut self,
        port: impl Into<String>,
        direction: PinDirection,
    ) -> Result<Self, SchematicError> {
        self.insert_port_direction(&port.into(), direction)?;
        Ok(self)
    }

    /// Adds a parameter; duplicate names are rejected.
    pub fn with_parameter(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, SchematicError> {
        let name = name.into();
        let value = value.into();
        validate_name("parameter", &name)?;
        validate_value("parameter", &value)?;
        if self.parameters.contains_key(&name) {
            return Err(SchematicError(format!(
                "parameter '{name}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.parameters.insert(name, value);
        Ok(self)
    }

    /// Adds a typed definition for a declared parameter; duplicate
    /// definition names are rejected here.
    ///
    /// Only the definition name syntax and uniqueness are checked
    /// here: whether the named parameter is declared, and the
    /// definition's semantic rules (enum values, bounds), are
    /// schematic-wide / intrinsic checks made by
    /// [`validate`](Schematic::validate), so a definition may be
    /// recorded before its parameter is declared (mirroring
    /// [`with_position`](Schematic::with_position)).
    pub fn with_parameter_def(mut self, def: ParameterDef) -> Result<Self, SchematicError> {
        validate_name("parameter", &def.name)?;
        if self
            .parameter_defs
            .iter()
            .any(|existing| existing.name == def.name)
        {
            return Err(SchematicError(format!(
                "parameter definition '{}' already exists in schematic '{}'",
                def.name, self.name
            )));
        }
        self.parameter_defs.push(def);
        Ok(self)
    }

    /// Returns a copy of this schematic with `overrides` applied to its
    /// schematic parameters, leaving this schematic untouched.
    ///
    /// The merged parameter map is this schematic's declared parameters
    /// with each entry of `overrides` substituted in: a name already
    /// declared takes the override value, and a name the schematic does
    /// not declare is added as a new parameter (the same add semantics
    /// as [`with_parameter`](Schematic::with_parameter); a caller that
    /// only substitutes parameters the netlister references will find an
    /// unused added parameter inert). Because `with_parameter` is
    /// add-only, the copy is rebuilt through the public builders feeding
    /// it the merged map, so that method's name/value validation is the
    /// validation applied to every merged entry and its errors propagate
    /// named by parameter. Everything else is copied from this schematic
    /// through the same builders, in the same order the CLI rebuild
    /// uses: the name and revision, ports and their electrical
    /// directions, parameter definitions, instances, instance positions
    /// and orientations, graphical wires, and net labels. The rebuilt schematic is then
    /// checked with [`validate`](Schematic::validate) and that check's
    /// errors propagate too, so an `Ok` result is always a valid
    /// schematic; nothing is written to any store.
    ///
    /// An empty `overrides` map returns a validated clone of this
    /// schematic, which is equal to it whenever this schematic is valid.
    pub fn with_overridden_parameters(
        &self,
        overrides: &BTreeMap<String, String>,
    ) -> Result<Schematic, SchematicError> {
        if overrides.is_empty() {
            let cloned = self.clone();
            cloned.validate()?;
            return Ok(cloned);
        }
        let mut parameters = self.parameters.clone();
        for (name, value) in overrides {
            parameters.insert(name.clone(), value.clone());
        }
        let mut rebuilt = Schematic::new(self.name.clone())?.with_revision(self.revision);
        for port in &self.ports {
            rebuilt = rebuilt.with_port(port.clone())?;
        }
        for (port, direction) in &self.port_directions {
            rebuilt = rebuilt.with_port_direction(port.clone(), *direction)?;
        }
        for (name, value) in &parameters {
            rebuilt = rebuilt
                .with_parameter(name.clone(), value.clone())
                .map_err(|error| {
                    SchematicError(format!("invalid parameter '{name}={value}': {}", error.0))
                })?;
        }
        for def in &self.parameter_defs {
            rebuilt = rebuilt.with_parameter_def(def.clone())?;
        }
        for instance in self.instances.values() {
            rebuilt = rebuilt.with_instance(instance.clone())?;
        }
        for (instance, position) in &self.positions {
            rebuilt = rebuilt.with_position(instance.clone(), *position)?;
        }
        for (instance, orientation) in &self.orientations {
            rebuilt = rebuilt.with_orientation(instance.clone(), *orientation)?;
        }
        for wire in &self.wires {
            rebuilt = rebuilt.with_wire(wire.clone())?;
        }
        for label in &self.labels {
            rebuilt = rebuilt.with_label(label.clone())?;
        }
        rebuilt.validate()?;
        Ok(rebuilt)
    }

    /// Adds a validated instance; duplicate instance names are rejected.
    pub fn with_instance(mut self, instance: Instance) -> Result<Self, SchematicError> {
        instance.validate()?;
        let name = instance.name().to_string();
        if self.instances.contains_key(&name) {
            return Err(SchematicError(format!(
                "instance '{name}' already exists in schematic '{}'",
                self.name
            )));
        }
        self.instances.insert(name, instance);
        Ok(self)
    }

    /// Sets the graphical position of an instance (set semantics: an
    /// existing position is replaced).
    ///
    /// The name and the on-grid, bounded coordinate are checked here;
    /// whether the instance exists is a schematic-wide check made by
    /// [`validate`](Schematic::validate), so a position may be recorded
    /// before its instance is added.
    pub fn with_position(
        mut self,
        instance: impl Into<String>,
        position: (i64, i64),
    ) -> Result<Self, SchematicError> {
        self.insert_position(&instance.into(), position)?;
        Ok(self)
    }

    /// Sets the graphical orientation of an instance (set semantics:
    /// an existing orientation is replaced, and the default
    /// [`Orientation::R0`] clears the record so absence and `R0` are
    /// one canonical state).
    ///
    /// The instance name is checked here; whether the instance exists
    /// is a schematic-wide check made by
    /// [`validate`](Schematic::validate), so an orientation may be
    /// recorded before its instance is added.
    pub fn with_orientation(
        mut self,
        instance: impl Into<String>,
        orientation: Orientation,
    ) -> Result<Self, SchematicError> {
        self.insert_orientation(&instance.into(), orientation)?;
        Ok(self)
    }

    /// Appends a graphical wire; a duplicate wire (endpoints in either
    /// order) is rejected here. Whether the endpoints reference
    /// existing instances and pins is checked by
    /// [`validate`](Schematic::validate).
    pub fn with_wire(mut self, wire: impl Into<Wire>) -> Result<Self, SchematicError> {
        self.insert_wire(wire.into())?;
        Ok(self)
    }

    /// Appends a wire joining two pin references given directly.
    pub fn with_wire_between(self, from: PinRef, to: PinRef) -> Result<Self, SchematicError> {
        self.with_wire(Wire::new(from, to)?)
    }

    /// Appends a wire joining two pin references and carrying editable
    /// via points (validated here; endpoint existence deferred to
    /// [`validate`](Schematic::validate) as for [`with_wire`](Schematic::with_wire)).
    pub fn with_wire_between_via(
        self,
        from: PinRef,
        to: PinRef,
        via: Vec<(i64, i64)>,
    ) -> Result<Self, SchematicError> {
        self.with_wire(Wire::with_via_points(from, to, via)?)
    }

    /// Appends a net label; an identical label (same canonical net and
    /// position) is rejected here. Whether the labelled net is used by
    /// a terminal or port is checked by
    /// [`validate`](Schematic::validate).
    pub fn with_label(mut self, label: impl Into<NetLabel>) -> Result<Self, SchematicError> {
        self.insert_label(label.into())?;
        Ok(self)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn ports(&self) -> &[String] {
        &self.ports
    }

    /// Non-default electrical directions by port name; a port
    /// carrying the default [`PinDirection::Bidirectional`] has no
    /// entry here.
    pub fn port_directions(&self) -> &BTreeMap<String, PinDirection> {
        &self.port_directions
    }

    /// The electrical direction of one port: its recorded
    /// direction, or the default [`PinDirection::Bidirectional`]
    /// when the port (known or not) carries no direction record.
    pub fn port_direction(&self, port: &str) -> PinDirection {
        self.port_directions
            .get(port)
            .copied()
            .unwrap_or(PinDirection::Bidirectional)
    }

    pub fn parameters(&self) -> &BTreeMap<String, String> {
        &self.parameters
    }

    /// Typed definitions of declared parameters, in declaration
    /// order; empty when the schematic carries no parameter schema.
    pub fn parameter_defs(&self) -> &[ParameterDef] {
        &self.parameter_defs
    }

    /// The typed definition of one parameter, if it has one.
    pub fn parameter_def(&self, name: &str) -> Option<&ParameterDef> {
        self.parameter_defs.iter().find(|def| def.name == name)
    }

    pub fn instances(&self) -> &BTreeMap<String, Instance> {
        &self.instances
    }

    /// Graphical instance positions by instance name (grid step
    /// [`SCHEMATIC_GRID`]); empty when no instance was placed.
    pub fn positions(&self) -> &BTreeMap<String, (i64, i64)> {
        &self.positions
    }

    /// The recorded position of one instance, if it was placed.
    pub fn position(&self, instance: &str) -> Option<(i64, i64)> {
        self.positions.get(instance).copied()
    }

    /// Non-default graphical orientations by instance name; an
    /// instance carrying the default [`Orientation::R0`] has no
    /// entry here.
    pub fn orientations(&self) -> &BTreeMap<String, Orientation> {
        &self.orientations
    }

    /// The graphical orientation of one instance: its recorded
    /// orientation, or the default [`Orientation::R0`] when the
    /// instance (known or not) carries no orientation record.
    pub fn orientation(&self, instance: &str) -> Orientation {
        self.orientations.get(instance).copied().unwrap_or_default()
    }

    /// Graphical pin-to-pin wires, in insertion order.
    pub fn wires(&self) -> &[Wire] {
        &self.wires
    }

    /// Net labels, in insertion order.
    pub fn labels(&self) -> &[NetLabel] {
        &self.labels
    }

    /// Inserts or replaces a position (builder semantics: the intrinsic
    /// name/grid/bounds checks run, existence is deferred to
    /// [`validate`](Schematic::validate)).
    pub(crate) fn insert_position(
        &mut self,
        instance: &str,
        position: (i64, i64),
    ) -> Result<(), SchematicError> {
        validate_instance_position(instance, position)?;
        self.positions.insert(instance.to_string(), position);
        Ok(())
    }

    /// Inserts or replaces a position, requiring the instance to exist
    /// (patch semantics).
    pub(crate) fn set_position(
        &mut self,
        instance: &str,
        position: (i64, i64),
    ) -> Result<(), SchematicError> {
        validate_instance_position(instance, position)?;
        if !self.instances.contains_key(instance) {
            return Err(SchematicError(format!(
                "position references unknown instance '{instance}' \
                 in schematic '{}'",
                self.name
            )));
        }
        self.positions.insert(instance.to_string(), position);
        Ok(())
    }

    /// Inserts or replaces an orientation (builder semantics: the
    /// intrinsic instance-name check runs, existence is deferred to
    /// [`validate`](Schematic::validate)). The default
    /// [`Orientation::R0`] is stored as absence, so a schematic that
    /// only ever carries `R0` has no orientation records at all.
    pub(crate) fn insert_orientation(
        &mut self,
        instance: &str,
        orientation: Orientation,
    ) -> Result<(), SchematicError> {
        validate_name("instance", instance)?;
        if orientation == Orientation::R0 {
            self.orientations.remove(instance);
        } else {
            self.orientations.insert(instance.to_string(), orientation);
        }
        Ok(())
    }

    /// Inserts or replaces an orientation, requiring the instance to
    /// exist (patch semantics).
    pub(crate) fn set_orientation(
        &mut self,
        instance: &str,
        orientation: Orientation,
    ) -> Result<(), SchematicError> {
        validate_name("instance", instance)?;
        if !self.instances.contains_key(instance) {
            return Err(SchematicError(format!(
                "orientation references unknown instance '{instance}' \
                 in schematic '{}'",
                self.name
            )));
        }
        self.insert_orientation(instance, orientation)
    }

    /// Inserts or replaces a port direction (builder semantics: the
    /// intrinsic port net-reference check runs, existence is deferred
    /// to [`validate`](Schematic::validate)). The default
    /// [`PinDirection::Bidirectional`] is stored as absence, so a
    /// schematic that only ever carries `Bidirectional` ports has no
    /// direction records at all.
    pub(crate) fn insert_port_direction(
        &mut self,
        port: &str,
        direction: PinDirection,
    ) -> Result<(), SchematicError> {
        parse_net_ref("port", port)?;
        if direction == PinDirection::Bidirectional {
            self.port_directions.remove(port);
        } else {
            self.port_directions.insert(port.to_string(), direction);
        }
        Ok(())
    }

    /// Inserts or replaces a port direction, requiring the port to
    /// exist (patch semantics).
    pub(crate) fn set_port_direction(
        &mut self,
        port: &str,
        direction: PinDirection,
    ) -> Result<(), SchematicError> {
        parse_net_ref("port", port)?;
        if !self.ports.iter().any(|candidate| candidate == port) {
            return Err(SchematicError(format!(
                "port direction references unknown port '{port}' \
                 in schematic '{}'",
                self.name
            )));
        }
        self.insert_port_direction(port, direction)
    }

    /// Appends a wire (builder semantics: endpoint-name syntax and the
    /// duplicate check run, existence/range deferred to validation).
    pub(crate) fn insert_wire(&mut self, wire: Wire) -> Result<(), SchematicError> {
        validate_wire(&wire)?;
        if self.wires.iter().any(|existing| existing.same_wire(&wire)) {
            return Err(SchematicError(format!(
                "duplicate wire between '{}' pin {} and '{}' pin {} \
                 in schematic '{}'",
                wire.from.instance, wire.from.pin, wire.to.instance, wire.to.pin, self.name
            )));
        }
        self.wires.push(wire);
        Ok(())
    }

    /// Appends a wire, requiring both endpoints to reference existing
    /// instances and pins (patch semantics; a later operation in the
    /// same patch may still be validated as a whole).
    pub(crate) fn add_wire(&mut self, wire: Wire) -> Result<(), SchematicError> {
        validate_wire(&wire)?;
        self.check_pin_ref(&wire.from, "wire endpoint")?;
        self.check_pin_ref(&wire.to, "wire endpoint")?;
        self.insert_wire(wire)
    }

    /// Replaces the via list of the wire at `index` (insertion order),
    /// erroring when the index is out of range (patch semantics; the
    /// endpoints are unchanged and the whole patch re-validates).
    pub(crate) fn set_wire_via(
        &mut self,
        index: usize,
        via: Vec<(i64, i64)>,
    ) -> Result<(), SchematicError> {
        let Some(wire) = self.wires.get(index) else {
            return Err(SchematicError(format!(
                "wire index {index} is out of range in schematic '{}' ({} wire(s))",
                self.name,
                self.wires.len()
            )));
        };
        validate_via_points(&via, &wire.from, &wire.to)?;
        self.wires[index].via = via;
        Ok(())
    }

    /// Removes the wire at `index` (insertion order), erroring when the
    /// index is out of range (patch semantics; the whole patch
    /// re-validates). This is the index-addressed counterpart of
    /// [`remove_wire`](Schematic::remove_wire), for callers that already
    /// hold the wire's IR index (the UI selection identity).
    pub(crate) fn remove_wire_at_index(&mut self, index: usize) -> Result<(), SchematicError> {
        if index >= self.wires.len() {
            return Err(SchematicError(format!(
                "wire index {index} is out of range in schematic '{}' ({} wire(s))",
                self.name,
                self.wires.len()
            )));
        }
        self.wires.remove(index);
        Ok(())
    }

    /// Removes the wire joining the same two pins (in either order),
    /// erroring when no such wire exists (patch semantics).
    pub(crate) fn remove_wire(&mut self, wire: &Wire) -> Result<(), SchematicError> {
        validate_wire(wire)?;
        match self
            .wires
            .iter()
            .position(|existing| existing.same_wire(wire))
        {
            Some(index) => {
                self.wires.remove(index);
                Ok(())
            }
            None => Err(SchematicError(format!(
                "wire between '{}' pin {} and '{}' pin {} does not exist \
                 in schematic '{}'",
                wire.from.instance, wire.from.pin, wire.to.instance, wire.to.pin, self.name
            ))),
        }
    }

    /// Appends a label (builder semantics: intrinsic net/position checks
    /// and the identical-label duplicate check run; whether the net is
    /// used is deferred to validation).
    pub(crate) fn insert_label(&mut self, label: NetLabel) -> Result<(), SchematicError> {
        validate_label(&label)?;
        let key = label.canonical_key()?;
        for existing in &self.labels {
            if existing.canonical_key()? == key {
                return Err(SchematicError(format!(
                    "duplicate label for net '{}' at ({}, {}) in schematic '{}'",
                    label.net, label.position.0, label.position.1, self.name
                )));
            }
        }
        self.labels.push(label);
        Ok(())
    }

    /// Appends a label (patch semantics; the used-net check runs when
    /// the whole patch is re-validated).
    pub(crate) fn add_label(&mut self, label: NetLabel) -> Result<(), SchematicError> {
        self.insert_label(label)
    }

    /// Removes a label (patch semantics). An exact `(net, position)`
    /// match is removed first; otherwise the first label carrying the
    /// same (canonical) net is removed, which is what a label-by-net
    /// removal (`PatchOp::remove_label("out")`, anchored at the origin
    /// by the `From` conversion) selects. Erroring when the schematic
    /// carries no such label.
    pub(crate) fn remove_label(&mut self, label: &NetLabel) -> Result<(), SchematicError> {
        validate_label(label)?;
        let key = label.canonical_key()?;
        let exact = self
            .labels
            .iter()
            .position(|existing| existing.canonical_key().ok() == Some(key.clone()));
        let target = exact.or_else(|| {
            let net = parse_net_ref("label", &label.net).ok()?;
            self.labels.iter().position(|existing| {
                parse_net_ref("label", &existing.net).ok().as_ref() == Some(&net)
            })
        });
        match target {
            Some(index) => {
                self.labels.remove(index);
                Ok(())
            }
            None => Err(SchematicError(format!(
                "label for net '{}' at ({}, {}) does not exist in schematic '{}'",
                label.net, label.position.0, label.position.1, self.name
            ))),
        }
    }

    /// Checks that a pin reference names an existing instance and a pin
    /// index inside that instance's terminals.
    pub(crate) fn check_pin_ref(
        &self,
        pin_ref: &PinRef,
        context: &str,
    ) -> Result<(), SchematicError> {
        validate_pin_ref(pin_ref)?;
        let Some(instance) = self.instances.get(&pin_ref.instance) else {
            return Err(SchematicError(format!(
                "{context} references unknown instance '{}' in schematic '{}'",
                pin_ref.instance, self.name
            )));
        };
        if pin_ref.pin >= instance.terminals().len() {
            return Err(SchematicError(format!(
                "{context} references pin {} of instance '{}' but it has \
                 {} terminals in schematic '{}'",
                pin_ref.pin,
                pin_ref.instance,
                instance.terminals().len(),
                self.name
            )));
        }
        Ok(())
    }

    /// Removes a port, erroring when it does not exist.
    pub(crate) fn remove_port(&mut self, port: &str) -> Result<(), SchematicError> {
        match self.ports.iter().position(|candidate| candidate == port) {
            Some(index) => {
                self.ports.remove(index);
                self.port_directions.remove(port);
                Ok(())
            }
            None => Err(SchematicError(format!(
                "port '{port}' does not exist in schematic '{}'",
                self.name
            ))),
        }
    }

    /// Inserts or replaces a schematic parameter (patch semantics).
    pub(crate) fn set_parameter(&mut self, name: &str, value: &str) -> Result<(), SchematicError> {
        validate_name("parameter", name)?;
        validate_value("parameter", value)?;
        self.parameters.insert(name.to_string(), value.to_string());
        Ok(())
    }

    /// Removes a schematic parameter, erroring when it does not exist.
    pub(crate) fn remove_parameter(&mut self, name: &str) -> Result<(), SchematicError> {
        if self.parameters.remove(name).is_none() {
            return Err(SchematicError(format!(
                "parameter '{name}' does not exist in schematic '{}'",
                self.name
            )));
        }
        Ok(())
    }

    /// Inserts or replaces a parameter definition by name (patch
    /// semantics: `set`, unlike the add-only
    /// [`with_parameter_def`](Schematic::with_parameter_def)).
    /// Whether the named parameter is declared is re-checked when
    /// the whole patch validates.
    pub(crate) fn set_parameter_def(&mut self, def: ParameterDef) -> Result<(), SchematicError> {
        validate_name("parameter", &def.name)?;
        match self
            .parameter_defs
            .iter_mut()
            .find(|existing| existing.name == def.name)
        {
            Some(existing) => *existing = def,
            None => self.parameter_defs.push(def),
        }
        Ok(())
    }

    /// Removes a parameter definition, erroring when it does not exist.
    pub(crate) fn remove_parameter_def(&mut self, name: &str) -> Result<(), SchematicError> {
        match self
            .parameter_defs
            .iter()
            .position(|existing| existing.name == name)
        {
            Some(index) => {
                self.parameter_defs.remove(index);
                Ok(())
            }
            None => Err(SchematicError(format!(
                "parameter definition '{name}' does not exist in schematic '{}'",
                self.name
            ))),
        }
    }

    /// Removes an instance, erroring when it does not exist.
    ///
    /// The instance's graphical position and orientation and any wires
    /// touching it are
    /// removed with it (there is no patch operation to delete a
    /// position, so cascading keeps removal usable); labels are left
    /// in place and may be removed by a companion operation before the
    /// whole patch re-validates.
    pub(crate) fn remove_instance(&mut self, name: &str) -> Result<(), SchematicError> {
        if self.instances.remove(name).is_none() {
            return Err(SchematicError(format!(
                "instance '{name}' does not exist in schematic '{}'",
                self.name
            )));
        }
        self.positions.remove(name);
        self.orientations.remove(name);
        self.wires
            .retain(|wire| wire.from.instance != name && wire.to.instance != name);
        Ok(())
    }

    /// Inserts or replaces one parameter of an existing instance.
    pub(crate) fn set_instance_parameter(
        &mut self,
        instance: &str,
        name: &str,
        value: &str,
    ) -> Result<(), SchematicError> {
        let target = self.instances.get_mut(instance).ok_or_else(|| {
            SchematicError(format!(
                "instance '{instance}' does not exist in schematic '{}'",
                self.name
            ))
        })?;
        target.set_parameter(name, value)
    }

    /// Re-checks the schematic invariants (constructors already enforce them).
    ///
    /// Beyond the per-name and per-instance checks enforced by the
    /// constructors, this checks the schematic-wide bus rules over every
    /// port and instance terminal: a base name cannot be both a scalar net
    /// and a bus (bit-selects count as bus uses); a bit-select must lie
    /// inside a declared bus range for its base when one is declared; and
    /// ports must not expand to the same scalar net twice.
    ///
    /// It also checks the parameter definitions: names are unique,
    /// every definition names a declared parameter, and each
    /// definition satisfies its intrinsic rules (see
    /// `validate_parameter_def`).
    ///
    /// It also checks the graphical data: positions name existing
    /// instances and sit on the grid; orientations name existing
    /// instances; wire endpoints name existing
    /// instances and pins and no wire is duplicated (endpoint order is
    /// ignored); label nets are valid references used by some terminal
    /// or port; and resolving the wire/label connectivity succeeds (no
    /// wire joins pins of different widths and no electrical component
    /// carries two different labels).
    pub fn validate(&self) -> Result<(), SchematicError> {
        validate_name("schematic", &self.name)?;
        let mut ports = std::collections::BTreeSet::new();
        for port in &self.ports {
            parse_net_ref("port", port)?;
            if !ports.insert(port) {
                return Err(SchematicError(format!("duplicate port '{port}'")));
            }
        }
        for (name, value) in &self.parameters {
            validate_name("parameter", name)?;
            validate_value("parameter", value)?;
        }
        self.validate_parameter_defs()?;
        for (key, instance) in &self.instances {
            if key != instance.name() {
                return Err(SchematicError(format!(
                    "instance map key '{key}' is inconsistent"
                )));
            }
            instance.validate()?;
        }
        self.validate_bus_references()?;
        self.validate_graphical()
    }

    /// The schematic-wide parameter-definition rules (see
    /// [`validate`](Schematic::validate)): unique names, every
    /// definition naming a declared parameter, and each
    /// definition's intrinsic rules.
    fn validate_parameter_defs(&self) -> Result<(), SchematicError> {
        let mut seen = std::collections::BTreeSet::new();
        for def in &self.parameter_defs {
            validate_parameter_def(def)?;
            if !seen.insert(def.name.as_str()) {
                return Err(SchematicError(format!(
                    "duplicate parameter definition '{}' in schematic '{}'",
                    def.name, self.name
                )));
            }
            if !self.parameters.contains_key(&def.name) {
                return Err(SchematicError(format!(
                    "parameter definition '{}' in schematic '{}' does not name a \
                     declared parameter",
                    def.name, self.name
                )));
            }
        }
        Ok(())
    }

    /// The schematic-wide graphical rules (see [`validate`](Schematic::validate)).
    fn validate_graphical(&self) -> Result<(), SchematicError> {
        use std::collections::BTreeSet;

        for (instance, position) in &self.positions {
            validate_instance_position(instance, *position)?;
            if !self.instances.contains_key(instance) {
                return Err(SchematicError(format!(
                    "position references unknown instance '{instance}' \
                     in schematic '{}'",
                    self.name
                )));
            }
        }

        // Port directions are keyed by port name, so a duplicate
        // record cannot be represented here (the codec rejects a
        // second record for one port while reading); what remains
        // is the net-reference syntax and existence check.
        for port in self.port_directions.keys() {
            parse_net_ref("port", port)?;
            if !self.ports.iter().any(|candidate| candidate == port) {
                return Err(SchematicError(format!(
                    "port direction references unknown port '{port}' \
                     in schematic '{}'",
                    self.name
                )));
            }
        }

        // Orientations are keyed by instance name, so a duplicate
        // record cannot be represented here (the codec rejects a
        // second record for one instance while reading); what
        // remains is the name syntax and existence check.
        for instance in self.orientations.keys() {
            validate_name("instance", instance)?;
            if !self.instances.contains_key(instance) {
                return Err(SchematicError(format!(
                    "orientation references unknown instance '{instance}' \
                     in schematic '{}'",
                    self.name
                )));
            }
        }

        let mut seen_wires = BTreeSet::new();
        for wire in &self.wires {
            validate_wire(wire)?;
            self.check_pin_ref(&wire.from, "wire endpoint")?;
            self.check_pin_ref(&wire.to, "wire endpoint")?;
            if !seen_wires.insert(wire.canonical_key()) {
                return Err(SchematicError(format!(
                    "duplicate wire between '{}' pin {} and '{}' pin {} \
                     in schematic '{}'",
                    wire.from.instance, wire.from.pin, wire.to.instance, wire.to.pin, self.name
                )));
            }
        }

        // Every scalar bit a label claims must be used by some port or
        // non-empty terminal (a bus label therefore needs every one of
        // its bits used).
        let mut used_bits = BTreeSet::new();
        for port in &self.ports {
            used_bits.extend(parse_net_ref("port", port)?.bits());
        }
        for instance in self.instances.values() {
            for terminal in instance.terminals() {
                if !terminal.is_empty() {
                    used_bits.extend(parse_net_ref("net", terminal)?.bits());
                }
            }
        }
        let mut seen_labels = BTreeSet::new();
        for label in &self.labels {
            validate_label(label)?;
            if !seen_labels.insert(label.canonical_key()?) {
                return Err(SchematicError(format!(
                    "duplicate label for net '{}' at ({}, {}) in schematic '{}'",
                    label.net, label.position.0, label.position.1, self.name
                )));
            }
            for bit in parse_net_ref("label", &label.net)?.bits() {
                if !used_bits.contains(&bit) {
                    return Err(SchematicError(format!(
                        "label net '{}' is not used by any terminal or port \
                         in schematic '{}'",
                        label.net, self.name
                    )));
                }
            }
        }

        // Surface connectivity errors (wire width mismatches and
        // conflicting labels on one component) as validation errors;
        // the netlister runs the same resolution.
        self.resolved_pin_bits()?;
        Ok(())
    }

    /// Resolves every instance pin to the scalar net names it connects
    /// to, applying wires and labels over the named terminals.
    ///
    /// Connectivity is a union-find over `(instance, pin)` endpoints
    /// (expanded per scalar bit for bus terminals): endpoints sharing
    /// a named bit are joined, and each wire joins the corresponding
    /// bits of its two pins (an empty terminal adopts the width of the
    /// pins it is wired to; wiring pins of two different named widths
    /// is an error).
    ///
    /// Each component's scalar name is, in priority order: an explicit
    /// label applying to the component (two different applicable
    /// labels are an error), else a port bit present in the component
    /// (ports in declaration order, so a wire onto a port-connected
    /// pin stays on that port), else the first non-empty terminal bit
    /// in `(instance, pin)` order, else a synthetic `wire_<n>` numbered
    /// from 0 in order of the components' first members.
    ///
    /// Returns, per `(instance, pin)`, the resolved scalar bits in
    /// normalized (descending-index) order. A schematic with no wires
    /// or labels resolves every pin to its own terminal bits, so
    /// named-only designs netlist exactly as before.
    pub(crate) fn resolved_pin_bits(
        &self,
    ) -> Result<BTreeMap<(String, usize), Vec<String>>, SchematicError> {
        use std::collections::{BTreeMap, BTreeSet};

        // Pins in deterministic order, with their named bits (empty
        // terminals have none) and named widths.
        let mut pin_keys: Vec<(String, usize)> = Vec::new();
        let mut named_bits: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
        for instance in self.instances.values() {
            for (pin, terminal) in instance.terminals().iter().enumerate() {
                let key = (instance.name().to_string(), pin);
                let bits = if terminal.is_empty() {
                    Vec::new()
                } else {
                    parse_net_ref("net", terminal)?.bits()
                };
                named_bits.insert(key.clone(), bits);
                pin_keys.push(key);
            }
        }
        for wire in &self.wires {
            self.check_pin_ref(&wire.from, "wire endpoint")?;
            self.check_pin_ref(&wire.to, "wire endpoint")?;
        }

        // Effective width per pin: a wire component's named pins must
        // all share one width; empty pins adopt it (or 1 when unnamed).
        let mut pin_union = UnionFind::new();
        for key in &pin_keys {
            pin_union.insert(key.clone());
        }
        for wire in &self.wires {
            pin_union.union(
                &(wire.from.instance.clone(), wire.from.pin),
                &(wire.to.instance.clone(), wire.to.pin),
            );
        }
        let mut width_by_root: BTreeMap<(String, usize), BTreeSet<usize>> = BTreeMap::new();
        for key in &pin_keys {
            let root = pin_union.find(key);
            let bits = &named_bits[key];
            if !bits.is_empty() {
                width_by_root.entry(root).or_default().insert(bits.len());
            }
        }
        let mut effective_width: BTreeMap<(String, usize), usize> = BTreeMap::new();
        for key in &pin_keys {
            let root = pin_union.find(key);
            let widths = width_by_root.get(&root);
            let width = match widths {
                Some(set) if set.len() > 1 => {
                    let members: Vec<String> = pin_keys
                        .iter()
                        .filter(|candidate| pin_union.find(candidate) == root)
                        .map(|(instance, pin)| format!("'{instance}' pin {pin}"))
                        .collect();
                    let list = set
                        .iter()
                        .map(usize::to_string)
                        .collect::<Vec<_>>()
                        .join(" and ");
                    return Err(SchematicError(format!(
                        "wire in schematic '{}' connects pins of different \
                         widths ({list}): {}",
                        self.name,
                        members.join(", ")
                    )));
                }
                Some(set) => *set.iter().next().unwrap_or(&1),
                None => 1,
            };
            effective_width.insert(key.clone(), width);
        }

        // Bit-level nodes, unioned by shared named bit and by wires.
        type BitNode = (String, usize, usize);
        let mut nodes: Vec<BitNode> = Vec::new();
        for (instance, pin) in &pin_keys {
            for bit in 0..effective_width[&(instance.clone(), *pin)] {
                nodes.push((instance.clone(), *pin, bit));
            }
        }
        let node_named_bit =
            |node: &BitNode, named_bits: &BTreeMap<(String, usize), Vec<String>>| {
                named_bits
                    .get(&(node.0.clone(), node.1))
                    .and_then(|bits| bits.get(node.2).cloned())
            };
        let mut node_union = UnionFind::new();
        for node in &nodes {
            node_union.insert(node.clone());
        }
        let mut first_by_bit: BTreeMap<String, BitNode> = BTreeMap::new();
        for node in &nodes {
            if let Some(bit) = node_named_bit(node, &named_bits) {
                match first_by_bit.get(&bit) {
                    Some(first) => node_union.union(&first.clone(), node),
                    None => {
                        first_by_bit.insert(bit, node.clone());
                    }
                }
            }
        }
        for wire in &self.wires {
            let from_key = (wire.from.instance.clone(), wire.from.pin);
            let to_key = (wire.to.instance.clone(), wire.to.pin);
            let width = effective_width[&from_key];
            debug_assert_eq!(width, effective_width[&to_key]);
            for bit in 0..width {
                node_union.union(
                    &(wire.from.instance.clone(), wire.from.pin, bit),
                    &(wire.to.instance.clone(), wire.to.pin, bit),
                );
            }
        }

        // Components in order of their first member.
        let mut components: BTreeMap<BitNode, Vec<BitNode>> = BTreeMap::new();
        for node in &nodes {
            components
                .entry(node_union.find(node))
                .or_default()
                .push(node.clone());
        }
        let mut component_list: Vec<Vec<BitNode>> = components.into_values().collect();
        component_list.sort_by_key(|members| members.first().cloned());

        let label_refs: Vec<NetRef> = self
            .labels
            .iter()
            .map(|label| parse_net_ref("label", &label.net))
            .collect::<Result<Vec<_>, _>>()?;
        let mut port_bits_in_order: Vec<String> = Vec::new();
        for port in &self.ports {
            port_bits_in_order.extend(parse_net_ref("port", port)?.bits());
        }

        let mut node_name: BTreeMap<BitNode, String> = BTreeMap::new();
        let mut synthetic = 0usize;
        for members in &component_list {
            let named: Vec<String> = members
                .iter()
                .filter_map(|node| node_named_bit(node, &named_bits))
                .collect();
            let mut candidates = BTreeSet::new();
            for label_ref in &label_refs {
                for bit in label_ref.bits() {
                    if named.contains(&bit) {
                        candidates.insert(bit);
                    }
                }
            }
            if candidates.len() > 1 {
                let mut iter = candidates.iter();
                let first = iter.next().expect("two candidates");
                let second = iter.next().expect("two candidates");
                let (instance, pin, _) = &members[0];
                return Err(SchematicError(format!(
                    "conflicting net labels '{first}' and '{second}' on the \
                     same electrical net in schematic '{}' at instance \
                     '{instance}' pin {pin}",
                    self.name
                )));
            }
            let resolved = if let Some(label) = candidates.iter().next() {
                label.clone()
            } else if let Some(port_bit) = port_bits_in_order.iter().find(|bit| named.contains(bit))
            {
                port_bit.clone()
            } else if let Some(first_named) = named.first() {
                first_named.clone()
            } else {
                let name = format!("wire_{synthetic}");
                synthetic += 1;
                name
            };
            for member in members {
                node_name.insert(member.clone(), resolved.clone());
            }
        }

        let mut resolved: BTreeMap<(String, usize), Vec<String>> = BTreeMap::new();
        for (instance, pin) in &pin_keys {
            resolved.insert((instance.clone(), *pin), Vec::new());
        }
        for node in &nodes {
            resolved
                .get_mut(&(node.0.clone(), node.1))
                .expect("pin initialised above")
                .push(node_name[node].clone());
        }
        Ok(resolved)
    }

    /// The schematic-wide bus rules, over ports then instances in name order.
    fn validate_bus_references(&self) -> Result<(), SchematicError> {
        use std::collections::{BTreeMap, BTreeSet};

        // (reference, stored text, human-readable context) in deterministic order.
        let mut references: Vec<(NetRef, String, String)> = Vec::new();
        for port in &self.ports {
            references.push((
                parse_net_ref("port", port)?,
                port.clone(),
                format!("port '{port}'"),
            ));
        }
        for instance in self.instances.values() {
            for terminal in instance.terminals() {
                if terminal.is_empty() {
                    // Wire-connected only: no net reference to check.
                    continue;
                }
                references.push((
                    parse_net_ref("net", terminal)?,
                    terminal.clone(),
                    format!("instance '{}' terminal '{terminal}'", instance.name()),
                ));
            }
        }

        // A base name is either scalar or bus-like, never both.
        let mut scalar_by_base: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut bus_by_base: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (reference, text, context) in &references {
            let base = reference.base().to_string();
            if reference.is_bus_like() {
                if let Some((scalar_text, scalar_context)) = scalar_by_base.get(&base) {
                    return Err(SchematicError(format!(
                        "schematic '{}' mixes scalar net '{scalar_text}' at {scalar_context} with bus net '{text}' at {context}: base name '{base}' cannot be both a scalar net and a bus",
                        self.name
                    )));
                }
                bus_by_base
                    .entry(base)
                    .or_insert_with(|| (text.clone(), context.clone()));
            } else if let Some((bus_text, bus_context)) = bus_by_base.get(&base) {
                return Err(SchematicError(format!(
                    "schematic '{}' mixes scalar net '{text}' at {context} with bus net '{bus_text}' at {bus_context}: base name '{base}' cannot be both a scalar net and a bus",
                    self.name
                )));
            } else {
                scalar_by_base
                    .entry(base)
                    .or_insert_with(|| (text.clone(), context.clone()));
            }
        }

        // Declared bus ranges per base, from whole-bus references. A
        // bit-select must be covered by at least one declared range for its
        // base; with no declaration the bit stands on its own.
        let mut declared: BTreeMap<String, Vec<(u16, u16, String)>> = BTreeMap::new();
        for (reference, text, _) in &references {
            if let NetRef::Bus { base, high, low } = reference {
                declared
                    .entry(base.clone())
                    .or_default()
                    .push((*low, *high, text.clone()));
            }
        }
        for (reference, _, context) in &references {
            if let NetRef::Bit { base, index } = reference {
                let Some(ranges) = declared.get(base) else {
                    continue;
                };
                if !ranges
                    .iter()
                    .any(|(low, high, _)| (*low..=*high).contains(index))
                {
                    let list = ranges
                        .iter()
                        .map(|(_, _, text)| text.as_str())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(SchematicError(format!(
                        "{context} selects bit {index} which is outside the declared bus range(s) {list} for base '{base}' in schematic '{}'",
                        self.name
                    )));
                }
            }
        }

        // Ports expand to scalar nets; two ports must not claim the same bit.
        let mut expanded_ports = BTreeSet::new();
        for port in &self.ports {
            for bit in parse_net_ref("port", port)?.bits() {
                if !expanded_ports.insert(bit.clone()) {
                    return Err(SchematicError(format!(
                        "duplicate port '{port}' in schematic '{}': ports expand to the same scalar net '{bit}'",
                        self.name
                    )));
                }
            }
        }
        Ok(())
    }

    /// Binds every primitive instance to a device in `package`.
    ///
    /// A primitive instance's model or value must name a package device; its
    /// terminal count must match the device pin count; and the device's
    /// default parameters are merged under the instance's parameters (instance
    /// values win). Subcircuit instances are skipped. The receiver is not
    /// mutated: the bound schematic is returned.
    pub fn bind_package(&self, package: &DevicePackage) -> Result<Schematic, SchematicError> {
        package
            .validate()
            .map_err(|error| SchematicError(error.0))?;
        let mut bound = self.clone();
        for (name, instance) in &self.instances {
            if !matches!(instance.master(), Master::Primitive(_)) {
                continue;
            }
            let model = instance.model_or_value();
            let Some(device) = package.device(model) else {
                return Err(SchematicError(format!(
                    "instance '{name}' references unknown device model '{model}' in package '{}'",
                    package.name()
                )));
            };
            if instance.terminals().len() != device.terminals.len() {
                return Err(SchematicError(format!(
                    "instance '{name}' has {} terminals but device '{model}' has {} pins",
                    instance.terminals().len(),
                    device.terminals.len()
                )));
            }
            let mut parameters = device.parameters.clone();
            for (key, value) in instance.parameters() {
                parameters.insert(key.clone(), value.clone());
            }
            bound
                .instances
                .get_mut(name)
                .expect("instance exists in the cloned schematic")
                .parameters = parameters;
        }
        Ok(bound)
    }
}

/// Union-find over ordered keys whose representative is always the
/// smallest member, so grouping is independent of union order.
struct UnionFind<T: Ord + Clone> {
    parent: BTreeMap<T, T>,
}

impl<T: Ord + Clone> UnionFind<T> {
    fn new() -> Self {
        UnionFind {
            parent: BTreeMap::new(),
        }
    }

    fn insert(&mut self, key: T) {
        self.parent.entry(key.clone()).or_insert(key);
    }

    fn find(&mut self, key: &T) -> T {
        let mut root = key.clone();
        loop {
            let parent = self
                .parent
                .get(&root)
                .cloned()
                .unwrap_or_else(|| root.clone());
            if parent == root {
                break;
            }
            root = parent;
        }
        let mut current = key.clone();
        while current != root {
            let next = self
                .parent
                .get(&current)
                .cloned()
                .unwrap_or_else(|| root.clone());
            self.parent.insert(current.clone(), root.clone());
            current = next;
        }
        root
    }

    fn union(&mut self, a: &T, b: &T) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a == root_b {
            return;
        }
        if root_a < root_b {
            self.parent.insert(root_b, root_a);
        } else {
            self.parent.insert(root_a, root_b);
        }
    }
}
