//! Bounded OASIS (SEMI P39) layout I/O.
//!
//! Clean-room implementation of the uncompressed OASIS subset ICStudio needs
//! to round trip the M3 layout model, written from the public SEMI P39 format
//! description (the standard's record grammar and record sections). An OASIS
//! file is the 13 magic bytes `%SEMI-OASIS\r\n`, a START record, a sequence of
//! records, and a fixed 256-byte END record. Every record begins with its
//! numeric record ID; most records have an implicit length that follows from
//! their fields, so a reader must decode each record in order.
//!
//! # Supported subset
//!
//! - Records: PAD, START (version `"1.0"`, unit, offset-flag 0 or 1 with the
//!   table offsets read and validated), END (padding-string plus validation
//!   schemes 0/1/2; signatures are read but not verified), CELLNAME '3' and
//!   '4', CELL '13' and '14', XYABSOLUTE, RECTANGLE '20', POLYGON '21',
//!   PATH '22', and PLACEMENT '17' and '18'.
//! - Data: unsigned and signed varints (up to 64 bits), real numbers of types
//!   0-7 (whole number, reciprocal, ratio, IEEE-4 and IEEE-8 in little-endian
//!   byte order), and length-prefixed strings.
//! - Point lists of types 0-5 for POLYGON and PATH; the writer emits type 4
//!   (explicit all-angle g-deltas, general two-component form).
//!
//! # Model mapping
//!
//! - The OASIS `unit` is grid steps per micrometre, so `dbu_in_meters` is
//!   written as `1e-6 / dbu_in_meters` and recovered as `1e-6 / unit`. Common
//!   database units (for example 1 nm) round trip exactly; database units
//!   whose reciprocal conversion is not exact in binary floating point can
//!   only come back as the nearest `f64`.
//! - Cell names are written as implicit CELLNAME records in cell-map order;
//!   CELL and PLACEMENT records refer to them by reference number. OASIS has
//!   no top-cell marker, so the writer emits the top CELL last and the reader
//!   takes the last CELL as top (the GDSII convention in this crate). OASIS
//!   also has no library name, so the decoded layout is named after its top
//!   cell.
//! - PLACEMENT has no instance-name field, so instances are named
//!   `PLACEMENT_<index>` on read, in record order within each cell.
//! - A PATH's OASIS half-width is half of the model width: the writer rejects
//!   odd widths (not representable) and the reader doubles the half-width.
//! - The eight PLACEMENT transforms are the P39 mirror/angle combinations
//!   (`C N X Y R A A F`), mapped exactly like the GDSII `STRANS`/`ANGLE` pairs.
//!
//! # Not supported (rejected with a precise error)
//!
//! - CBLOCK compression.
//! - Properties, text, trapezoids, circles, extension records, and the
//!   TEXTSTRING, PROPNAME, PROPSTRING, LAYERNAME and XNAME tables.
//! - Repetitions, modal-variable reuse (records must spell out layer,
//!   datatype, coordinates, sizes and point lists), and XYRELATIVE mode.
//! - Integers wider than 64 bits; strict-mode random access (table offsets
//!   are validated but the file is always read sequentially).
//!
//! # Limits
//!
//! At most [`MAX_RECORDS`] records are accepted; strings are capped at 1 MiB
//! and one point list at 1,000,000 points, and every read is bounds checked
//! against the input, so arbitrary bytes cannot panic.
//!
//! External cross-validation against KLayout or gdstk is pending: no OASIS
//! oracle is available in this environment, so this implementation is backed
//! by self round trip, framing, malformed-input, and fuzz tests only.

use std::collections::BTreeMap;

use crate::layout::{
    Geometry, Instance, Layout, LayoutCell, LayoutError, LayoutShape, Rect, Transform,
    path_geometry,
};

/// The 13 magic bytes that open every OASIS file.
pub const OASIS_MAGIC: &[u8; 13] = b"%SEMI-OASIS\r\n";

/// Maximum number of records accepted before the safety limit trips.
pub const MAX_RECORDS: usize = 10_000_000;

/// Maximum length of one OASIS string, in bytes.
const MAX_STRING_BYTES: usize = 1 << 20;
/// Maximum number of point-list entries in one geometry record.
const MAX_POINTS: u64 = 1_000_000;
/// Size of the fixed END record, including its record ID.
const END_RECORD_BYTES: usize = 256;
/// Padding-string length that makes the END record exactly 256 bytes.
const END_PADDING_BYTES: usize = 252;
/// One micrometre in metres; OASIS units are grid steps per micrometre.
const MICROMETRE_IN_METRES: f64 = 1e-6;

/// OASIS record IDs used by this subset (SEMI P39 numbers each record).
mod record {
    pub const PAD: u64 = 0;
    pub const START: u64 = 1;
    pub const END: u64 = 2;
    pub const CELLNAME: u64 = 3;
    pub const CELLNAME_REF: u64 = 4;
    pub const CELL_REF: u64 = 13;
    pub const CELL_NAME: u64 = 14;
    pub const XYABSOLUTE: u64 = 15;
    pub const XYRELATIVE: u64 = 16;
    pub const PLACEMENT: u64 = 17;
    pub const PLACEMENT_TRANSFORMED: u64 = 18;
    pub const RECTANGLE: u64 = 20;
    pub const POLYGON: u64 = 21;
    pub const PATH: u64 = 22;
    pub const CBLOCK: u64 = 34;
}

fn invalid(message: impl Into<String>) -> LayoutError {
    LayoutError(message.into())
}

fn truncated(offset: usize, what: &str) -> LayoutError {
    invalid(format!("truncated OASIS {what} at byte {offset}"))
}

fn coordinate_overflow(offset: usize) -> LayoutError {
    invalid(format!(
        "OASIS coordinate arithmetic overflows at byte {offset}"
    ))
}

/// Human-readable record name for error messages.
fn record_name(id: u64) -> &'static str {
    match id {
        0 => "PAD",
        1 => "START",
        2 => "END",
        3 | 4 => "CELLNAME",
        5 | 6 => "TEXTSTRING",
        7 | 8 => "PROPNAME",
        9 | 10 => "PROPSTRING",
        11 | 12 => "LAYERNAME",
        13 | 14 => "CELL",
        15 => "XYABSOLUTE",
        16 => "XYRELATIVE",
        17 | 18 => "PLACEMENT",
        19 => "TEXT",
        20 => "RECTANGLE",
        21 => "POLYGON",
        22 => "PATH",
        23..=25 => "TRAPEZOID",
        26 => "CTRAPEZOID",
        27 => "CIRCLE",
        28 | 29 => "PROPERTY",
        30 | 31 => "XNAME",
        32 => "XELEMENT",
        33 => "XGEOMETRY",
        34 => "CBLOCK",
        _ => "reserved",
    }
}

/// Serialize a layout as an OASIS stream.
///
/// Writes the P39 magic, START (version `"1.0"`, unit in grid steps per
/// micrometre, offset-flag 0 with twelve zero table offsets), one implicit
/// CELLNAME per cell, one CELL per cell (the top cell last), and the fixed
/// 256-byte END record. Shapes become RECTANGLE/POLYGON/PATH records and
/// instances become PLACEMENT '17' records.
pub fn write_oasis(layout: &Layout) -> Result<Vec<u8>, LayoutError> {
    layout.validate()?;
    let mut out = Vec::new();
    out.extend_from_slice(OASIS_MAGIC);
    push_start(&mut out, layout.dbu_in_meters)?;

    for name in layout.cells.keys() {
        check_cell_name(name)?;
        push_unsigned(&mut out, record::CELLNAME);
        push_string(&mut out, name);
    }

    let index: BTreeMap<&str, u64> = layout
        .cells
        .keys()
        .enumerate()
        .map(|(number, name)| (name.as_str(), number as u64))
        .collect();

    for (name, cell) in &layout.cells {
        if name == &layout.top {
            continue;
        }
        write_cell(&mut out, cell, &index)?;
    }
    let top = layout
        .cells
        .get(&layout.top)
        .ok_or_else(|| invalid(format!("top cell '{}' is not defined", layout.top)))?;
    write_cell(&mut out, top, &index)?;

    push_end(&mut out);
    Ok(out)
}

fn push_start(out: &mut Vec<u8>, dbu_in_meters: f64) -> Result<(), LayoutError> {
    let unit = MICROMETRE_IN_METRES / dbu_in_meters;
    if !unit.is_finite() || unit <= 0.0 {
        return Err(invalid(format!(
            "database unit {dbu_in_meters} does not map to a finite positive OASIS unit"
        )));
    }
    push_unsigned(out, record::START);
    push_string(out, "1.0");
    push_real(out, unit)?;
    push_unsigned(out, 0); // offset-flag: table offsets live in START
    for _ in 0..12 {
        push_unsigned(out, 0); // non-strict mode, no name tables
    }
    Ok(())
}

fn push_end(out: &mut Vec<u8>) {
    let start = out.len();
    push_unsigned(out, record::END);
    // 1 (record ID) + 2 (length of 252) + 252 (padding) + 1 (scheme) = 256.
    push_raw_string(out, &[0u8; END_PADDING_BYTES]);
    push_unsigned(out, 0); // validation scheme: none
    debug_assert_eq!(out.len() - start, END_RECORD_BYTES);
}

fn write_cell(
    out: &mut Vec<u8>,
    cell: &LayoutCell,
    index: &BTreeMap<&str, u64>,
) -> Result<(), LayoutError> {
    push_unsigned(out, record::CELL_REF);
    push_unsigned(
        out,
        *index.get(cell.name.as_str()).ok_or_else(|| {
            invalid(format!(
                "cell '{}' is missing from the cell index",
                cell.name
            ))
        })?,
    );
    if !cell.labels.is_empty() {
        return Err(invalid(format!(
            "cell '{}' has text labels, which the OASIS writer does not support",
            cell.name
        )));
    }
    for shape in &cell.shapes {
        write_shape(out, shape)?;
    }
    for instance in &cell.instances {
        write_instance(out, instance, index)?;
    }
    Ok(())
}

fn write_shape(out: &mut Vec<u8>, shape: &LayoutShape) -> Result<(), LayoutError> {
    match &shape.geometry {
        Geometry::Rectangle(rect) => {
            push_unsigned(out, record::RECTANGLE);
            out.push(0x7b); // L D X Y W H, not square, no repetition
            push_unsigned(out, u64::from(shape.layer));
            push_unsigned(out, u64::from(shape.datatype));
            push_unsigned(out, span(rect.min_x, rect.max_x, "rectangle width")?);
            push_unsigned(out, span(rect.min_y, rect.max_y, "rectangle height")?);
            push_signed(out, rect.min_x)?;
            push_signed(out, rect.min_y)?;
        }
        Geometry::Polygon(points) => {
            let origin = first_point(points)?;
            push_unsigned(out, record::POLYGON);
            out.push(0x3b); // P X Y D L, no repetition
            push_unsigned(out, u64::from(shape.layer));
            push_unsigned(out, u64::from(shape.datatype));
            push_point_list(out, points)?;
            push_signed(out, origin.0)?;
            push_signed(out, origin.1)?;
        }
        Geometry::Path { points, width } => {
            if width % 2 != 0 {
                return Err(invalid(format!(
                    "OASIS path half-width cannot represent odd width {width}"
                )));
            }
            let origin = first_point(points)?;
            push_unsigned(out, record::PATH);
            out.push(0xfb); // E W P X Y D L, no repetition
            push_unsigned(out, u64::from(shape.layer));
            push_unsigned(out, u64::from(shape.datatype));
            push_unsigned(out, (*width / 2) as u64);
            push_unsigned(out, 0b1010); // extension-scheme: half-width at both ends
            push_point_list(out, points)?;
            push_signed(out, origin.0)?;
            push_signed(out, origin.1)?;
        }
    }
    Ok(())
}

fn first_point(points: &[(i64, i64)]) -> Result<(i64, i64), LayoutError> {
    points
        .first()
        .copied()
        .ok_or_else(|| invalid("OASIS geometry must contain at least one point"))
}

/// Difference between two coordinates as an unsigned OASIS field.
fn span(min: i64, max: i64, what: &str) -> Result<u64, LayoutError> {
    let difference = i128::from(max) - i128::from(min);
    u64::try_from(difference).map_err(|_| {
        invalid(format!(
            "{what} {difference} does not fit an unsigned 64-bit OASIS field"
        ))
    })
}

fn write_instance(
    out: &mut Vec<u8>,
    instance: &Instance,
    index: &BTreeMap<&str, u64>,
) -> Result<(), LayoutError> {
    let reference = index.get(instance.cell.as_str()).ok_or_else(|| {
        invalid(format!(
            "instance '{}' references unknown cell '{}'",
            instance.name, instance.cell
        ))
    })?;
    let (angle, mirror) = placement_bits(instance.transform);
    push_unsigned(out, record::PLACEMENT);
    out.push(0xf0 | (angle << 1) | mirror); // C N X Y, no repetition
    push_unsigned(out, *reference);
    push_signed(out, instance.origin.0)?;
    push_signed(out, instance.origin.1)?;
    Ok(())
}

/// OASIS PLACEMENT angle field (90-degree units) and mirror bit.
fn placement_bits(transform: Transform) -> (u8, u8) {
    match transform {
        Transform::R0 => (0, 0),
        Transform::R90 => (1, 0),
        Transform::R180 => (2, 0),
        Transform::R270 => (3, 0),
        Transform::MX => (0, 1),
        Transform::MXR90 => (1, 1),
        Transform::MY => (2, 1),
        Transform::MYR90 => (3, 1),
    }
}

/// Decode a P39 mirror bit plus angle into one of the eight transforms.
///
/// P39 defines the transform matrix with the mirror applied about the x-axis
/// and the counterclockwise rotation applied after it, which is exactly the
/// GDSII `STRANS`/`ANGLE` convention in [`Transform`].
fn transform_from_oasis(
    mirrored: bool,
    angle: f64,
    offset: usize,
) -> Result<Transform, LayoutError> {
    if !angle.is_finite() {
        return Err(invalid(format!(
            "OASIS PLACEMENT angle must be finite, found {angle} at byte {offset}"
        )));
    }
    let rounded = angle.round();
    if (angle - rounded).abs() > 1e-9 {
        return Err(invalid(format!(
            "OASIS PLACEMENT angle must be a multiple of 90 degrees, found {angle} at byte {offset}"
        )));
    }
    let degrees = rounded.rem_euclid(360.0);
    let quarter = if (degrees - 0.0).abs() <= 1e-9 {
        0
    } else if (degrees - 90.0).abs() <= 1e-9 {
        1
    } else if (degrees - 180.0).abs() <= 1e-9 {
        2
    } else if (degrees - 270.0).abs() <= 1e-9 {
        3
    } else {
        return Err(invalid(format!(
            "unsupported OASIS PLACEMENT angle {angle} at byte {offset}"
        )));
    };
    Ok(match (mirrored, quarter) {
        (false, 0) => Transform::R0,
        (false, 1) => Transform::R90,
        (false, 2) => Transform::R180,
        (false, 3) => Transform::R270,
        (true, 0) => Transform::MX,
        (true, 1) => Transform::MXR90,
        (true, 2) => Transform::MY,
        (true, 3) => Transform::MYR90,
        _ => {
            return Err(invalid(format!(
                "unsupported OASIS PLACEMENT transform: mirror {mirrored}, angle {angle} at byte {offset}"
            )));
        }
    })
}

fn check_cell_name(name: &str) -> Result<(), LayoutError> {
    if name.is_empty() {
        return Err(invalid("OASIS cell name must not be empty"));
    }
    if !name.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
        return Err(invalid(format!(
            "OASIS cell name '{name}' must contain printable ASCII n-string characters only"
        )));
    }
    Ok(())
}

/// Deserialize an OASIS stream into a validated layout.
///
/// Requires the P39 magic, START as the first record (version `"1.0"`), and a
/// final 256-byte END record with no trailing bytes. Name and cell references
/// must be declared before use. The last CELL is taken as the top cell and the
/// layout is named after it; instances are named `PLACEMENT_<index>`.
pub fn read_oasis(bytes: &[u8]) -> Result<Layout, LayoutError> {
    if !bytes.starts_with(OASIS_MAGIC) {
        return Err(invalid(
            "OASIS stream must begin with the 13-byte %SEMI-OASIS magic",
        ));
    }
    let mut reader = Reader {
        input: bytes,
        pos: OASIS_MAGIC.len(),
    };

    // START must be the first record after the magic.
    let start_offset = reader.pos;
    let start_id = reader.unsigned()?;
    if start_id != record::START {
        return Err(invalid(format!(
            "OASIS stream must begin with the START record at byte {start_offset}, found record '{start_id}'"
        )));
    }
    let version_offset = reader.pos;
    let version = reader.text_string("version-string")?;
    if version != "1.0" {
        return Err(invalid(format!(
            "unsupported OASIS version '{version}' at byte {version_offset}"
        )));
    }
    let unit = reader.real()?;
    if !unit.is_finite() || unit <= 0.0 {
        return Err(invalid(format!(
            "OASIS unit must be finite and positive, found {unit}"
        )));
    }
    let dbu_in_meters = MICROMETRE_IN_METRES / unit;
    if !dbu_in_meters.is_finite() || dbu_in_meters <= 0.0 {
        return Err(invalid(format!(
            "OASIS unit {unit} does not map to a finite positive database unit"
        )));
    }
    let offset_flag_offset = reader.pos;
    let offset_flag = reader.unsigned()?;
    if offset_flag > 1 {
        return Err(invalid(format!(
            "OASIS offset-flag at byte {offset_flag_offset} must be 0 or 1, found {offset_flag}"
        )));
    }
    if offset_flag == 0 {
        read_table_offsets(&mut reader, bytes.len())?;
    }

    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    let mut name_numbers: BTreeMap<String, u64> = BTreeMap::new();
    let mut implicit_names: u64 = 0;
    let mut name_mode: Option<bool> = None;
    let mut cells: BTreeMap<String, LayoutCell> = BTreeMap::new();
    let mut current: Option<LayoutCell> = None;
    let mut last_cell: Option<String> = None;

    let mut records = 1usize; // START
    loop {
        if reader.at_end() {
            return Err(invalid(format!(
                "OASIS stream ended at byte {} before the END record",
                reader.pos
            )));
        }
        if records >= MAX_RECORDS {
            return Err(invalid(format!(
                "OASIS record count exceeds the safety limit of {MAX_RECORDS}"
            )));
        }
        records += 1;
        let id_offset = reader.pos;
        let id = reader.unsigned()?;
        match id {
            record::PAD => {}
            record::START => {
                return Err(invalid(format!(
                    "duplicate OASIS START record at byte {id_offset}"
                )));
            }
            record::END => {
                finish_cell(&mut current, &mut cells)?;
                if offset_flag == 1 {
                    read_table_offsets(&mut reader, bytes.len())?;
                }
                let _padding = reader.raw_string("padding-string")?;
                let scheme_offset = reader.pos;
                let scheme = reader.unsigned()?;
                match scheme {
                    0 => {}
                    1 | 2 => reader.skip(4, "validation signature")?,
                    other => {
                        return Err(invalid(format!(
                            "unsupported OASIS validation scheme {other} at byte {scheme_offset}"
                        )));
                    }
                }
                let total = reader.pos - id_offset;
                if total != END_RECORD_BYTES {
                    return Err(invalid(format!(
                        "OASIS END record must be exactly {END_RECORD_BYTES} bytes, found {total}"
                    )));
                }
                break;
            }
            record::CELLNAME | record::CELLNAME_REF => {
                finish_cell(&mut current, &mut cells)?;
                let implicit = id == record::CELLNAME;
                match name_mode {
                    Some(mode) if mode != implicit => {
                        return Err(invalid(format!(
                            "OASIS mixes implicit and explicit CELLNAME records at byte {id_offset}"
                        )));
                    }
                    _ => name_mode = Some(implicit),
                }
                let name = reader.name_string("cellname-string")?;
                let reference = if implicit {
                    let reference = implicit_names;
                    implicit_names = implicit_names
                        .checked_add(1)
                        .ok_or_else(|| invalid("OASIS CELLNAME count overflow"))?;
                    reference
                } else {
                    reader.unsigned()?
                };
                if let Some(previous) = names.insert(reference, name.clone())
                    && previous != name
                {
                    return Err(invalid(format!(
                        "OASIS CELLNAME reference number {reference} names both '{previous}' and '{name}' at byte {id_offset}"
                    )));
                }
                if let Some(previous) = name_numbers.insert(name.clone(), reference)
                    && previous != reference
                {
                    return Err(invalid(format!(
                        "OASIS cell name '{name}' has both reference number {previous} and {reference} at byte {id_offset}"
                    )));
                }
            }
            record::CELL_REF | record::CELL_NAME => {
                finish_cell(&mut current, &mut cells)?;
                let name = if id == record::CELL_REF {
                    let reference = reader.unsigned()?;
                    names.get(&reference).cloned().ok_or_else(|| {
                        invalid(format!(
                            "OASIS CELL at byte {id_offset} references undeclared CELLNAME reference number {reference}"
                        ))
                    })?
                } else {
                    reader.name_string("cellname-string")?
                };
                last_cell = Some(name.clone());
                current = Some(LayoutCell {
                    labels: Vec::new(),
                    name,
                    shapes: Vec::new(),
                    instances: Vec::new(),
                });
            }
            record::XYABSOLUTE => {}
            record::XYRELATIVE => {
                return Err(invalid(format!(
                    "unsupported OASIS relative coordinate mode (XYRELATIVE) at byte {id_offset}"
                )));
            }
            record::PLACEMENT | record::PLACEMENT_TRANSFORMED => {
                let cell = current.as_mut().ok_or_else(|| {
                    invalid(format!(
                        "OASIS PLACEMENT at byte {id_offset} outside a CELL"
                    ))
                })?;
                let index = cell.instances.len();
                let instance = read_placement(
                    &mut reader,
                    &names,
                    id == record::PLACEMENT_TRANSFORMED,
                    index,
                )?;
                cell.instances.push(instance);
            }
            record::RECTANGLE => {
                let shape = read_rectangle(&mut reader)?;
                let cell = current.as_mut().ok_or_else(|| {
                    invalid(format!(
                        "OASIS RECTANGLE at byte {id_offset} outside a CELL"
                    ))
                })?;
                cell.shapes.push(shape);
            }
            record::POLYGON => {
                let shape = read_polygon(&mut reader)?;
                let cell = current.as_mut().ok_or_else(|| {
                    invalid(format!("OASIS POLYGON at byte {id_offset} outside a CELL"))
                })?;
                cell.shapes.push(shape);
            }
            record::PATH => {
                let shapes = read_path(&mut reader)?;
                let cell = current.as_mut().ok_or_else(|| {
                    invalid(format!("OASIS PATH at byte {id_offset} outside a CELL"))
                })?;
                cell.shapes.extend(shapes);
            }
            record::CBLOCK => {
                return Err(invalid(format!(
                    "unsupported OASIS record '34' (CBLOCK) at byte {id_offset}: compression is not supported"
                )));
            }
            other => {
                return Err(invalid(format!(
                    "unsupported OASIS record '{other}' ({}) at byte {id_offset}",
                    record_name(other)
                )));
            }
        }
    }

    if !reader.at_end() {
        return Err(invalid(format!(
            "OASIS bytes continue after the END record at byte {}",
            reader.pos
        )));
    }
    finish_cell(&mut current, &mut cells)?;
    let top = last_cell.ok_or_else(|| invalid("OASIS file contains no CELL records"))?;
    let layout = Layout {
        name: top.clone(),
        dbu_in_meters,
        top,
        cells,
    };
    layout.validate()?;
    Ok(layout)
}

fn finish_cell(
    current: &mut Option<LayoutCell>,
    cells: &mut BTreeMap<String, LayoutCell>,
) -> Result<(), LayoutError> {
    if let Some(cell) = current.take() {
        let name = cell.name.clone();
        if cells.insert(name.clone(), cell).is_some() {
            return Err(invalid(format!("duplicate OASIS CELL definition '{name}'")));
        }
    }
    Ok(())
}

/// The six table-offset pairs: flag then byte offset, each an unsigned integer.
fn read_table_offsets(reader: &mut Reader<'_>, file_len: usize) -> Result<(), LayoutError> {
    const TABLES: [&str; 6] = [
        "cellname",
        "textstring",
        "propname",
        "propstring",
        "layername",
        "xname",
    ];
    for table in TABLES {
        let flag_offset = reader.pos;
        let flag = reader.unsigned()?;
        let offset = reader.unsigned()?;
        if flag > 1 {
            return Err(invalid(format!(
                "OASIS {table}-flag at byte {flag_offset} must be 0 or 1, found {flag}"
            )));
        }
        if flag == 1 && offset == 0 {
            return Err(invalid(format!(
                "OASIS strict-mode {table} table at byte {flag_offset} has no byte offset"
            )));
        }
        if offset != 0 && offset >= file_len as u64 {
            return Err(invalid(format!(
                "OASIS {table} table offset {offset} at byte {flag_offset} is outside the {file_len}-byte file"
            )));
        }
    }
    Ok(())
}

fn read_rectangle(reader: &mut Reader<'_>) -> Result<LayoutShape, LayoutError> {
    let offset = reader.pos;
    let info = reader.byte("rectangle-info-byte")?;
    reject_repetition(info, 0x04, "RECTANGLE", offset)?;
    require_field(info, 0x01, "RECTANGLE layer", offset)?;
    require_field(info, 0x02, "RECTANGLE datatype", offset)?;
    require_field(info, 0x10, "RECTANGLE x", offset)?;
    require_field(info, 0x08, "RECTANGLE y", offset)?;
    require_field(info, 0x40, "RECTANGLE width", offset)?;
    let square = info & 0x80 != 0;
    if square && info & 0x20 != 0 {
        return Err(invalid(format!(
            "OASIS RECTANGLE at byte {offset} is square but also carries a height"
        )));
    }
    if !square {
        require_field(info, 0x20, "RECTANGLE height", offset)?;
    }
    let layer = reader.layer("RECTANGLE layer")?;
    let datatype = reader.layer("RECTANGLE datatype")?;
    let width = reader.unsigned()?;
    let height = if square { width } else { reader.unsigned()? };
    let x = reader.signed()?;
    let y = reader.signed()?;
    let width = i64::try_from(width).map_err(|_| {
        invalid(format!(
            "OASIS RECTANGLE width {width} at byte {offset} exceeds signed 64-bit coordinates"
        ))
    })?;
    let height = i64::try_from(height).map_err(|_| {
        invalid(format!(
            "OASIS RECTANGLE height {height} at byte {offset} exceeds signed 64-bit coordinates"
        ))
    })?;
    let max_x = x
        .checked_add(width)
        .ok_or_else(|| coordinate_overflow(offset))?;
    let max_y = y
        .checked_add(height)
        .ok_or_else(|| coordinate_overflow(offset))?;
    Ok(LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(x, y, max_x, max_y)?),
    })
}

fn read_polygon(reader: &mut Reader<'_>) -> Result<LayoutShape, LayoutError> {
    let offset = reader.pos;
    let info = reader.byte("polygon-info-byte")?;
    reject_repetition(info, 0x04, "POLYGON", offset)?;
    require_field(info, 0x01, "POLYGON layer", offset)?;
    require_field(info, 0x02, "POLYGON datatype", offset)?;
    require_field(info, 0x20, "POLYGON point-list", offset)?;
    require_field(info, 0x10, "POLYGON x", offset)?;
    require_field(info, 0x08, "POLYGON y", offset)?;
    let layer = reader.layer("POLYGON layer")?;
    let datatype = reader.layer("POLYGON datatype")?;
    let deltas = read_point_list(reader, true)?;
    let x = reader.signed()?;
    let y = reader.signed()?;
    let points = apply_point_list((x, y), &deltas, offset)?;
    if points.len() < 3 {
        return Err(invalid(format!(
            "OASIS POLYGON at byte {offset} has fewer than 3 vertices"
        )));
    }
    Ok(LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Polygon(points),
    })
}

fn read_path(reader: &mut Reader<'_>) -> Result<Vec<LayoutShape>, LayoutError> {
    let offset = reader.pos;
    let info = reader.byte("path-info-byte")?;
    reject_repetition(info, 0x04, "PATH", offset)?;
    require_field(info, 0x01, "PATH layer", offset)?;
    require_field(info, 0x02, "PATH datatype", offset)?;
    require_field(info, 0x40, "PATH half-width", offset)?;
    require_field(info, 0x20, "PATH point-list", offset)?;
    require_field(info, 0x10, "PATH x", offset)?;
    require_field(info, 0x08, "PATH y", offset)?;
    let layer = reader.layer("PATH layer")?;
    let datatype = reader.layer("PATH datatype")?;
    let half_width = reader.unsigned()?;
    // Explicit extensions per end; `None` keeps the half-width default.
    let (mut begin, mut end) = (None, None);
    if info & 0x80 != 0 {
        let scheme = reader.unsigned()?;
        if scheme > 0xf {
            return Err(invalid(format!(
                "invalid OASIS PATH extension scheme {scheme} at byte {offset}"
            )));
        }
        let mut extension = |code: u64| -> Result<Option<i64>, LayoutError> {
            Ok(match code {
                1 => Some(0),
                3 => Some(reader.signed()?),
                _ => None,
            })
        };
        begin = extension((scheme >> 2) & 0x3)?;
        end = extension(scheme & 0x3)?;
    }
    let deltas = read_point_list(reader, false)?;
    let x = reader.signed()?;
    let y = reader.signed()?;
    let points = apply_point_list((x, y), &deltas, offset)?;
    if points.len() < 2 {
        return Err(invalid(format!(
            "OASIS PATH at byte {offset} has fewer than 2 points"
        )));
    }
    let half_width = i64::try_from(half_width).map_err(|_| {
        invalid(format!(
            "OASIS PATH half-width {half_width} at byte {offset} exceeds signed 64-bit widths"
        ))
    })?;
    let width = half_width
        .checked_mul(2)
        .ok_or_else(|| coordinate_overflow(offset))?;
    let half = width / 2;
    let geometry = path_geometry(points, width, begin.unwrap_or(half), end.unwrap_or(half));
    Ok(geometry
        .into_iter()
        .map(|geometry| LayoutShape {
            layer,
            datatype,
            geometry,
        })
        .collect())
}

fn read_placement(
    reader: &mut Reader<'_>,
    names: &BTreeMap<u64, String>,
    transformed: bool,
    index: usize,
) -> Result<Instance, LayoutError> {
    let offset = reader.pos;
    let info = reader.byte("placement-info-byte")?;
    if info & 0x08 != 0 {
        return Err(invalid(format!(
            "unsupported OASIS repetition in PLACEMENT at byte {offset}"
        )));
    }
    let explicit_cell = info & 0x80 != 0;
    let by_reference = info & 0x40 != 0;
    if !explicit_cell {
        return Err(invalid(format!(
            "unsupported OASIS modal placement-cell in PLACEMENT at byte {offset}"
        )));
    }
    let cell = if by_reference {
        let reference = reader.unsigned()?;
        names.get(&reference).cloned().ok_or_else(|| {
            invalid(format!(
                "OASIS PLACEMENT at byte {offset} references undeclared CELLNAME reference number {reference}"
            ))
        })?
    } else {
        reader.name_string("cellname-string")?
    };
    if info & 0x20 == 0 || info & 0x10 == 0 {
        return Err(invalid(format!(
            "unsupported OASIS modal placement coordinate in PLACEMENT at byte {offset}"
        )));
    }
    let angle = if transformed {
        if info & 0x04 != 0 {
            let magnification = reader.real()?;
            if !magnification.is_finite() || (magnification - 1.0).abs() > f64::EPSILON {
                return Err(invalid(format!(
                    "OASIS PLACEMENT magnification must be 1.0, found {magnification} at byte {offset}"
                )));
            }
        }
        if info & 0x02 != 0 {
            reader.real()?
        } else {
            0.0
        }
    } else {
        f64::from((info >> 1) & 0x03) * 90.0
    };
    let x = reader.signed()?;
    let y = reader.signed()?;
    let mirrored = info & 0x01 != 0;
    Ok(Instance {
        name: format!("PLACEMENT_{index}"),
        cell,
        origin: (x, y),
        transform: transform_from_oasis(mirrored, angle, offset)?,
    })
}

fn require_field(info: u8, mask: u8, what: &str, offset: usize) -> Result<(), LayoutError> {
    if info & mask != mask {
        return Err(invalid(format!(
            "unsupported OASIS modal variable reuse in {what} at byte {offset}: the field must be explicit"
        )));
    }
    Ok(())
}

fn reject_repetition(info: u8, mask: u8, what: &str, offset: usize) -> Result<(), LayoutError> {
    if info & mask != 0 {
        return Err(invalid(format!(
            "unsupported OASIS repetition in {what} at byte {offset}"
        )));
    }
    Ok(())
}

/// Decode a point-list into the deltas that follow the record's initial vertex.
///
/// Types 0-1 alternate horizontal/vertical 1-deltas; 2-3 are explicit
/// manhattan/octangular deltas; 4-5 are g-deltas, with type 5 accumulating the
/// deltas into a running displacement vector as the standard describes.
fn read_point_list(reader: &mut Reader<'_>, polygon: bool) -> Result<Vec<(i64, i64)>, LayoutError> {
    let offset = reader.pos;
    let kind = reader.unsigned()?;
    if kind > 5 {
        return Err(invalid(format!(
            "unsupported OASIS point-list type {kind} at byte {offset}"
        )));
    }
    let count = reader.unsigned()?;
    if count > MAX_POINTS {
        return Err(invalid(format!(
            "OASIS point count {count} at byte {offset} exceeds the safety limit of {MAX_POINTS}"
        )));
    }
    if count > reader.remaining() as u64 {
        return Err(truncated(offset, "point-list"));
    }
    let mut deltas: Vec<(i64, i64)> = Vec::new();
    match kind {
        0 | 1 => {
            if polygon && (count < 2 || !count.is_multiple_of(2)) {
                return Err(invalid(format!(
                    "OASIS polygon implicit point-list at byte {offset} must have an even vertex count of at least 2, found {count}"
                )));
            }
            for index in 0..count {
                let magnitude = reader.signed()?;
                let horizontal = (index % 2 == 0) == (kind == 0);
                deltas.push(if horizontal {
                    (magnitude, 0)
                } else {
                    (0, magnitude)
                });
            }
        }
        2 => {
            for _ in 0..count {
                let value = reader.unsigned()?;
                deltas.push(delta2(value, offset)?);
            }
        }
        3 => {
            for _ in 0..count {
                let value = reader.unsigned()?;
                deltas.push(delta3(value, offset)?);
            }
        }
        4 => {
            for _ in 0..count {
                deltas.push(reader.g_delta()?);
            }
        }
        5 => {
            let mut running = (0i64, 0i64);
            for _ in 0..count {
                let delta = reader.g_delta()?;
                running.0 = running
                    .0
                    .checked_add(delta.0)
                    .ok_or_else(|| coordinate_overflow(offset))?;
                running.1 = running
                    .1
                    .checked_add(delta.1)
                    .ok_or_else(|| coordinate_overflow(offset))?;
                deltas.push(running);
            }
        }
        _ => {
            return Err(invalid(format!(
                "unsupported OASIS point-list type {kind} at byte {offset}"
            )));
        }
    }
    Ok(deltas)
}

fn apply_point_list(
    start: (i64, i64),
    deltas: &[(i64, i64)],
    offset: usize,
) -> Result<Vec<(i64, i64)>, LayoutError> {
    let mut points = Vec::with_capacity(deltas.len().saturating_add(1));
    points.push(start);
    let mut current = start;
    for delta in deltas {
        current = (
            current
                .0
                .checked_add(delta.0)
                .ok_or_else(|| coordinate_overflow(offset))?,
            current
                .1
                .checked_add(delta.1)
                .ok_or_else(|| coordinate_overflow(offset))?,
        );
        points.push(current);
    }
    Ok(points)
}

fn split_magnitude(value: u64, offset: usize) -> Result<i64, LayoutError> {
    i64::try_from(value).map_err(|_| {
        invalid(format!(
            "OASIS delta magnitude {value} at byte {offset} exceeds signed 64-bit coordinates"
        ))
    })
}

fn delta2(value: u64, offset: usize) -> Result<(i64, i64), LayoutError> {
    let magnitude = split_magnitude(value >> 2, offset)?;
    Ok(match value & 0x3 {
        0 => (magnitude, 0),
        1 => (0, magnitude),
        2 => (-magnitude, 0),
        _ => (0, -magnitude),
    })
}

fn delta3(value: u64, offset: usize) -> Result<(i64, i64), LayoutError> {
    let magnitude = split_magnitude(value >> 3, offset)?;
    Ok(match value & 0x7 {
        0 => (magnitude, 0),
        1 => (0, magnitude),
        2 => (-magnitude, 0),
        3 => (0, -magnitude),
        4 => (magnitude, magnitude),
        5 => (-magnitude, magnitude),
        6 => (-magnitude, -magnitude),
        _ => (magnitude, -magnitude),
    })
}

fn push_point_list(out: &mut Vec<u8>, points: &[(i64, i64)]) -> Result<(), LayoutError> {
    if points.is_empty() {
        return Err(invalid("OASIS point list must not be empty"));
    }
    push_unsigned(out, 4); // explicit all-angle g-delta point-list
    push_unsigned(out, (points.len() - 1) as u64);
    for pair in points.windows(2) {
        let dx = pair[1]
            .0
            .checked_sub(pair[0].0)
            .ok_or_else(|| coordinate_overflow(0))?;
        let dy = pair[1]
            .1
            .checked_sub(pair[0].1)
            .ok_or_else(|| coordinate_overflow(0))?;
        push_g_delta(out, dx, dy)?;
    }
    Ok(())
}

/// Write a general two-component g-delta (bit 0 of the first integer set).
fn push_g_delta(out: &mut Vec<u8>, dx: i64, dy: i64) -> Result<(), LayoutError> {
    let x_negative = dx < 0;
    let y_negative = dy < 0;
    let x_magnitude = dx.unsigned_abs();
    let y_magnitude = dy.unsigned_abs();
    let first = (u128::from(x_magnitude) << 2) | (u128::from(x_negative) << 1) | 1;
    let second = (u128::from(y_magnitude) << 1) | u128::from(y_negative);
    if first > u128::from(u64::MAX) || second > u128::from(u64::MAX) {
        return Err(invalid(format!(
            "OASIS g-delta ({dx}, {dy}) does not fit the 64-bit encoding"
        )));
    }
    push_unsigned(out, first as u64);
    push_unsigned(out, second as u64);
    Ok(())
}

fn push_unsigned(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn push_signed(out: &mut Vec<u8>, value: i64) -> Result<(), LayoutError> {
    let raw = value
        .unsigned_abs()
        .checked_mul(2)
        .and_then(|magnitude| magnitude.checked_add(u64::from(value < 0)))
        .ok_or_else(|| {
            invalid(format!(
                "OASIS signed integer {value} does not fit the 64-bit encoding"
            ))
        })?;
    push_unsigned(out, raw);
    Ok(())
}

fn push_raw_string(out: &mut Vec<u8>, value: &[u8]) {
    push_unsigned(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn push_string(out: &mut Vec<u8>, value: &str) {
    push_raw_string(out, value.as_bytes());
}

fn push_real(out: &mut Vec<u8>, value: f64) -> Result<(), LayoutError> {
    if !value.is_finite() {
        return Err(invalid(format!("OASIS real must be finite, found {value}")));
    }
    let magnitude = value.abs();
    if magnitude.fract() == 0.0 && magnitude <= u64::MAX as f64 {
        push_unsigned(out, u64::from(value < 0.0));
        push_unsigned(out, magnitude as u64);
    } else {
        push_unsigned(out, 7); // IEEE-8-byte float
        out.extend_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

/// Bounds-checked cursor over the OASIS byte stream.
struct Reader<'a> {
    input: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn remaining(&self) -> usize {
        self.input.len() - self.pos
    }

    fn at_end(&self) -> bool {
        self.pos == self.input.len()
    }

    fn byte(&mut self, what: &str) -> Result<u8, LayoutError> {
        let offset = self.pos;
        let value = self
            .input
            .get(self.pos)
            .copied()
            .ok_or_else(|| truncated(offset, what))?;
        self.pos += 1;
        Ok(value)
    }

    fn skip(&mut self, count: usize, what: &str) -> Result<(), LayoutError> {
        let offset = self.pos;
        if self.remaining() < count {
            return Err(truncated(offset, what));
        }
        self.pos += count;
        Ok(())
    }

    /// Decode an unsigned OASIS varint (7-bit groups, least significant first).
    fn unsigned(&mut self) -> Result<u64, LayoutError> {
        let offset = self.pos;
        let mut value: u64 = 0;
        let mut shift: u32 = 0;
        loop {
            let byte = self
                .byte("unsigned integer")
                .map_err(|_| truncated(offset, "unsigned integer"))?;
            if shift >= 64 {
                return Err(invalid(format!(
                    "OASIS unsigned integer at byte {offset} exceeds 64 bits"
                )));
            }
            let group = u64::from(byte & 0x7f);
            if group > (u64::MAX >> shift) {
                return Err(invalid(format!(
                    "OASIS unsigned integer at byte {offset} exceeds 64 bits"
                )));
            }
            value |= group << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }

    /// Decode a signed OASIS varint (sign in bit 0 of the magnitude encoding).
    fn signed(&mut self) -> Result<i64, LayoutError> {
        let offset = self.pos;
        let raw = self.unsigned()?;
        let magnitude = raw >> 1;
        if magnitude > i64::MAX as u64 {
            return Err(invalid(format!(
                "OASIS signed integer at byte {offset} exceeds signed 64-bit coordinates"
            )));
        }
        let magnitude = magnitude as i64;
        Ok(if raw & 1 == 1 { -magnitude } else { magnitude })
    }

    /// Decode one OASIS real of types 0-7 (P39 Table 3).
    fn real(&mut self) -> Result<f64, LayoutError> {
        let offset = self.pos;
        let kind = self.unsigned()?;
        match kind {
            0 => Ok(self.unsigned()? as f64),
            1 => Ok(-(self.unsigned()? as f64)),
            2 => {
                let denominator = self.unsigned()?;
                if denominator == 0 {
                    return Err(invalid(format!(
                        "OASIS real at byte {offset} has a zero denominator"
                    )));
                }
                Ok(1.0 / denominator as f64)
            }
            3 => {
                let denominator = self.unsigned()?;
                if denominator == 0 {
                    return Err(invalid(format!(
                        "OASIS real at byte {offset} has a zero denominator"
                    )));
                }
                Ok(-1.0 / denominator as f64)
            }
            4 | 5 => {
                let numerator = self.unsigned()?;
                let denominator = self.unsigned()?;
                if denominator == 0 {
                    return Err(invalid(format!(
                        "OASIS real at byte {offset} has a zero denominator"
                    )));
                }
                let value = numerator as f64 / denominator as f64;
                Ok(if kind == 4 { value } else { -value })
            }
            6 => {
                let bits = self.array::<4>("IEEE-4 real")?;
                Ok(f64::from(f32::from_le_bytes(bits)))
            }
            7 => {
                let bits = self.array::<8>("IEEE-8 real")?;
                Ok(f64::from_le_bytes(bits))
            }
            other => Err(invalid(format!(
                "unsupported OASIS real type {other} at byte {offset}"
            ))),
        }
    }

    fn array<const N: usize>(&mut self, what: &str) -> Result<[u8; N], LayoutError> {
        let offset = self.pos;
        let end = self
            .pos
            .checked_add(N)
            .filter(|end| *end <= self.input.len())
            .ok_or_else(|| truncated(offset, what))?;
        let mut out = [0u8; N];
        out.copy_from_slice(&self.input[self.pos..end]);
        self.pos = end;
        Ok(out)
    }

    /// Read one length-prefixed OASIS string without interpreting its bytes.
    fn raw_string(&mut self, what: &str) -> Result<&'a [u8], LayoutError> {
        let offset = self.pos;
        let length = self.unsigned()?;
        let length = usize::try_from(length)
            .map_err(|_| invalid(format!("OASIS {what} at byte {offset} is too long")))?;
        if length > MAX_STRING_BYTES {
            return Err(invalid(format!(
                "OASIS {what} at byte {offset} is {length} bytes, exceeding the safety limit of {MAX_STRING_BYTES}"
            )));
        }
        if length > self.remaining() {
            return Err(truncated(offset, what));
        }
        let start = self.pos;
        self.pos += length;
        Ok(&self.input[start..self.pos])
    }

    /// Read a text string, tolerating one trailing NUL pad on odd lengths.
    fn text_string(&mut self, what: &str) -> Result<String, LayoutError> {
        let offset = self.pos;
        let mut bytes = self.raw_string(what)?;
        if bytes.len() % 2 == 1 && bytes.last() == Some(&0) {
            bytes = &bytes[..bytes.len() - 1];
        }
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| invalid(format!("OASIS {what} at byte {offset} is not valid UTF-8")))
    }

    /// Read an n-string: non-empty printable ASCII without spaces.
    fn name_string(&mut self, what: &str) -> Result<String, LayoutError> {
        let offset = self.pos;
        let name = self.text_string(what)?;
        if name.is_empty() {
            return Err(invalid(format!(
                "OASIS {what} at byte {offset} must not be empty"
            )));
        }
        if !name.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) {
            return Err(invalid(format!(
                "OASIS {what} '{name}' at byte {offset} contains characters outside printable ASCII"
            )));
        }
        Ok(name)
    }

    /// Read an unsigned layer/datatype number and check it fits the model.
    fn layer(&mut self, what: &str) -> Result<u16, LayoutError> {
        let offset = self.pos;
        let value = self.unsigned()?;
        u16::try_from(value).map_err(|_| {
            invalid(format!(
                "OASIS {what} {value} at byte {offset} does not fit the layout's 16-bit field"
            ))
        })
    }

    /// Decode one g-delta, either the compact single-integer form or the
    /// general two-integer form.
    fn g_delta(&mut self) -> Result<(i64, i64), LayoutError> {
        let offset = self.pos;
        let first = self.unsigned()?;
        if first & 1 == 0 {
            let magnitude = split_magnitude(first >> 4, offset)?;
            Ok(match (first >> 1) & 0x7 {
                0 => (magnitude, 0),
                1 => (0, magnitude),
                2 => (-magnitude, 0),
                3 => (0, -magnitude),
                4 => (magnitude, magnitude),
                5 => (-magnitude, magnitude),
                6 => (-magnitude, -magnitude),
                _ => (magnitude, -magnitude),
            })
        } else {
            let x_negative = (first >> 1) & 1 == 1;
            let x = split_magnitude(first >> 2, offset)?;
            let second = self.unsigned()?;
            let y_negative = second & 1 == 1;
            let y = split_magnitude(second >> 1, offset)?;
            Ok((
                if x_negative { -x } else { x },
                if y_negative { -y } else { y },
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layout() -> Layout {
        use Transform::*;

        let leaf = LayoutCell {
            labels: Vec::new(),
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
                LayoutShape {
                    layer: 4,
                    datatype: 2,
                    geometry: Geometry::Polygon(vec![(-10, -10), (-4, 6), (8, -2), (3, 9)]),
                },
            ],
            instances: Vec::new(),
        };

        let transforms = [R0, R90, R180, R270, MX, MY, MXR90, MYR90];
        let mid = LayoutCell {
            labels: Vec::new(),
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
                    name: format!("PLACEMENT_{index}"),
                    cell: "LEAF".to_string(),
                    origin: (index as i64 * 1000, index as i64 * -200),
                    transform: *transform,
                })
                .collect(),
        };

        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![LayoutShape {
                layer: 20,
                datatype: 3,
                geometry: Geometry::Polygon(vec![(0, 0), (100, 0), (100, 100), (0, 100), (50, 50)]),
            }],
            instances: vec![
                Instance {
                    name: "PLACEMENT_0".to_string(),
                    cell: "MID".to_string(),
                    origin: (0, 0),
                    transform: R0,
                },
                Instance {
                    name: "PLACEMENT_1".to_string(),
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
            name: "TOP".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    /// Magic + START + `body` + END, using the production framing.
    fn stream(body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(OASIS_MAGIC);
        push_start(&mut out, 1e-9).unwrap();
        out.extend_from_slice(body);
        push_end(&mut out);
        out
    }

    fn cell_body(name: &str, elements: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        push_unsigned(&mut out, record::CELLNAME);
        push_string(&mut out, name);
        push_unsigned(&mut out, record::CELL_REF);
        push_unsigned(&mut out, 0);
        out.extend_from_slice(elements);
        out
    }

    fn placement_body(reference: u64) -> Vec<u8> {
        let mut out = Vec::new();
        push_unsigned(&mut out, record::PLACEMENT);
        out.push(0xf0); // C N X Y, R0
        push_unsigned(&mut out, reference);
        push_signed(&mut out, 0).unwrap();
        push_signed(&mut out, 0).unwrap();
        out
    }

    #[test]
    fn oasis_round_trip_preserves_hierarchy_geometry_and_transforms() {
        let layout = sample_layout();
        layout.validate().unwrap();
        let bytes = write_oasis(&layout).unwrap();
        let decoded = read_oasis(&bytes).unwrap();
        assert_eq!(decoded, layout);
    }

    #[test]
    fn round_trip_preserves_an_exactly_encoded_integer_unit() {
        let mut layout = sample_layout();
        layout.dbu_in_meters = 5e-9; // unit = 200 exactly: real type 0
        let bytes = write_oasis(&layout).unwrap();
        assert_eq!(read_oasis(&bytes).unwrap(), layout);
    }

    #[test]
    fn written_stream_is_framed_with_start_first_and_a_256_byte_end() {
        let layout = sample_layout();
        let bytes = write_oasis(&layout).unwrap();
        assert!(bytes.starts_with(OASIS_MAGIC));
        let ids = record_sequence(&bytes);
        assert_eq!(ids.first(), Some(&record::START));
        assert_eq!(ids.last(), Some(&record::END));
        let cellnames = ids.iter().filter(|id| **id == record::CELLNAME).count();
        assert_eq!(cellnames, layout.cells.len());
        let cells = ids.iter().filter(|id| **id == record::CELL_REF).count();
        assert_eq!(cells, layout.cells.len());
        let placements = ids.iter().filter(|id| **id == record::PLACEMENT).count();
        assert_eq!(
            placements,
            layout
                .cells
                .values()
                .map(|cell| cell.instances.len())
                .sum::<usize>()
        );
        let tail = &bytes[bytes.len() - END_RECORD_BYTES..];
        let mut reader = Reader {
            input: tail,
            pos: 0,
        };
        assert_eq!(reader.unsigned().unwrap(), record::END);
        assert!(
            reader
                .raw_string("padding-string")
                .unwrap()
                .iter()
                .all(|b| *b == 0)
        );
        assert_eq!(reader.unsigned().unwrap(), 0);
        assert!(reader.at_end());
    }

    /// Walk a stream produced by this writer and return its record IDs.
    fn record_sequence(bytes: &[u8]) -> Vec<u64> {
        let mut reader = Reader {
            input: bytes,
            pos: OASIS_MAGIC.len(),
        };
        let mut ids = Vec::new();
        loop {
            let id = reader.unsigned().unwrap();
            ids.push(id);
            match id {
                record::START => {
                    assert_eq!(reader.text_string("version").unwrap(), "1.0");
                    let _ = reader.real().unwrap();
                    assert_eq!(reader.unsigned().unwrap(), 0);
                    for _ in 0..12 {
                        assert_eq!(reader.unsigned().unwrap(), 0);
                    }
                }
                record::CELLNAME => {
                    let _ = reader.name_string("cellname").unwrap();
                }
                record::CELL_REF => {
                    let _ = reader.unsigned().unwrap();
                }
                record::RECTANGLE => {
                    assert_eq!(reader.byte("info").unwrap(), 0x7b);
                    let _ = reader.layer("layer").unwrap();
                    let _ = reader.layer("datatype").unwrap();
                    let _ = reader.unsigned().unwrap();
                    let _ = reader.unsigned().unwrap();
                    let _ = reader.signed().unwrap();
                    let _ = reader.signed().unwrap();
                }
                record::POLYGON => {
                    assert_eq!(reader.byte("info").unwrap(), 0x3b);
                    let _ = reader.layer("layer").unwrap();
                    let _ = reader.layer("datatype").unwrap();
                    let _ = read_point_list(&mut reader, true).unwrap();
                    let _ = reader.signed().unwrap();
                    let _ = reader.signed().unwrap();
                }
                record::PATH => {
                    assert_eq!(reader.byte("info").unwrap(), 0xfb);
                    let _ = reader.layer("layer").unwrap();
                    let _ = reader.layer("datatype").unwrap();
                    let _ = reader.unsigned().unwrap();
                    assert_eq!(reader.unsigned().unwrap(), 0b1010);
                    let _ = read_point_list(&mut reader, false).unwrap();
                    let _ = reader.signed().unwrap();
                    let _ = reader.signed().unwrap();
                }
                record::PLACEMENT => {
                    let info = reader.byte("info").unwrap();
                    assert_eq!(info & 0xf0, 0xf0);
                    let _ = reader.unsigned().unwrap();
                    let _ = reader.signed().unwrap();
                    let _ = reader.signed().unwrap();
                }
                record::END => {
                    let _ = reader.raw_string("padding").unwrap();
                    assert_eq!(reader.unsigned().unwrap(), 0);
                    assert!(reader.at_end());
                    break;
                }
                other => panic!("unexpected record {other}"),
            }
        }
        ids
    }

    #[test]
    fn point_list_types_follow_the_standard_examples() {
        // SEMI P39 Table 8: implicit manhattan point-list, horizontal first.
        let bytes = [0x00, 0x04, 0x0c, 0x08, 0x11, 0x05];
        let mut reader = Reader {
            input: &bytes,
            pos: 0,
        };
        let deltas = read_point_list(&mut reader, true).unwrap();
        assert!(reader.at_end());
        let points = apply_point_list((0, 0), &deltas, 0).unwrap();
        assert_eq!(points, vec![(0, 0), (6, 0), (6, 4), (-2, 4), (-2, 2)]);

        // SEMI P39 Table 8: explicit manhattan point-list.
        let bytes = [0x02, 0x05, 0x20, 0x19, 0x12, 0x0b, 0x12];
        let mut reader = Reader {
            input: &bytes,
            pos: 0,
        };
        let deltas = read_point_list(&mut reader, true).unwrap();
        assert_eq!(deltas, vec![(8, 0), (0, 6), (-4, 0), (0, -2), (-4, 0)]);
    }

    #[test]
    fn placement_type_18_reads_real_angle_and_magnification() {
        let mut body = Vec::new();
        for name in ["A", "B"] {
            push_unsigned(&mut body, record::CELLNAME);
            push_string(&mut body, name);
        }
        push_unsigned(&mut body, record::CELL_REF);
        push_unsigned(&mut body, 0); // cell A
        push_unsigned(&mut body, record::CELL_REF);
        push_unsigned(&mut body, 1); // cell B (top, last)
        push_unsigned(&mut body, record::PLACEMENT_TRANSFORMED);
        body.push(0x80 | 0x40 | 0x20 | 0x10 | 0x04 | 0x02 | 0x01); // C N X Y M A F
        push_unsigned(&mut body, 0); // reference to A
        push_real(&mut body, 1.0).unwrap();
        push_real(&mut body, 90.0).unwrap();
        push_signed(&mut body, 7).unwrap();
        push_signed(&mut body, -9).unwrap();
        let layout = read_oasis(&stream(&body)).unwrap();
        assert_eq!(layout.top, "B");
        let instance = &layout.cells["B"].instances[0];
        assert_eq!(instance.name, "PLACEMENT_0");
        assert_eq!(instance.cell, "A");
        assert_eq!(instance.origin, (7, -9));
        assert_eq!(instance.transform, Transform::MXR90);
    }

    #[test]
    fn bad_magic_is_rejected() {
        let error = read_oasis(b"%SEMI-OASIS\n").unwrap_err();
        assert!(error.0.contains("magic"), "{error}");
    }

    #[test]
    fn truncated_varint_is_rejected_with_its_offset() {
        let bytes = [OASIS_MAGIC.as_slice(), &[0x81]].concat();
        let error = read_oasis(&bytes).unwrap_err();
        assert!(error.0.contains("truncated"), "{error}");
        assert!(error.0.contains("byte 13"), "{error}");
    }

    #[test]
    fn unsupported_name_table_is_rejected() {
        let error = read_oasis(&stream(&[11])).unwrap_err(); // record '11': LAYERNAME
        assert!(error.0.contains("LAYERNAME"), "{error}");
        assert!(error.0.contains("unsupported"), "{error}");
    }

    #[test]
    fn cblock_is_rejected() {
        let error = read_oasis(&stream(&[record::CBLOCK as u8])).unwrap_err();
        assert!(error.0.contains("CBLOCK"), "{error}");
        assert!(error.0.contains("compression"), "{error}");
    }

    #[test]
    fn dangling_placement_is_rejected() {
        let mut body = Vec::new();
        for name in ["A", "GHOST"] {
            push_unsigned(&mut body, record::CELLNAME);
            push_string(&mut body, name);
        }
        push_unsigned(&mut body, record::CELL_REF);
        push_unsigned(&mut body, 0);
        body.extend_from_slice(&placement_body(1));
        let error = read_oasis(&stream(&body)).unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");
    }

    #[test]
    fn missing_end_and_trailing_bytes_are_rejected() {
        let bytes = stream(&cell_body("A", &[]));
        let error = read_oasis(&bytes[..bytes.len() - END_RECORD_BYTES]).unwrap_err();
        assert!(error.0.contains("END"), "{error}");

        let mut trailing = bytes.clone();
        trailing.push(0);
        let error = read_oasis(&trailing).unwrap_err();
        assert!(error.0.contains("after the END record"), "{error}");
    }

    #[test]
    fn short_end_record_is_rejected() {
        let mut bytes = stream(&cell_body("A", &[]));
        let end = bytes.len() - END_RECORD_BYTES;
        bytes.drain(end + 1..end + 3); // shrink the padding length field
        let error = read_oasis(&bytes).unwrap_err();
        assert!(error.0.contains("END record"), "{error}");
    }

    #[test]
    fn every_truncation_is_rejected_without_panicking() {
        let bytes = write_oasis(&sample_layout()).unwrap();
        for cut in 0..bytes.len() {
            assert!(
                read_oasis(&bytes[..cut]).is_err(),
                "truncation at {cut} parsed"
            );
        }
    }

    #[test]
    fn repetition_modal_reuse_and_relative_mode_are_rejected() {
        // RECTANGLE with R=1 (bit 2) after valid explicit fields.
        let mut elements = Vec::new();
        push_unsigned(&mut elements, record::RECTANGLE);
        elements.push(0x7b | 0x04);
        for value in [1, 2, 3, 4] {
            push_unsigned(&mut elements, value);
        }
        push_signed(&mut elements, 0).unwrap();
        push_signed(&mut elements, 0).unwrap();
        let error = read_oasis(&stream(&cell_body("A", &elements))).unwrap_err();
        assert!(error.0.contains("repetition"), "{error}");

        // RECTANGLE that relies on modal layer/datatype (L and D bits clear).
        let mut elements = Vec::new();
        push_unsigned(&mut elements, record::RECTANGLE);
        elements.push(0x70); // W H X Y only
        for value in [3, 4] {
            push_unsigned(&mut elements, value);
        }
        push_signed(&mut elements, 0).unwrap();
        push_signed(&mut elements, 0).unwrap();
        let error = read_oasis(&stream(&cell_body("A", &elements))).unwrap_err();
        assert!(error.0.contains("modal"), "{error}");

        // XYRELATIVE.
        let error = read_oasis(&stream(&cell_body("A", &[record::XYRELATIVE as u8]))).unwrap_err();
        assert!(error.0.contains("XYRELATIVE"), "{error}");
    }

    #[test]
    fn odd_path_width_is_rejected_by_the_writer() {
        let mut layout = sample_layout();
        layout.cells.get_mut("LEAF").unwrap().shapes[1].geometry = Geometry::Path {
            points: vec![(0, 0), (10, 0)],
            width: 21,
        };
        let error = write_oasis(&layout).unwrap_err();
        assert!(error.0.contains("odd width"), "{error}");
    }

    #[test]
    fn writer_rejects_names_that_are_not_oasis_n_strings() {
        let mut layout = sample_layout();
        let mut cell = layout.cells.remove("MID").unwrap();
        cell.name = "MI D".to_string(); // space is not an n-string character
        layout.cells.insert("MI D".to_string(), cell);
        for instance in &mut layout.cells.get_mut("TOP").unwrap().instances {
            if instance.cell == "MID" {
                instance.cell = "MI D".to_string();
            }
        }
        let error = write_oasis(&layout).unwrap_err();
        assert!(error.0.contains("n-string"), "{error}");
    }

    #[test]
    fn fuzz_arbitrary_bytes_never_panics() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let valid = write_oasis(&sample_layout()).unwrap();
        for case in 0..500u32 {
            let bytes = if case % 2 == 0 {
                let length = (next() % 64) as usize;
                let mut bytes: Vec<u8> = (0..length).map(|_| (next() & 0xff) as u8).collect();
                if case % 4 == 0 {
                    let mut with_magic = OASIS_MAGIC.to_vec();
                    with_magic.extend_from_slice(&bytes);
                    bytes = with_magic;
                }
                bytes
            } else {
                let mut bytes = valid.clone();
                match next() % 4 {
                    0 => {
                        let cut = (next() as usize) % bytes.len();
                        bytes.truncate(cut);
                    }
                    1 => {
                        let index = (next() as usize) % bytes.len();
                        bytes[index] ^= 1 << (next() % 8);
                    }
                    2 => {
                        let index = (next() as usize) % bytes.len();
                        bytes[index] = (next() & 0xff) as u8;
                    }
                    _ => {
                        let index = (next() as usize) % bytes.len();
                        bytes.insert(index, (next() & 0xff) as u8);
                    }
                }
                bytes
            };
            let _ = read_oasis(&bytes);
        }
    }
}
