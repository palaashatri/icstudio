//! Durable schematic text codec, format versions 1, 2, and 3.
//!
//! The format is deterministic UTF-8 with LF line endings and tab-separated
//! fields. Backslash, tab, LF, and CR inside a field are escaped as `\\`,
//! `\t`, `\n`, and `\r`.
//!
//! ```text
//! ICSTUDIO_SCHEMATIC<TAB>1
//! schematic<TAB>NAME<TAB>REVISION
//! port<TAB>NAME
//! param<TAB>KEY<TAB>VALUE
//! instance<TAB>NAME<TAB>MASTER<TAB>TERM1,TERM2,...<TAB>MODEL_OR_VALUE<TAB>K1=V1;K2=V2
//! ```
//!
//! `MASTER` is `primitive:<device>` or `subckt:<name>`. An empty parameter map
//! is the empty final field. Serialization orders ports as stored, then
//! parameters and instances by name, so the same schematic always produces the
//! same bytes. An empty instance terminal (connected only by wires) is
//! the empty segment between commas in the terminal field, so a sole
//! empty terminal is the empty field itself: an empty field decodes as
//! exactly one empty terminal, never as zero terminals (the IR forbids
//! zero-terminal instances everywhere, so no legal value is lost). The
//! frozen schematic schema's "an empty field means no terminals" line
//! predates this reading and is owed a correction by its integrator;
//! the schema file is unchanged here.
//!
//! # Version rule
//!
//! Version 2 adds graphical records after the instance records:
//!
//! ```text
//! pos<TAB>INSTANCE<TAB>X<TAB>Y
//! wire<TAB>FROM_INSTANCE<TAB>FROM_PIN<TAB>TO_INSTANCE<TAB>TO_PIN[<TAB>X,Y;X,Y,...]
//! label<TAB>NET<TAB>X<TAB>Y
//! orient<TAB>INSTANCE<TAB>TOKEN
//! portdir<TAB>PORT<TAB>TOKEN
//! ```
//!
//! The optional trailing wire field is the v2 via extension: editable
//! via points as `x,y` pairs joined by `;` (e.g. `100,50;200,50`). It is
//! emitted only when the wire carries via points, so a wire without via
//! points -- and therefore every v1 file and every graphical-data-free
//! v2 file -- serializes byte-for-byte exactly as before this extension.
//! The frozen schematic schema (`schemas/`) is unchanged; the extension
//! is documented here and in `ir::Wire`. The reader accepts both wire
//! spellings and rejects a malformed via list (empty field or point,
//! missing/extra commas, non-integer, off-grid, out-of-bounds, or more
//! than [`MAX_WIRE_VIA_POINTS`](crate::MAX_WIRE_VIA_POINTS) points) with
//! a line error.
//!
//! An `orient` record is emitted only for a non-default orientation
//! ([`Orientation::R0`](crate::Orientation::R0) is the absence of a
//! record), so an orientation-free schematic serializes exactly as
//! before this extension. A `portdir` record is likewise emitted
//! only for a non-default port direction
//! ([`PinDirection::Bidirectional`](crate::PinDirection::Bidirectional)
//! is the absence of a record, after the `orient` records), so a
//! direction-free schematic serializes exactly as before.
//!
//! Serialization emits version 1 whenever the schematic carries no
//! positions, wires, labels, non-default orientations, or
//! non-default port directions, and
//! version 2 otherwise; a v1 file
//! therefore serializes byte-for-byte unchanged, and any v1 file the
//! reader accepts re-emits as the same v1 bytes. The reader accepts
//! both versions (and a version-2 file with no graphical records),
//! rejects any other version and any unknown record with a line
//! error, and rejects graphical records inside a version-1 file.
//! Graphical records may appear in any order after the schematic
//! record; they are applied once every instance is known and the
//! result is fully validated before it is returned.
//!
//! # Version 3 (parameter definitions)
//!
//! Version 3 adds one record per typed parameter definition
//! ([`ParameterDef`](crate::ParameterDef)), emitted after the
//! instance records and before any graphical records:
//!
//! ```text
//! paramdef<TAB>NAME<TAB>TYPE<TAB>MIN<TAB>MAX<TAB>VISIBILITY[<TAB>VALUES...]
//! ```
//!
//! `TYPE` is `token|integer|number|enum`, `VISIBILITY` is
//! `visible|hidden`, and `-` spells an absent `min`/`max` bound.
//! Version 3 is emitted if and only if the schematic carries at
//! least one parameter definition, so a schematic with no
//! definitions serializes byte-for-byte exactly as before (v1
//! without graphical data, v2 with it). The reader accepts v1, v2,
//! and v3, rejects `paramdef` records in v1/v2 files with a line
//! error (mirroring the graphical-record discipline), and applies
//! collected definitions after every record has been read, so a
//! `paramdef` record may appear anywhere after the schematic
//! record. Names, bounds, and values are validated tokens (no tab,
//! CR, or LF) by the IR, so the existing field escaping ([`escape`])
//! is the identity on them apart from backslash; it is applied
//! uniformly regardless, and `-` is unambiguous as the absent-bound
//! sentinel because no valid bound token parses from `-`.
//!
//! Bus nets need no format change: ports and terminals are stored verbatim,
//! so a bus reference `data[3:0]` or a bit-select `data[2]` is simply the
//! stored string in version 1 (no commas, so the terminal field stays
//! unambiguous). Decoding builds the schematic through the validating
//! constructors and re-checks the schematic-wide bus rules before returning.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::PinDirection;
use crate::SchematicError;
use crate::ir::{
    Instance, Master, NetLabel, Orientation, ParameterDef, ParameterType, PinRef, Schematic, Wire,
    validate_via_list,
};

/// Durable schematic text codec (format versions 1, 2, and 3; see
/// the module documentation for the version rule).
pub struct SchematicCodec;

const FORMAT_VERSION_1: &str = "1";
const FORMAT_VERSION_2: &str = "2";
const FORMAT_VERSION_3: &str = "3";

impl SchematicCodec {
    /// Serializes a schematic deterministically, always ending with a LF.
    ///
    /// Version 3 is emitted if and only if the schematic carries
    /// parameter definitions (`paramdef` records after the instance
    /// records, before any graphical records). Otherwise version 1
    /// is emitted when the schematic carries no positions, wires,
    /// labels, non-default orientations, or non-default port
    /// directions, and version 2 (with `pos`, `wire`, `label`,
    /// `orient`, and `portdir` records, in that order, after the
    /// instance records) otherwise -- so a definition-free schematic
    /// serializes byte-for-byte exactly as before version 3.
    pub fn serialize(schematic: &Schematic) -> Result<String, SchematicError> {
        schematic.validate()?;
        let graphical = !schematic.positions().is_empty()
            || !schematic.wires().is_empty()
            || !schematic.labels().is_empty()
            || schematic
                .orientations()
                .values()
                .any(|orientation| *orientation != Orientation::R0)
            || schematic
                .port_directions()
                .values()
                .any(|direction| *direction != PinDirection::Bidirectional);
        let has_parameter_defs = !schematic.parameter_defs().is_empty();
        let version = if has_parameter_defs {
            FORMAT_VERSION_3
        } else if graphical {
            FORMAT_VERSION_2
        } else {
            FORMAT_VERSION_1
        };
        let mut output = String::new();
        let _ = writeln!(output, "ICSTUDIO_SCHEMATIC\t{version}");
        let _ = writeln!(
            output,
            "schematic\t{}\t{}",
            escape(schematic.name()),
            schematic.revision()
        );
        for port in schematic.ports() {
            let _ = writeln!(output, "port\t{}", escape(port));
        }
        for (name, value) in schematic.parameters() {
            let _ = writeln!(output, "param\t{}\t{}", escape(name), escape(value));
        }
        for instance in schematic.instances().values() {
            let mut terminals = Vec::with_capacity(instance.terminals().len());
            for terminal in instance.terminals() {
                if terminal.contains(',') {
                    return Err(SchematicError(format!(
                        "terminal '{terminal}' of instance '{}' contains the terminal separator ','",
                        instance.name()
                    )));
                }
                terminals.push(escape(terminal));
            }
            let mut parameters = String::new();
            for (name, value) in instance.parameters() {
                if name.contains('=') || name.contains(';') {
                    return Err(SchematicError(format!(
                        "parameter name '{name}' of instance '{}' contains a parameter separator",
                        instance.name()
                    )));
                }
                if value.contains(';') {
                    return Err(SchematicError(format!(
                        "parameter value '{value}' of instance '{}' contains the parameter separator ';'",
                        instance.name()
                    )));
                }
                if !parameters.is_empty() {
                    parameters.push(';');
                }
                parameters.push_str(&escape(name));
                parameters.push('=');
                parameters.push_str(&escape(value));
            }
            let _ = writeln!(
                output,
                "instance\t{}\t{}\t{}\t{}\t{}",
                escape(instance.name()),
                escape(&instance.master().text()),
                terminals.join(","),
                escape(instance.model_or_value()),
                parameters
            );
        }
        if has_parameter_defs {
            for def in schematic.parameter_defs() {
                let min = def
                    .min
                    .as_deref()
                    .map(escape)
                    .unwrap_or_else(|| "-".to_string());
                let max = def
                    .max
                    .as_deref()
                    .map(escape)
                    .unwrap_or_else(|| "-".to_string());
                let visibility = if def.visible { "visible" } else { "hidden" };
                let mut record = format!(
                    "paramdef\t{}\t{}\t{min}\t{max}\t{visibility}",
                    escape(&def.name),
                    def.param_type.text()
                );
                for value in &def.values {
                    record.push('\t');
                    record.push_str(&escape(value));
                }
                let _ = writeln!(output, "{record}");
            }
        }
        if graphical {
            for (instance, position) in schematic.positions() {
                let _ = writeln!(
                    output,
                    "pos\t{}\t{}\t{}",
                    escape(instance),
                    position.0,
                    position.1
                );
            }
            for wire in schematic.wires() {
                if wire.via.is_empty() {
                    // Historical spelling: byte-identical to pre-via v2.
                    let _ = writeln!(
                        output,
                        "wire\t{}\t{}\t{}\t{}",
                        escape(&wire.from.instance),
                        wire.from.pin,
                        escape(&wire.to.instance),
                        wire.to.pin
                    );
                } else {
                    let via = wire
                        .via
                        .iter()
                        .map(|(x, y)| format!("{x},{y}"))
                        .collect::<Vec<_>>()
                        .join(";");
                    let _ = writeln!(
                        output,
                        "wire\t{}\t{}\t{}\t{}\t{}",
                        escape(&wire.from.instance),
                        wire.from.pin,
                        escape(&wire.to.instance),
                        wire.to.pin,
                        via
                    );
                }
            }
            for label in schematic.labels() {
                let _ = writeln!(
                    output,
                    "label\t{}\t{}\t{}",
                    escape(&label.net),
                    label.position.0,
                    label.position.1
                );
            }
            // Only non-default orientations are records; `R0` is the
            // absence of one (the IR already stores it that way, and
            // the filter keeps this true for any stored map).
            for (instance, orientation) in schematic.orientations() {
                if *orientation != Orientation::R0 {
                    let _ = writeln!(
                        output,
                        "orient\t{}\t{}",
                        escape(instance),
                        orientation.text()
                    );
                }
            }
            // Only non-default port directions are records;
            // `Bidirectional` is the absence of one (the IR already
            // stores it that way, and the filter keeps this true for
            // any stored map).
            for (port, direction) in schematic.port_directions() {
                if *direction != PinDirection::Bidirectional {
                    let _ = writeln!(output, "portdir\t{}\t{}", escape(port), direction.text());
                }
            }
        }
        Ok(output)
    }

    /// Parses a format-version-1, version-2, or version-3 schematic,
    /// rejecting anything ambiguous (unknown versions and records
    /// are line errors, as are graphical records in a version-1 file
    /// and `paramdef` records in a version-1 or version-2 file).
    pub fn deserialize(text: &str) -> Result<Schematic, SchematicError> {
        let mut lines = text.split('\n').enumerate().peekable();
        let mut header_seen = false;
        let mut version: Option<&str> = None;
        let mut schematic: Option<Schematic> = None;
        // Graphical records are collected with their line numbers and
        // applied after every instance exists.
        let mut positions: Vec<(usize, String, (i64, i64))> = Vec::new();
        let mut wires: Vec<(usize, Wire)> = Vec::new();
        let mut labels: Vec<(usize, NetLabel)> = Vec::new();
        let mut orientations: Vec<(usize, String, Orientation)> = Vec::new();
        let mut port_directions: Vec<(usize, String, PinDirection)> = Vec::new();
        // Parameter definitions are likewise collected with their
        // line numbers and applied after every parameter is known.
        let mut parameter_defs: Vec<(usize, ParameterDef)> = Vec::new();
        while let Some((index, raw)) = lines.next() {
            let line_number = index + 1;
            let is_last = lines.peek().is_none();
            if raw.contains('\r') {
                return Err(invalid(
                    line_number,
                    "raw CR is not allowed; the format uses LF line endings",
                ));
            }
            if raw.is_empty() {
                if is_last {
                    continue;
                }
                return Err(invalid(line_number, "blank line"));
            }
            let fields: Vec<&str> = raw.split('\t').collect();
            match fields[0] {
                "ICSTUDIO_SCHEMATIC" => {
                    if header_seen || index != 0 {
                        return Err(invalid(line_number, "duplicate or misplaced header"));
                    }
                    if fields.len() != 2
                        || (fields[1] != FORMAT_VERSION_1
                            && fields[1] != FORMAT_VERSION_2
                            && fields[1] != FORMAT_VERSION_3)
                    {
                        return Err(invalid(
                            line_number,
                            "unsupported schematic format; expected \
                             'ICSTUDIO_SCHEMATIC\t1', 'ICSTUDIO_SCHEMATIC\t2', or \
                             'ICSTUDIO_SCHEMATIC\t3'",
                        ));
                    }
                    version = Some(fields[1]);
                    header_seen = true;
                }
                "schematic" => {
                    if schematic.is_some() {
                        return Err(invalid(line_number, "duplicate schematic record"));
                    }
                    expect_fields(line_number, &fields, 3)?;
                    let name = unescape(fields[1])?;
                    let revision: u64 = fields[2].parse().map_err(|_| {
                        invalid(line_number, &format!("invalid revision '{}'", fields[2]))
                    })?;
                    schematic = Some(Schematic::new(name)?.with_revision(revision));
                }
                "port" => {
                    expect_fields(line_number, &fields, 2)?;
                    let port = unescape(fields[1])?;
                    with_current(&mut schematic, line_number, |current| {
                        current.with_port(port)
                    })?;
                }
                "param" => {
                    expect_fields(line_number, &fields, 3)?;
                    let name = unescape(fields[1])?;
                    let value = unescape(fields[2])?;
                    with_current(&mut schematic, line_number, |current| {
                        current.with_parameter(name, value)
                    })?;
                }
                "instance" => {
                    expect_fields(line_number, &fields, 6)?;
                    let name = unescape(fields[1])?;
                    let master = Master::parse(&unescape(fields[2])?)?;
                    // An empty field splits to exactly one empty
                    // segment: one empty (wire-connected) terminal.
                    // Zero terminals is unrepresentable -- IR forbids
                    // it in every constructor and in `validate`, so
                    // `serialize` rejects it before joining.
                    let terminals = fields[3]
                        .split(',')
                        .map(unescape)
                        .collect::<Result<Vec<_>, _>>()?;
                    let model_or_value = unescape(fields[4])?;
                    let mut parameters = BTreeMap::new();
                    if !fields[5].is_empty() {
                        for assignment in fields[5].split(';') {
                            let Some((key, value)) = assignment.split_once('=') else {
                                return Err(invalid(
                                    line_number,
                                    &format!("invalid parameter assignment '{assignment}'"),
                                ));
                            };
                            let key = unescape(key)?;
                            let value = unescape(value)?;
                            if parameters.insert(key.clone(), value).is_some() {
                                return Err(invalid(
                                    line_number,
                                    &format!("duplicate parameter '{key}'"),
                                ));
                            }
                        }
                    }
                    let instance =
                        Instance::from_parts(name, master, terminals, model_or_value, parameters)?;
                    with_current(&mut schematic, line_number, |current| {
                        current.with_instance(instance)
                    })?;
                }
                "paramdef" => {
                    if version != Some(FORMAT_VERSION_3) {
                        return Err(invalid(
                            line_number,
                            "record 'paramdef' requires schematic format version 3",
                        ));
                    }
                    if schematic.is_none() {
                        return Err(invalid(line_number, "record before the schematic line"));
                    }
                    if fields.len() < 6 {
                        return Err(invalid(
                            line_number,
                            &format!(
                                "record 'paramdef' has {} fields, expected at least 6",
                                fields.len()
                            ),
                        ));
                    }
                    let name = unescape(fields[1])?;
                    let param_type = ParameterType::parse(fields[2])
                        .map_err(|error| invalid(line_number, &error.0))?;
                    let min = parse_optional_bound(fields[3])?;
                    let max = parse_optional_bound(fields[4])?;
                    let visible = match fields[5] {
                        "visible" => true,
                        "hidden" => false,
                        other => {
                            return Err(invalid(
                                line_number,
                                &format!(
                                    "invalid paramdef visibility '{other}': expected \
                                     'visible' or 'hidden'"
                                ),
                            ));
                        }
                    };
                    let mut values = Vec::with_capacity(fields.len() - 6);
                    for field in &fields[6..] {
                        values.push(unescape(field)?);
                    }
                    if parameter_defs.iter().any(|(_, seen)| seen.name == name) {
                        return Err(invalid(
                            line_number,
                            &format!("duplicate parameter definition '{name}'"),
                        ));
                    }
                    parameter_defs.push((
                        line_number,
                        ParameterDef {
                            name,
                            param_type,
                            values,
                            min,
                            max,
                            visible,
                        },
                    ));
                }
                "pos" | "wire" | "label" | "orient" | "portdir" => {
                    if version == Some(FORMAT_VERSION_1) {
                        return Err(invalid(
                            line_number,
                            &format!("record '{}' requires schematic format version 2", fields[0]),
                        ));
                    }
                    if schematic.is_none() {
                        return Err(invalid(line_number, "record before the schematic line"));
                    }
                    match fields[0] {
                        "pos" => {
                            expect_fields(line_number, &fields, 4)?;
                            let instance = unescape(fields[1])?;
                            let position = (
                                parse_coordinate(line_number, fields[2])?,
                                parse_coordinate(line_number, fields[3])?,
                            );
                            if positions.iter().any(|(_, seen, _)| *seen == instance) {
                                return Err(invalid(
                                    line_number,
                                    &format!("duplicate position for instance '{instance}'"),
                                ));
                            }
                            positions.push((line_number, instance, position));
                        }
                        "wire" => {
                            if fields.len() != 5 && fields.len() != 6 {
                                return Err(invalid(
                                    line_number,
                                    &format!(
                                        "record 'wire' has {} fields, expected 5 or 6",
                                        fields.len()
                                    ),
                                ));
                            }
                            let via = if fields.len() == 6 {
                                parse_via_field(line_number, fields[5])?
                            } else {
                                Vec::new()
                            };
                            let wire = Wire {
                                from: PinRef {
                                    instance: unescape(fields[1])?,
                                    pin: parse_pin(line_number, fields[2])?,
                                },
                                to: PinRef {
                                    instance: unescape(fields[3])?,
                                    pin: parse_pin(line_number, fields[4])?,
                                },
                                via,
                            };
                            if wires.iter().any(|(_, seen)| seen.same_wire(&wire)) {
                                return Err(invalid(line_number, "duplicate wire record"));
                            }
                            wires.push((line_number, wire));
                        }
                        "orient" => {
                            expect_fields(line_number, &fields, 3)?;
                            let instance = unescape(fields[1])?;
                            let orientation = Orientation::parse(fields[2])
                                .map_err(|error| invalid(line_number, &error.0))?;
                            if orientations.iter().any(|(_, seen, _)| *seen == instance) {
                                return Err(invalid(
                                    line_number,
                                    &format!("duplicate orientation for instance '{instance}'"),
                                ));
                            }
                            orientations.push((line_number, instance, orientation));
                        }
                        "portdir" => {
                            expect_fields(line_number, &fields, 3)?;
                            let port = unescape(fields[1])?;
                            let direction = PinDirection::parse(fields[2])
                                .map_err(|error| invalid(line_number, &error.0))?;
                            if port_directions.iter().any(|(_, seen, _)| *seen == port) {
                                return Err(invalid(
                                    line_number,
                                    &format!("duplicate port direction for port '{port}'"),
                                ));
                            }
                            port_directions.push((line_number, port, direction));
                        }
                        _ => {
                            expect_fields(line_number, &fields, 4)?;
                            let label = NetLabel {
                                net: unescape(fields[1])?,
                                position: (
                                    parse_coordinate(line_number, fields[2])?,
                                    parse_coordinate(line_number, fields[3])?,
                                ),
                            };
                            if labels.iter().any(|(_, seen)| *seen == label) {
                                return Err(invalid(line_number, "duplicate label record"));
                            }
                            labels.push((line_number, label));
                        }
                    }
                }
                other => {
                    return Err(invalid(line_number, &format!("unknown record '{other}'")));
                }
            }
        }
        if !header_seen {
            return Err(SchematicError(
                "schematic text is empty or missing the ICSTUDIO_SCHEMATIC header".to_string(),
            ));
        }
        let mut schematic =
            schematic.ok_or_else(|| SchematicError("schematic record is missing".to_string()))?;
        for (_line, def) in parameter_defs {
            schematic = schematic.with_parameter_def(def)?;
        }
        for (_line, instance, position) in positions {
            schematic = schematic.with_position(instance, position)?;
        }
        for (_line, wire) in wires {
            schematic = schematic.with_wire(wire)?;
        }
        for (_line, label) in labels {
            schematic = schematic.with_label(label)?;
        }
        for (_line, instance, orientation) in orientations {
            schematic = schematic.with_orientation(instance, orientation)?;
        }
        for (_line, port, direction) in port_directions {
            schematic = schematic.with_port_direction(port, direction)?;
        }
        schematic.validate()?;
        Ok(schematic)
    }
}

fn expect_fields(
    line_number: usize,
    fields: &[&str],
    expected: usize,
) -> Result<(), SchematicError> {
    if fields.len() != expected {
        return Err(invalid(
            line_number,
            &format!(
                "record '{}' has {} fields, expected {expected}",
                fields[0],
                fields.len()
            ),
        ));
    }
    Ok(())
}

fn parse_coordinate(line_number: usize, field: &str) -> Result<i64, SchematicError> {
    field
        .parse::<i64>()
        .map_err(|_| invalid(line_number, &format!("invalid coordinate '{field}'")))
}

/// Parses the optional v2 wire via field (`x,y;x,y`, see the module
/// docs), rejecting malformed lists with a line error. Semantic checks
/// (count, grid, bounds) reuse the IR via validation so the reader and
/// the builders agree exactly.
fn parse_via_field(line_number: usize, field: &str) -> Result<Vec<(i64, i64)>, SchematicError> {
    if field.is_empty() {
        return Err(invalid(line_number, "malformed wire via list: empty field"));
    }
    let mut via = Vec::new();
    for point in field.split(';') {
        if point.is_empty() {
            return Err(invalid(
                line_number,
                &format!("malformed wire via list '{field}': empty point"),
            ));
        }
        let mut coordinates = point.split(',');
        let x = coordinates.next().unwrap_or_default();
        let Some(y) = coordinates.next() else {
            return Err(invalid(
                line_number,
                &format!("malformed wire via point '{point}': expected 'x,y'"),
            ));
        };
        if coordinates.next().is_some() {
            return Err(invalid(
                line_number,
                &format!("malformed wire via point '{point}': expected 'x,y'"),
            ));
        }
        let x = x.parse::<i64>().map_err(|_| {
            invalid(
                line_number,
                &format!("malformed wire via point '{point}': invalid x coordinate '{x}'"),
            )
        })?;
        let y = y.parse::<i64>().map_err(|_| {
            invalid(
                line_number,
                &format!("malformed wire via point '{point}': invalid y coordinate '{y}'"),
            )
        })?;
        via.push((x, y));
    }
    validate_via_list(&via).map_err(|error| invalid(line_number, &error.0))?;
    Ok(via)
}

/// Parses an optional `paramdef` bound field: `-` is an absent
/// bound, anything else is the escaped bound string as written
/// (its type-specific parse happens in IR validation).
fn parse_optional_bound(field: &str) -> Result<Option<String>, SchematicError> {
    if field == "-" {
        Ok(None)
    } else {
        Ok(Some(unescape(field)?))
    }
}

fn parse_pin(line_number: usize, field: &str) -> Result<usize, SchematicError> {
    field
        .parse::<usize>()
        .map_err(|_| invalid(line_number, &format!("invalid pin index '{field}'")))
}

fn with_current(
    schematic: &mut Option<Schematic>,
    line_number: usize,
    update: impl FnOnce(Schematic) -> Result<Schematic, SchematicError>,
) -> Result<(), SchematicError> {
    let current = schematic
        .take()
        .ok_or_else(|| invalid(line_number, "record before the schematic line"))?;
    *schematic = Some(update(current)?);
    Ok(())
}

fn invalid(line_number: usize, message: &str) -> SchematicError {
    SchematicError(format!("line {line_number}: {message}"))
}

/// Escapes a field: `\\`, `\t`, `\n`, `\r`.
fn escape(field: &str) -> String {
    let mut output = String::with_capacity(field.len());
    for character in field.chars() {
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

/// Reverses [`escape`], rejecting unknown escapes.
fn unescape(field: &str) -> Result<String, SchematicError> {
    let mut output = String::with_capacity(field.len());
    let mut characters = field.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some(other) => {
                return Err(SchematicError(format!(
                    "unsupported field escape '\\{other}'"
                )));
            }
            None => {
                return Err(SchematicError(
                    "field ends with a trailing backslash".to_string(),
                ));
            }
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_round_trips_every_special_character() {
        let original = "a\\b\tc\nd\re";
        let escaped = escape(original);
        assert_eq!(escaped, "a\\\\b\\tc\\nd\\re");
        assert_eq!(unescape(&escaped).unwrap(), original);
    }

    #[test]
    fn malformed_escapes_are_rejected() {
        assert!(unescape("a\\qb").is_err());
        assert!(unescape("trailing\\").is_err());
    }

    fn schematic_with_subcircuit_terminals(terminals: &[&str]) -> Schematic {
        let instance = Instance::subcircuit(
            "X1",
            "oneport",
            terminals
                .iter()
                .map(|terminal| terminal.to_string())
                .collect(),
        )
        .unwrap();
        Schematic::new("top")
            .unwrap()
            .with_instance(instance)
            .unwrap()
    }

    #[test]
    fn sole_empty_terminal_round_trips() {
        let schematic = schematic_with_subcircuit_terminals(&[""]);
        let text = SchematicCodec::serialize(&schematic).unwrap();
        assert!(
            text.contains("instance\tX1\tsubckt:oneport\t\t\t\n"),
            "{text}"
        );
        let decoded = SchematicCodec::deserialize(&text).unwrap();
        assert_eq!(decoded, schematic);
        assert_eq!(decoded.instances()["X1"].terminals(), [""]);
    }

    #[test]
    fn terminal_lists_round_trip() {
        for terminals in [
            vec!["", "a"],
            vec!["a", ""],
            vec!["a", "b"],
            vec!["", ""],
            vec!["-"],
            vec!["-", ""],
        ] {
            let schematic = schematic_with_subcircuit_terminals(&terminals);
            let text = SchematicCodec::serialize(&schematic).unwrap();
            let decoded = SchematicCodec::deserialize(&text).unwrap();
            assert_eq!(decoded, schematic, "terminals {terminals:?} in {text:?}");
            assert_eq!(decoded.instances()["X1"].terminals(), terminals.as_slice());
        }
    }

    #[test]
    fn zero_terminals_are_illegal_and_empty_field_is_one_terminal() {
        let error = Instance::subcircuit("X1", "oneport", Vec::new()).unwrap_err();
        assert!(
            error.0.contains("instance 'X1' has no terminals"),
            "{error}"
        );

        // An empty terminal field is exactly one empty terminal, so a
        // primitive (which needs two) reports finding one, not zero.
        let text = "ICSTUDIO_SCHEMATIC\t1\nschematic\ttop\t0\n\
                    instance\tR1\tprimitive:resistor\t\t1k\t\n";
        let error = SchematicCodec::deserialize(text).unwrap_err();
        assert!(
            error
                .0
                .contains("instance 'R1' of kind 'resistor' requires 2 terminals, found 1"),
            "{error}"
        );
    }

    #[test]
    fn deserialize_rejects_malformed_text() {
        assert!(SchematicCodec::deserialize("").is_err());
        assert!(SchematicCodec::deserialize("ICSTUDIO_SCHEMATIC\t2\n").is_err());
        assert!(SchematicCodec::deserialize("ICSTUDIO_SCHEMATIC\t1\nport\tp\n").is_err());
        assert!(SchematicCodec::deserialize("ICSTUDIO_SCHEMATIC\t1\nschematic\ts\tx\n").is_err());
        assert!(
            SchematicCodec::deserialize("ICSTUDIO_SCHEMATIC\t1\nschematic\ts\t0\nnope\ta\n")
                .is_err()
        );
        assert!(
            SchematicCodec::deserialize(
                "ICSTUDIO_SCHEMATIC\t1\nschematic\ts\t0\nschematic\tt\t0\n"
            )
            .is_err()
        );
    }
}
