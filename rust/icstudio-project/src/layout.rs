//! Hierarchical layout data model and GDSII round trip.
//!
//! Integer-only geometry in GDSII database units (DBU): the model stores
//! signed 64-bit coordinates and the writer constrains them to GDSII's signed
//! 32-bit stream range instead of truncating. Hierarchy is a DAG of cells with
//! named instances of the eight GDS `STRANS` transforms.
//!
//! The GDSII stream format is a public specification; this is a clean-room
//! implementation of the subset ICStudio reads and writes: `HEADER`,
//! `BGNLIB`, `LIBNAME`, `UNITS`, structures with `BOUNDARY`/`PATH`/`SREF`
//! elements, and `ENDLIB`. GDSII has no instance-name record, so instance
//! names are persisted as element properties (`PROPATTR`/`PROPVALUE`) and
//! synthesized deterministically when absent. GDSII also has no explicit
//! top-cell marker: the writer emits the top structure last and the reader
//! takes the last structure as the top cell.

use std::collections::{BTreeMap, BTreeSet};

use crate::gds;

/// GDSII version written into `HEADER` (version 6, the current stream format).
const GDS_VERSION: i16 = 600;
/// User unit assumed by the writer when emitting `UNITS`: one micrometre.
const USER_UNIT_METERS: f64 = 1e-6;
/// One record holds at most 65535 bytes: 4 framing bytes + 8 per XY point.
const MAX_XY_POINTS: usize = 8191;
/// GDSII `LIBNAME` limit.
const LIBNAME_MAX_BYTES: usize = 44;
/// GDSII `STRNAME`/`SNAME` limit.
const STRNAME_MAX_BYTES: usize = 32;
/// GDSII `PROPVALUE` limit.
const PROPVALUE_MAX_BYTES: usize = 128;

/// GDSII data types.
const DATA_NODATA: u8 = 0x00;
const DATA_BITARRAY: u8 = 0x01;
const DATA_INT2: u8 = 0x02;
const DATA_INT4: u8 = 0x03;
const DATA_REAL8: u8 = 0x05;
const DATA_ASCII: u8 = 0x06;

/// GDSII record types used by the layout reader and writer.
mod record {
    pub const HEADER: u8 = 0x00;
    pub const BGNLIB: u8 = 0x01;
    pub const LIBNAME: u8 = 0x02;
    pub const UNITS: u8 = 0x03;
    pub const ENDLIB: u8 = 0x04;
    pub const BGNSTR: u8 = 0x05;
    pub const STRNAME: u8 = 0x06;
    pub const ENDSTR: u8 = 0x07;
    pub const BOUNDARY: u8 = 0x08;
    pub const PATH: u8 = 0x09;
    pub const SREF: u8 = 0x0A;
    pub const LAYER: u8 = 0x0D;
    pub const DATATYPE: u8 = 0x0E;
    pub const WIDTH: u8 = 0x0F;
    pub const XY: u8 = 0x10;
    pub const ENDEL: u8 = 0x11;
    pub const SNAME: u8 = 0x12;
    pub const STRANS: u8 = 0x1A;
    pub const MAG: u8 = 0x1B;
    pub const ANGLE: u8 = 0x1C;
    pub const PATHTYPE: u8 = 0x21;
    pub const PROPATTR: u8 = 0x2B;
    pub const PROPVALUE: u8 = 0x2C;
    pub const BGNEXTN: u8 = 0x30;
    pub const ENDEXTN: u8 = 0x31;
}

/// Error raised by layout validation and GDSII encoding/decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutError(pub String);

impl LayoutError {
    fn new(message: impl Into<String>) -> Self {
        LayoutError(message.into())
    }
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LayoutError {}

impl From<gds::GdsError> for LayoutError {
    fn from(error: gds::GdsError) -> Self {
        LayoutError::new(error.0)
    }
}

/// Exact axis-aligned rectangle in signed 64-bit database units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rect {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl Rect {
    /// Validate and construct. Rejects inverted extents.
    pub fn new(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Result<Self, LayoutError> {
        let rect = Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        };
        rect.validate()?;
        Ok(rect)
    }

    /// Reject inverted extents.
    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.min_x > self.max_x || self.min_y > self.max_y {
            return Err(LayoutError::new(format!(
                "invalid rectangle [{},{}]..[{},{}]",
                self.min_x, self.min_y, self.max_x, self.max_y
            )));
        }
        Ok(())
    }
}

/// Element geometry. Coordinates are database units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Geometry {
    /// Axis-aligned filled rectangle.
    Rectangle(Rect),
    /// Open polyline with a total width.
    Path { points: Vec<(i64, i64)>, width: i64 },
    /// Filled polygon; the closing point is implied.
    Polygon(Vec<(i64, i64)>),
}

/// One drawn element bound to a layer/datatype pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutShape {
    pub layer: u16,
    pub datatype: u16,
    pub geometry: Geometry,
}

impl LayoutShape {
    /// Validate the geometry, layer/datatype ranges and point counts.
    pub fn validate(&self) -> Result<(), LayoutError> {
        match &self.geometry {
            Geometry::Rectangle(rect) => rect.validate(),
            Geometry::Path { points, width } => {
                if points.len() < 2 {
                    return Err(LayoutError::new(
                        "path must contain at least 2 points".to_string(),
                    ));
                }
                if *width < 0 {
                    return Err(LayoutError::new(format!(
                        "path width must be non-negative, found {width}"
                    )));
                }
                Ok(())
            }
            Geometry::Polygon(points) => {
                if points.len() < 3 {
                    return Err(LayoutError::new(
                        "polygon must contain at least 3 points".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// The eight GDS `STRANS` transform combinations.
///
/// The GDS transform is a reflection about the X axis (when mirrored),
/// followed by a counterclockwise rotation. `MY` is the 180-degree-rotated X
/// mirror and `MYR90` the 270-degree-rotated one, so the names denote the
/// resulting axis flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Transform {
    R0,
    R90,
    R180,
    R270,
    MX,
    MY,
    MXR90,
    MYR90,
}

impl Transform {
    /// Whether the GDS `STRANS` reflection bit is set.
    fn mirrored(self) -> bool {
        matches!(
            self,
            Transform::MX | Transform::MY | Transform::MXR90 | Transform::MYR90
        )
    }

    /// Counterclockwise rotation in degrees, applied after the mirror.
    fn angle(self) -> i32 {
        match self {
            Transform::R0 | Transform::MX => 0,
            Transform::R90 | Transform::MXR90 => 90,
            Transform::R180 | Transform::MY => 180,
            Transform::R270 | Transform::MYR90 => 270,
        }
    }

    /// Decode a GDS `STRANS` mirror bit plus `ANGLE` value.
    fn from_gds(mirrored: bool, angle: f64) -> Result<Self, LayoutError> {
        if !angle.is_finite() {
            return Err(LayoutError::new(format!(
                "GDSII SREF angle must be finite, found {angle}"
            )));
        }
        let rounded = angle.round();
        if (angle - rounded).abs() > 1e-9 {
            return Err(LayoutError::new(format!(
                "GDSII SREF angle must be a multiple of 90 degrees, found {angle}"
            )));
        }
        let normalized = (rounded as i64).rem_euclid(360);
        match (mirrored, normalized) {
            (false, 0) => Ok(Transform::R0),
            (false, 90) => Ok(Transform::R90),
            (false, 180) => Ok(Transform::R180),
            (false, 270) => Ok(Transform::R270),
            (true, 0) => Ok(Transform::MX),
            (true, 90) => Ok(Transform::MXR90),
            (true, 180) => Ok(Transform::MY),
            (true, 270) => Ok(Transform::MYR90),
            _ => Err(LayoutError::new(format!(
                "unsupported GDSII SREF transform: mirror {mirrored}, angle {angle}"
            ))),
        }
    }
}

/// A named placement of another cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub name: String,
    pub cell: String,
    pub origin: (i64, i64),
    pub transform: Transform,
}

/// One layout cell: drawn shapes plus instances of other cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutCell {
    pub name: String,
    pub shapes: Vec<LayoutShape>,
    pub instances: Vec<Instance>,
}

/// Hierarchical layout library.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub name: String,
    /// Physical length of one database unit, in meters (the GDS user unit).
    pub dbu_in_meters: f64,
    /// Name of the top cell.
    pub top: String,
    pub cells: BTreeMap<String, LayoutCell>,
}

impl Layout {
    /// Validate the hierarchy: names, references, cell-graph acyclicity,
    /// database unit, and shape geometry.
    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.name.is_empty() {
            return Err(LayoutError::new("layout name must not be empty"));
        }
        if !self.dbu_in_meters.is_finite() || self.dbu_in_meters <= 0.0 {
            return Err(LayoutError::new(format!(
                "database unit must be finite and positive, found {}",
                self.dbu_in_meters
            )));
        }
        if self.top.is_empty() {
            return Err(LayoutError::new("top cell name must not be empty"));
        }
        if !self.cells.contains_key(&self.top) {
            return Err(LayoutError::new(format!(
                "top cell '{}' is not defined",
                self.top
            )));
        }
        for (key, cell) in &self.cells {
            if key != &cell.name {
                return Err(LayoutError::new(format!(
                    "cell map key '{}' must equal cell name '{}'",
                    key, cell.name
                )));
            }
            if cell.name.is_empty() {
                return Err(LayoutError::new("cell name must not be empty"));
            }
            let mut instance_names: BTreeSet<&str> = BTreeSet::new();
            for instance in &cell.instances {
                if instance.name.is_empty() {
                    return Err(LayoutError::new(format!(
                        "instance name must not be empty in cell '{}'",
                        cell.name
                    )));
                }
                if !instance_names.insert(instance.name.as_str()) {
                    return Err(LayoutError::new(format!(
                        "duplicate instance name '{}' in cell '{}'",
                        instance.name, cell.name
                    )));
                }
                if !self.cells.contains_key(&instance.cell) {
                    return Err(LayoutError::new(format!(
                        "instance '{}' in cell '{}' references unknown cell '{}'",
                        instance.name, cell.name, instance.cell
                    )));
                }
            }
            for shape in &cell.shapes {
                shape.validate()?;
            }
        }
        self.check_acyclic()
    }

    /// Depth-first search over the cell graph; reports the cycle path.
    fn check_acyclic(&self) -> Result<(), LayoutError> {
        const UNVISITED: u8 = 0;
        const ACTIVE: u8 = 1;
        const DONE: u8 = 2;

        let mut state: BTreeMap<&str, u8> = BTreeMap::new();
        let mut stack: Vec<(&str, usize)> = Vec::new();
        let mut path: Vec<&str> = Vec::new();
        for root in self.cells.keys() {
            if state.get(root.as_str()).copied().unwrap_or(UNVISITED) == DONE {
                continue;
            }
            state.insert(root, ACTIVE);
            stack.push((root, 0));
            path.push(root);
            while let Some((name, next)) = stack.last().copied() {
                let instances = &self.cells[name].instances;
                if next < instances.len() {
                    stack.last_mut().expect("non-empty stack").1 += 1;
                    let child = instances[next].cell.as_str();
                    match state.get(child).copied().unwrap_or(UNVISITED) {
                        ACTIVE => {
                            let start = path.iter().position(|cell| *cell == child).unwrap_or(0);
                            let cycle = path[start..]
                                .iter()
                                .chain(std::iter::once(&child))
                                .map(|cell| cell.to_string())
                                .collect::<Vec<_>>()
                                .join(" -> ");
                            return Err(LayoutError::new(format!(
                                "cell hierarchy contains a cycle: {cycle}"
                            )));
                        }
                        DONE => {}
                        _ => {
                            state.insert(child, ACTIVE);
                            stack.push((child, 0));
                            path.push(child);
                        }
                    }
                } else {
                    state.insert(name, DONE);
                    stack.pop();
                    path.pop();
                }
            }
        }
        Ok(())
    }
}

/// Serialize a layout as a GDSII stream.
///
/// Structures are written in cell-name order with the top cell last; the
/// stream is deterministic (zeroed timestamps). Coordinates must fit GDSII's
/// signed 32-bit range and layer/datatype must fit a signed 16-bit record.
pub fn write_gds(layout: &Layout) -> Result<Vec<u8>, LayoutError> {
    layout.validate()?;
    check_gds_name(&layout.name, "library", LIBNAME_MAX_BYTES)?;

    let mut out = Vec::new();
    push_int2(&mut out, record::HEADER, GDS_VERSION);
    push_int2s(&mut out, record::BGNLIB, &[0; 12]);
    push_ascii(&mut out, record::LIBNAME, &layout.name);
    push_units(&mut out, layout.dbu_in_meters)?;

    for (name, cell) in &layout.cells {
        if name == &layout.top {
            continue;
        }
        write_cell(&mut out, cell)?;
    }
    let top = layout
        .cells
        .get(&layout.top)
        .ok_or_else(|| LayoutError::new(format!("top cell '{}' is not defined", layout.top)))?;
    write_cell(&mut out, top)?;
    push_empty(&mut out, record::ENDLIB);
    Ok(out)
}

fn write_cell(out: &mut Vec<u8>, cell: &LayoutCell) -> Result<(), LayoutError> {
    check_gds_name(&cell.name, "cell", STRNAME_MAX_BYTES)?;
    push_int2s(out, record::BGNSTR, &[0; 12]);
    push_ascii(out, record::STRNAME, &cell.name);
    for shape in &cell.shapes {
        write_shape(out, shape)?;
    }
    for instance in &cell.instances {
        write_instance(out, instance)?;
    }
    push_empty(out, record::ENDSTR);
    Ok(())
}

fn write_shape(out: &mut Vec<u8>, shape: &LayoutShape) -> Result<(), LayoutError> {
    let layer = gds_layer(shape.layer, "LAYER")?;
    let datatype = gds_layer(shape.datatype, "DATATYPE")?;
    match &shape.geometry {
        Geometry::Rectangle(rect) => {
            push_empty(out, record::BOUNDARY);
            push_int2(out, record::LAYER, layer);
            push_int2(out, record::DATATYPE, datatype);
            push_xy(
                out,
                &[
                    (rect.min_x, rect.min_y),
                    (rect.max_x, rect.min_y),
                    (rect.max_x, rect.max_y),
                    (rect.min_x, rect.max_y),
                    (rect.min_x, rect.min_y),
                ],
            )?;
            push_empty(out, record::ENDEL);
        }
        Geometry::Polygon(points) => {
            push_empty(out, record::BOUNDARY);
            push_int2(out, record::LAYER, layer);
            push_int2(out, record::DATATYPE, datatype);
            let mut closed = points.clone();
            closed.push(points[0]);
            push_xy(out, &closed)?;
            push_empty(out, record::ENDEL);
        }
        Geometry::Path { points, width } => {
            push_empty(out, record::PATH);
            push_int2(out, record::LAYER, layer);
            push_int2(out, record::DATATYPE, datatype);
            push_int2(out, record::PATHTYPE, 4);
            let width = i32::try_from(*width).map_err(|_| {
                LayoutError::new(format!(
                    "GDSII path width {width} does not fit signed 32-bit"
                ))
            })?;
            push_int4(out, record::WIDTH, width);
            push_int4(out, record::BGNEXTN, 0);
            push_int4(out, record::ENDEXTN, 0);
            push_xy(out, points)?;
            push_empty(out, record::ENDEL);
        }
    }
    Ok(())
}

fn write_instance(out: &mut Vec<u8>, instance: &Instance) -> Result<(), LayoutError> {
    check_gds_name(&instance.cell, "cell", STRNAME_MAX_BYTES)?;
    check_gds_name(&instance.name, "instance", PROPVALUE_MAX_BYTES)?;
    push_empty(out, record::SREF);
    push_ascii(out, record::SNAME, &instance.cell);
    let flags: u16 = if instance.transform.mirrored() {
        0x8000
    } else {
        0
    };
    push_record(out, record::STRANS, DATA_BITARRAY, &flags.to_be_bytes());
    push_real8(out, record::MAG, 1.0)?;
    push_real8(out, record::ANGLE, f64::from(instance.transform.angle()))?;
    push_xy(out, &[instance.origin])?;
    push_int2(out, record::PROPATTR, 1);
    push_ascii(out, record::PROPVALUE, &instance.name);
    push_empty(out, record::ENDEL);
    Ok(())
}

fn check_gds_name(value: &str, kind: &str, limit: usize) -> Result<(), LayoutError> {
    if value.is_empty() {
        return Err(LayoutError::new(format!("{kind} name must not be empty")));
    }
    if value.len() > limit {
        return Err(LayoutError::new(format!(
            "{kind} name '{value}' exceeds the GDSII limit of {limit} bytes"
        )));
    }
    if !value.is_ascii() {
        return Err(LayoutError::new(format!(
            "{kind} name '{value}' must be ASCII"
        )));
    }
    Ok(())
}

fn gds_layer(value: u16, name: &str) -> Result<i16, LayoutError> {
    i16::try_from(value).map_err(|_| {
        LayoutError::new(format!(
            "GDSII {name} {value} does not fit a signed 16-bit record"
        ))
    })
}

/// Deserialize a GDSII stream into a validated layout.
///
/// Requires the library prefix (`HEADER`, `BGNLIB`, `LIBNAME`, `UNITS`),
/// balanced structure/element records, and a final `ENDLIB`. The last
/// structure is taken as the top cell (GDSII has no explicit top marker).
pub fn read_gds(bytes: &[u8]) -> Result<Layout, LayoutError> {
    let records = gds::parse(bytes)?;
    let mut index = 0usize;

    let header = take(&records, &mut index, "HEADER")?;
    if header.record_type != record::HEADER
        || header.data_type != DATA_INT2
        || header.payload.len() != 2
    {
        return Err(LayoutError::new("GDSII stream must begin with HEADER/int2"));
    }
    if int2(&header.payload) == 0 {
        return Err(LayoutError::new("GDSII HEADER version must be non-zero"));
    }

    let bgnlib = take(&records, &mut index, "BGNLIB")?;
    if bgnlib.record_type != record::BGNLIB || bgnlib.data_type != DATA_INT2 {
        return Err(LayoutError::new(
            "GDSII HEADER must be followed by BGNLIB/int2",
        ));
    }

    let libname = take(&records, &mut index, "LIBNAME")?;
    if libname.record_type != record::LIBNAME || libname.data_type != DATA_ASCII {
        return Err(LayoutError::new(
            "GDSII BGNLIB must be followed by LIBNAME/ASCII",
        ));
    }
    let name = ascii(&libname.payload)?;
    if name.is_empty() {
        return Err(LayoutError::new("GDSII library name must not be empty"));
    }

    let units = take(&records, &mut index, "UNITS")?;
    if units.record_type != record::UNITS
        || units.data_type != DATA_REAL8
        || units.payload.len() != 16
    {
        return Err(LayoutError::new(
            "GDSII LIBNAME must be followed by UNITS with two 8-byte reals",
        ));
    }
    let dbu_in_meters = decode_real(&units.payload[8..])?;
    if !dbu_in_meters.is_finite() || dbu_in_meters <= 0.0 {
        return Err(LayoutError::new(format!(
            "GDSII database unit must be finite and positive, found {dbu_in_meters}"
        )));
    }

    let mut cells: BTreeMap<String, LayoutCell> = BTreeMap::new();
    let mut top: Option<String> = None;
    loop {
        let record = take(&records, &mut index, "ENDLIB")?;
        match record.record_type {
            record::BGNSTR => {
                top = Some(read_structure(&records, &mut index, &mut cells)?);
            }
            record::ENDLIB => {
                if record.data_type != DATA_NODATA || !record.payload.is_empty() {
                    return Err(LayoutError::new("GDSII ENDLIB record must not carry data"));
                }
                if index != records.len() {
                    return Err(LayoutError::new(format!(
                        "GDSII records continue after ENDLIB at byte {}",
                        records[index].offset
                    )));
                }
                break;
            }
            other => {
                return Err(LayoutError::new(format!(
                    "unexpected GDSII record 0x{other:02x} at byte {} outside a structure",
                    record.offset
                )));
            }
        }
    }

    let top = top.ok_or_else(|| LayoutError::new("GDSII library contains no structures"))?;
    let layout = Layout {
        name,
        dbu_in_meters,
        top,
        cells,
    };
    layout.validate()?;
    Ok(layout)
}

fn read_structure(
    records: &[gds::Record],
    index: &mut usize,
    cells: &mut BTreeMap<String, LayoutCell>,
) -> Result<String, LayoutError> {
    let strname = take(records, index, "STRNAME")?;
    if strname.record_type != record::STRNAME || strname.data_type != DATA_ASCII {
        return Err(LayoutError::new(
            "GDSII BGNSTR must be followed by STRNAME/ASCII",
        ));
    }
    let name = ascii(&strname.payload)?;
    if name.is_empty() {
        return Err(LayoutError::new("GDSII structure name must not be empty"));
    }
    if cells.contains_key(&name) {
        return Err(LayoutError::new(format!(
            "duplicate GDSII structure '{name}'"
        )));
    }

    let mut cell = LayoutCell {
        name: name.clone(),
        shapes: Vec::new(),
        instances: Vec::new(),
    };
    loop {
        let record = take(records, index, "ENDSTR")?;
        match record.record_type {
            record::BOUNDARY => read_boundary(records, index, &mut cell.shapes)?,
            record::PATH => read_path(records, index, &mut cell.shapes)?,
            record::SREF => read_sref(records, index, &mut cell.instances)?,
            record::ENDSTR => break,
            other => {
                return Err(LayoutError::new(format!(
                    "unexpected GDSII record 0x{other:02x} at byte {} in structure '{name}'",
                    record.offset
                )));
            }
        }
    }
    cells.insert(name.clone(), cell);
    Ok(name)
}

fn read_boundary(
    records: &[gds::Record],
    index: &mut usize,
    shapes: &mut Vec<LayoutShape>,
) -> Result<(), LayoutError> {
    let mut layer: Option<u16> = None;
    let mut datatype: Option<u16> = None;
    let mut points: Option<Vec<(i64, i64)>> = None;
    loop {
        let record = take(records, index, "ENDEL")?;
        match record.record_type {
            record::LAYER => set_once(
                &mut layer,
                non_negative_int2(record, "LAYER")?,
                "LAYER",
                "BOUNDARY",
            )?,
            record::DATATYPE => set_once(
                &mut datatype,
                non_negative_int2(record, "DATATYPE")?,
                "DATATYPE",
                "BOUNDARY",
            )?,
            record::XY => set_once(&mut points, xy(record)?, "XY", "BOUNDARY")?,
            record::ENDEL => break,
            other => {
                return Err(LayoutError::new(format!(
                    "unexpected GDSII record 0x{other:02x} at byte {} in BOUNDARY",
                    record.offset
                )));
            }
        }
    }
    let layer = layer.ok_or_else(|| LayoutError::new("GDSII BOUNDARY is missing LAYER"))?;
    let datatype =
        datatype.ok_or_else(|| LayoutError::new("GDSII BOUNDARY is missing DATATYPE"))?;
    let points = points.ok_or_else(|| LayoutError::new("GDSII BOUNDARY is missing XY"))?;
    shapes.push(LayoutShape {
        layer,
        datatype,
        geometry: boundary_geometry(points)?,
    });
    Ok(())
}

fn read_path(
    records: &[gds::Record],
    index: &mut usize,
    shapes: &mut Vec<LayoutShape>,
) -> Result<(), LayoutError> {
    let mut layer: Option<u16> = None;
    let mut datatype: Option<u16> = None;
    let mut width: Option<i64> = None;
    let mut points: Option<Vec<(i64, i64)>> = None;
    loop {
        let record = take(records, index, "ENDEL")?;
        match record.record_type {
            record::LAYER => set_once(
                &mut layer,
                non_negative_int2(record, "LAYER")?,
                "LAYER",
                "PATH",
            )?,
            record::DATATYPE => set_once(
                &mut datatype,
                non_negative_int2(record, "DATATYPE")?,
                "DATATYPE",
                "PATH",
            )?,
            record::PATHTYPE => {
                int2_field(record, "PATHTYPE")?;
            }
            record::WIDTH => {
                let value = i64::from(int4_field(record, "WIDTH")?);
                if value < 0 {
                    return Err(LayoutError::new(format!(
                        "GDSII PATH width must be non-negative, found {value}"
                    )));
                }
                set_once(&mut width, value, "WIDTH", "PATH")?;
            }
            record::BGNEXTN | record::ENDEXTN => {
                int4_field(record, "extension")?;
            }
            record::XY => set_once(&mut points, xy(record)?, "XY", "PATH")?,
            record::ENDEL => break,
            other => {
                return Err(LayoutError::new(format!(
                    "unexpected GDSII record 0x{other:02x} at byte {} in PATH",
                    record.offset
                )));
            }
        }
    }
    let layer = layer.ok_or_else(|| LayoutError::new("GDSII PATH is missing LAYER"))?;
    let datatype = datatype.ok_or_else(|| LayoutError::new("GDSII PATH is missing DATATYPE"))?;
    let points = points.ok_or_else(|| LayoutError::new("GDSII PATH is missing XY"))?;
    if points.len() < 2 {
        return Err(LayoutError::new(
            "GDSII PATH XY must contain at least 2 points",
        ));
    }
    shapes.push(LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Path {
            points,
            width: width.unwrap_or(0),
        },
    });
    Ok(())
}

fn read_sref(
    records: &[gds::Record],
    index: &mut usize,
    instances: &mut Vec<Instance>,
) -> Result<(), LayoutError> {
    let mut cell: Option<String> = None;
    let mut origin: Option<(i64, i64)> = None;
    let mut mirror: Option<bool> = None;
    let mut angle: Option<f64> = None;
    let mut magnification: Option<f64> = None;
    let mut pending_attribute: Option<u16> = None;
    let mut property_name: Option<String> = None;
    loop {
        let record = take(records, index, "ENDEL")?;
        match record.record_type {
            record::SNAME => set_once(&mut cell, ascii_record(record, "SNAME")?, "SNAME", "SREF")?,
            record::STRANS => {
                if record.data_type != DATA_BITARRAY || record.payload.len() != 2 {
                    return Err(LayoutError::new(
                        "GDSII STRANS record must carry a 16-bit bit array",
                    ));
                }
                let flags = u16::from_be_bytes([record.payload[0], record.payload[1]]);
                set_once(&mut mirror, flags & 0x8000 != 0, "STRANS", "SREF")?;
            }
            record::MAG => set_once(&mut magnification, real8(record, "MAG")?, "MAG", "SREF")?,
            record::ANGLE => set_once(&mut angle, real8(record, "ANGLE")?, "ANGLE", "SREF")?,
            record::XY => {
                let parsed = xy(record)?;
                if parsed.len() != 1 {
                    return Err(LayoutError::new(format!(
                        "GDSII SREF XY must contain exactly one origin point, found {}",
                        parsed.len()
                    )));
                }
                set_once(&mut origin, parsed[0], "XY", "SREF")?;
            }
            record::PROPATTR => {
                if pending_attribute.is_some() {
                    return Err(LayoutError::new(
                        "GDSII PROPATTR must be followed by PROPVALUE",
                    ));
                }
                pending_attribute = Some(non_negative_int2(record, "PROPATTR")?);
            }
            record::PROPVALUE => {
                let value = ascii_record(record, "PROPVALUE")?;
                let attribute = pending_attribute.take().ok_or_else(|| {
                    LayoutError::new("GDSII PROPVALUE without a preceding PROPATTR")
                })?;
                if attribute == 1 {
                    set_once(&mut property_name, value, "name property", "SREF")?;
                }
            }
            record::ENDEL => break,
            other => {
                return Err(LayoutError::new(format!(
                    "unexpected GDSII record 0x{other:02x} at byte {} in SREF",
                    record.offset
                )));
            }
        }
    }
    if pending_attribute.is_some() {
        return Err(LayoutError::new(
            "GDSII PROPATTR must be followed by PROPVALUE",
        ));
    }
    if let Some(value) = magnification
        && (value - 1.0).abs() > f64::EPSILON
    {
        return Err(LayoutError::new(format!(
            "GDSII SREF magnification must be 1.0, found {value}"
        )));
    }
    let cell = cell.ok_or_else(|| LayoutError::new("GDSII SREF is missing SNAME"))?;
    let origin = origin.ok_or_else(|| LayoutError::new("GDSII SREF is missing XY"))?;
    let transform = Transform::from_gds(mirror.unwrap_or(false), angle.unwrap_or(0.0))?;
    let name = property_name.unwrap_or_else(|| format!("SREF_{}", instances.len()));
    instances.push(Instance {
        name,
        cell,
        origin,
        transform,
    });
    Ok(())
}

/// Decode a closed `BOUNDARY` outline: an axis-aligned 4-corner outline
/// becomes a [`Geometry::Rectangle`], anything else a [`Geometry::Polygon`]
/// with the closing point dropped.
fn boundary_geometry(points: Vec<(i64, i64)>) -> Result<Geometry, LayoutError> {
    if points.len() < 4 {
        return Err(LayoutError::new(format!(
            "GDSII BOUNDARY XY must contain at least 3 points plus the closing point, found {}",
            points.len()
        )));
    }
    let first = points[0];
    let last = points[points.len() - 1];
    if first != last {
        return Err(LayoutError::new(
            "GDSII BOUNDARY XY must close on its first point",
        ));
    }
    let open = &points[..points.len() - 1];
    if open.len() == 4 {
        let min_x = open.iter().map(|point| point.0).min().expect("non-empty");
        let max_x = open.iter().map(|point| point.0).max().expect("non-empty");
        let min_y = open.iter().map(|point| point.1).min().expect("non-empty");
        let max_y = open.iter().map(|point| point.1).max().expect("non-empty");
        let corners: BTreeSet<(i64, i64)> = open.iter().copied().collect();
        let expected: BTreeSet<(i64, i64)> = [
            (min_x, min_y),
            (max_x, min_y),
            (max_x, max_y),
            (min_x, max_y),
        ]
        .into_iter()
        .collect();
        if min_x < max_x && min_y < max_y && corners == expected {
            return Ok(Geometry::Rectangle(Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            }));
        }
    }
    Ok(Geometry::Polygon(open.to_vec()))
}

fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    field: &str,
    element: &str,
) -> Result<(), LayoutError> {
    if slot.is_some() {
        return Err(LayoutError::new(format!(
            "duplicate GDSII {field} record in {element}"
        )));
    }
    *slot = Some(value);
    Ok(())
}

fn take<'a>(
    records: &'a [gds::Record],
    index: &mut usize,
    expected: &str,
) -> Result<&'a gds::Record, LayoutError> {
    if *index >= records.len() {
        return Err(LayoutError::new(format!(
            "GDSII stream ended before {expected}"
        )));
    }
    let record = &records[*index];
    *index += 1;
    Ok(record)
}

fn int2(payload: &[u8]) -> i16 {
    i16::from_be_bytes([payload[0], payload[1]])
}

fn int4(payload: &[u8]) -> i32 {
    i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
}

fn int2_field(record: &gds::Record, name: &str) -> Result<i16, LayoutError> {
    if record.data_type != DATA_INT2 || record.payload.len() != 2 {
        return Err(LayoutError::new(format!(
            "GDSII {name} record must carry a 16-bit integer"
        )));
    }
    Ok(int2(&record.payload))
}

fn int4_field(record: &gds::Record, name: &str) -> Result<i32, LayoutError> {
    if record.data_type != DATA_INT4 || record.payload.len() != 4 {
        return Err(LayoutError::new(format!(
            "GDSII {name} record must carry a 32-bit integer"
        )));
    }
    Ok(int4(&record.payload))
}

fn non_negative_int2(record: &gds::Record, name: &str) -> Result<u16, LayoutError> {
    let value = int2_field(record, name)?;
    u16::try_from(value)
        .map_err(|_| LayoutError::new(format!("GDSII {name} must be non-negative, found {value}")))
}

fn real8(record: &gds::Record, name: &str) -> Result<f64, LayoutError> {
    if record.data_type != DATA_REAL8 || record.payload.len() != 8 {
        return Err(LayoutError::new(format!(
            "GDSII {name} record must carry an 8-byte real"
        )));
    }
    decode_real(&record.payload)
}

fn ascii_record(record: &gds::Record, name: &str) -> Result<String, LayoutError> {
    if record.data_type != DATA_ASCII {
        return Err(LayoutError::new(format!(
            "GDSII {name} record must carry ASCII data"
        )));
    }
    ascii(&record.payload)
}

fn ascii(payload: &[u8]) -> Result<String, LayoutError> {
    let end = payload
        .iter()
        .rposition(|byte| *byte != 0)
        .map_or(0, |index| index + 1);
    let text = &payload[..end];
    if text.contains(&0) {
        return Err(LayoutError::new("GDSII string contains an embedded NUL"));
    }
    std::str::from_utf8(text)
        .map(str::to_string)
        .map_err(|_| LayoutError::new("GDSII string is not valid UTF-8"))
}

fn xy(record: &gds::Record) -> Result<Vec<(i64, i64)>, LayoutError> {
    if record.data_type != DATA_INT4 || !record.payload.len().is_multiple_of(8) {
        return Err(LayoutError::new(
            "GDSII XY record must carry 32-bit coordinate pairs",
        ));
    }
    Ok(record
        .payload
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| (i64::from(int4(&chunk[..4])), i64::from(int4(&chunk[4..]))))
        .collect())
}

fn push_record(out: &mut Vec<u8>, record_type: u8, data_type: u8, payload: &[u8]) {
    let length = 4 + payload.len();
    assert!(
        length <= usize::from(u16::MAX),
        "GDSII record exceeds the 16-bit length field"
    );
    out.extend_from_slice(&(length as u16).to_be_bytes());
    out.push(record_type);
    out.push(data_type);
    out.extend_from_slice(payload);
}

fn push_empty(out: &mut Vec<u8>, record_type: u8) {
    push_record(out, record_type, DATA_NODATA, &[]);
}

fn push_int2(out: &mut Vec<u8>, record_type: u8, value: i16) {
    push_record(out, record_type, DATA_INT2, &value.to_be_bytes());
}

fn push_int2s(out: &mut Vec<u8>, record_type: u8, values: &[i16]) {
    let mut payload = Vec::with_capacity(values.len() * 2);
    for value in values {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    push_record(out, record_type, DATA_INT2, &payload);
}

fn push_int4(out: &mut Vec<u8>, record_type: u8, value: i32) {
    push_record(out, record_type, DATA_INT4, &value.to_be_bytes());
}

fn push_ascii(out: &mut Vec<u8>, record_type: u8, value: &str) {
    let mut payload = value.as_bytes().to_vec();
    if !payload.len().is_multiple_of(2) {
        payload.push(0);
    }
    push_record(out, record_type, DATA_ASCII, &payload);
}

fn push_real8(out: &mut Vec<u8>, record_type: u8, value: f64) -> Result<(), LayoutError> {
    push_record(out, record_type, DATA_REAL8, &encode_real(value)?);
    Ok(())
}

fn push_units(out: &mut Vec<u8>, dbu_in_meters: f64) -> Result<(), LayoutError> {
    let mut payload = [0u8; 16];
    payload[..8].copy_from_slice(&encode_real(dbu_in_meters / USER_UNIT_METERS)?);
    payload[8..].copy_from_slice(&encode_real(dbu_in_meters)?);
    push_record(out, record::UNITS, DATA_REAL8, &payload);
    Ok(())
}

fn push_xy(out: &mut Vec<u8>, points: &[(i64, i64)]) -> Result<(), LayoutError> {
    if points.len() > MAX_XY_POINTS {
        return Err(LayoutError::new(format!(
            "GDSII XY record supports at most {MAX_XY_POINTS} points, found {}",
            points.len()
        )));
    }
    let mut payload = Vec::with_capacity(points.len() * 8);
    for (x, y) in points {
        payload.extend_from_slice(&coordinate(*x, "X")?.to_be_bytes());
        payload.extend_from_slice(&coordinate(*y, "Y")?.to_be_bytes());
    }
    push_record(out, record::XY, DATA_INT4, &payload);
    Ok(())
}

fn coordinate(value: i64, axis: &str) -> Result<i32, LayoutError> {
    i32::try_from(value).map_err(|_| {
        LayoutError::new(format!(
            "GDSII {axis} coordinate {value} does not fit signed 32-bit database units"
        ))
    })
}

/// Encode an `f64` as the GDSII 8-byte real: sign, 7-bit excess-64 base-16
/// exponent, then a 56-bit binary fraction in `[1/16, 1)`.
fn encode_real(value: f64) -> Result<[u8; 8], LayoutError> {
    if !value.is_finite() {
        return Err(LayoutError::new(format!(
            "GDSII real must be finite, found {value}"
        )));
    }
    if value == 0.0 {
        return Ok([0; 8]);
    }
    let negative = value.is_sign_negative();
    let mut magnitude = value.abs();
    let mut exponent: i32 = 64;
    while magnitude >= 1.0 {
        magnitude /= 16.0;
        exponent += 1;
    }
    while magnitude < 1.0 / 16.0 {
        magnitude *= 16.0;
        exponent -= 1;
    }
    let mut mantissa = (magnitude * (1u64 << 56) as f64) as u64;
    if mantissa >= 1u64 << 56 {
        mantissa >>= 4;
        exponent += 1;
    }
    if !(0..=127).contains(&exponent) {
        return Err(LayoutError::new(
            "GDSII real exponent does not fit the 7-bit field",
        ));
    }
    let mut bytes = [0u8; 8];
    bytes[0] = (u8::from(negative) << 7) | exponent as u8;
    bytes[1..].copy_from_slice(&mantissa.to_be_bytes()[1..]);
    Ok(bytes)
}

/// Decode the GDSII 8-byte real.
fn decode_real(payload: &[u8]) -> Result<f64, LayoutError> {
    if payload.len() != 8 {
        return Err(LayoutError::new("GDSII real must contain exactly 8 bytes"));
    }
    let negative = payload[0] & 0x80 != 0;
    let exponent = i32::from(payload[0] & 0x7f) - 64;
    let mut mantissa = 0u64;
    for byte in &payload[1..] {
        mantissa = (mantissa << 8) | u64::from(*byte);
    }
    if mantissa == 0 {
        return Ok(0.0);
    }
    let magnitude = (mantissa as f64 / (1u64 << 56) as f64) * 16f64.powi(exponent);
    Ok(if negative { -magnitude } else { magnitude })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layout() -> Layout {
        use Transform::*;

        let leaf = LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![
                LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry: Geometry::Rectangle(Rect::new(0, 0, 100, 50).unwrap()),
                },
                LayoutShape {
                    layer: 2,
                    datatype: 7,
                    geometry: Geometry::Path {
                        points: vec![(0, 0), (100, 50), (200, 0)],
                        width: 20,
                    },
                },
                LayoutShape {
                    layer: 3,
                    datatype: 1,
                    geometry: Geometry::Polygon(vec![(0, 0), (30, 0), (15, 40)]),
                },
            ],
            instances: Vec::new(),
        };

        let transforms = [R0, R90, R180, R270, MX, MY, MXR90, MYR90];
        let mid = LayoutCell {
            name: "MID".to_string(),
            shapes: vec![LayoutShape {
                layer: 10,
                datatype: 2,
                geometry: Geometry::Rectangle(Rect::new(-10, -10, 10, 10).unwrap()),
            }],
            instances: transforms
                .iter()
                .enumerate()
                .map(|(index, transform)| Instance {
                    name: format!("inst{index}"),
                    cell: "LEAF".to_string(),
                    origin: (index as i64 * 1000, index as i64 * -200),
                    transform: *transform,
                })
                .collect(),
        };

        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![LayoutShape {
                layer: 20,
                datatype: 3,
                geometry: Geometry::Polygon(vec![(0, 0), (100, 0), (100, 100), (0, 100), (50, 50)]),
            }],
            instances: vec![
                Instance {
                    name: "mid".to_string(),
                    cell: "MID".to_string(),
                    origin: (0, 0),
                    transform: R0,
                },
                Instance {
                    name: "leaf".to_string(),
                    cell: "LEAF".to_string(),
                    origin: (-500, 250),
                    transform: MXR90,
                },
            ],
        };

        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("MID".to_string(), mid);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "SAMPLE".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    /// Library prefix plus `body` and `ENDLIB`, using the production framing.
    fn library_stream(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        push_int2(&mut out, record::HEADER, GDS_VERSION);
        push_int2s(&mut out, record::BGNLIB, &[0; 12]);
        push_ascii(&mut out, record::LIBNAME, "MALFORMED");
        push_units(&mut out, 1e-9).unwrap();
        out.extend_from_slice(body);
        push_empty(&mut out, record::ENDLIB);
        out
    }

    fn structure(name: &str, elements: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        push_int2s(&mut out, record::BGNSTR, &[0; 12]);
        push_ascii(&mut out, record::STRNAME, name);
        out.extend_from_slice(elements);
        push_empty(&mut out, record::ENDSTR);
        out
    }

    fn sref(cell: &str, origin: (i64, i64)) -> Vec<u8> {
        let mut out = Vec::new();
        push_empty(&mut out, record::SREF);
        push_ascii(&mut out, record::SNAME, cell);
        push_xy(&mut out, &[origin]).unwrap();
        push_empty(&mut out, record::ENDEL);
        out
    }

    fn boundary(layer: i16, datatype: i16, points: &[(i64, i64)]) -> Vec<u8> {
        let mut out = Vec::new();
        push_empty(&mut out, record::BOUNDARY);
        push_int2(&mut out, record::LAYER, layer);
        push_int2(&mut out, record::DATATYPE, datatype);
        push_xy(&mut out, points).unwrap();
        push_empty(&mut out, record::ENDEL);
        out
    }

    #[test]
    fn gds_round_trip_preserves_hierarchy_geometry_and_transforms() {
        let layout = sample_layout();
        layout.validate().unwrap();
        let bytes = write_gds(&layout).unwrap();
        let decoded = read_gds(&bytes).unwrap();
        assert_eq!(decoded, layout);
    }

    #[test]
    fn written_stream_is_framed_and_starts_with_header() {
        let bytes = write_gds(&sample_layout()).unwrap();
        let records = gds::parse(&bytes).unwrap();
        let header = records.first().unwrap();
        assert_eq!(header.record_type, 0x00);
        assert_eq!(header.data_type, 0x02);
        assert_eq!(header.payload, vec![0x02, 0x58]);
        assert_eq!(records.last().unwrap().record_type, 0x04);
        gds::validate_library_prefix(&bytes).unwrap();
        assert!(bytes.len().is_multiple_of(2));
    }

    #[test]
    fn sref_without_a_name_property_is_named_deterministically() {
        let mut body = structure("A", &[]);
        body.extend_from_slice(&structure("B", &sref("A", (7, -9))));
        let decoded = read_gds(&library_stream(&body)).unwrap();
        assert_eq!(decoded.top, "B");
        let instances = &decoded.cells["B"].instances;
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].name, "SREF_0");
        assert_eq!(instances[0].origin, (7, -9));
        assert_eq!(instances[0].transform, Transform::R0);
    }

    #[test]
    fn truncated_stream_is_rejected() {
        let mut bytes = write_gds(&sample_layout()).unwrap();
        bytes.truncate(bytes.len() - 3);
        let error = read_gds(&bytes).unwrap_err();
        assert!(error.0.contains("truncated"), "{error}");
    }

    #[test]
    fn unknown_record_is_rejected() {
        let mut elements = Vec::new();
        push_ascii(&mut elements, 0x0C, "TEXT");
        let bytes = library_stream(&structure("A", &elements));
        let error = read_gds(&bytes).unwrap_err();
        assert!(error.0.contains("0x0c"), "{error}");
    }

    #[test]
    fn dangling_instance_is_rejected() {
        let body = structure("A", &sref("GHOST", (0, 0)));
        let error = read_gds(&library_stream(&body)).unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");
    }

    #[test]
    fn cyclic_hierarchy_is_rejected() {
        let mut body = structure("A", &sref("B", (0, 0)));
        body.extend_from_slice(&structure("B", &sref("A", (0, 0))));
        let error = read_gds(&library_stream(&body)).unwrap_err();
        assert!(error.0.contains("cycle"), "{error}");
    }

    #[test]
    fn negative_datatype_is_rejected() {
        let elements = boundary(1, -1, &[(0, 0), (10, 0), (10, 10), (0, 10), (0, 0)]);
        let error = read_gds(&library_stream(&structure("A", &elements))).unwrap_err();
        assert!(error.0.contains("DATATYPE"), "{error}");
    }

    #[test]
    fn model_validation_rejects_bad_layouts() {
        let mut layout = sample_layout();
        layout.name.clear();
        assert!(layout.validate().unwrap_err().0.contains("layout name"));
        layout = sample_layout();
        layout.dbu_in_meters = 0.0;
        assert!(layout.validate().unwrap_err().0.contains("database unit"));
        layout = sample_layout();
        layout.top = "MISSING".to_string();
        assert!(layout.validate().unwrap_err().0.contains("top cell"));
        layout = sample_layout();
        layout.cells.get_mut("TOP").unwrap().instances[0].name = "leaf".to_string();
        assert!(
            layout
                .validate()
                .unwrap_err()
                .0
                .contains("duplicate instance name")
        );
        layout = sample_layout();
        layout.cells.get_mut("LEAF").unwrap().shapes[0].geometry = Geometry::Rectangle(Rect {
            min_x: 5,
            min_y: 0,
            max_x: 1,
            max_y: 1,
        });
        assert!(
            layout
                .validate()
                .unwrap_err()
                .0
                .contains("invalid rectangle")
        );
    }

    #[test]
    fn writer_rejects_values_gdsii_cannot_represent() {
        let mut layout = sample_layout();
        layout.cells.get_mut("LEAF").unwrap().shapes[0].geometry = Geometry::Rectangle(Rect {
            min_x: i64::from(i32::MAX) + 1,
            min_y: 0,
            max_x: i64::from(i32::MAX) + 2,
            max_y: 1,
        });
        let error = write_gds(&layout).unwrap_err();
        assert!(error.0.contains("signed 32-bit"), "{error}");

        let mut layout = sample_layout();
        layout.cells.get_mut("LEAF").unwrap().shapes[0].layer = 40_000;
        let error = write_gds(&layout).unwrap_err();
        assert!(error.0.contains("signed 16-bit"), "{error}");
    }
}
