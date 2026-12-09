//! Durable schematic text codec, format version 1.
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
//! same bytes.
//!
//! Bus nets need no format change: ports and terminals are stored verbatim,
//! so a bus reference `data[3:0]` or a bit-select `data[2]` is simply the
//! stored string in version 1 (no commas, so the terminal field stays
//! unambiguous). Decoding builds the schematic through the validating
//! constructors and re-checks the schematic-wide bus rules before returning.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::SchematicError;
use crate::ir::{Instance, Master, Schematic};

/// Durable schematic text codec (format version 1).
pub struct SchematicCodec;

const FORMAT_VERSION: &str = "1";

impl SchematicCodec {
    /// Serializes a schematic deterministically, always ending with a LF.
    pub fn serialize(schematic: &Schematic) -> Result<String, SchematicError> {
        schematic.validate()?;
        let mut output = String::new();
        let _ = writeln!(output, "ICSTUDIO_SCHEMATIC\t{FORMAT_VERSION}");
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
        Ok(output)
    }

    /// Parses a format-version-1 schematic, rejecting anything ambiguous.
    pub fn deserialize(text: &str) -> Result<Schematic, SchematicError> {
        let mut lines = text.split('\n').enumerate().peekable();
        let mut header_seen = false;
        let mut schematic: Option<Schematic> = None;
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
                    if fields.len() != 2 || fields[1] != FORMAT_VERSION {
                        return Err(invalid(
                            line_number,
                            "unsupported schematic format; expected 'ICSTUDIO_SCHEMATIC\t1'",
                        ));
                    }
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
                    let terminals = if fields[3].is_empty() {
                        Vec::new()
                    } else {
                        fields[3]
                            .split(',')
                            .map(unescape)
                            .collect::<Result<Vec<_>, _>>()?
                    };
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
        let schematic =
            schematic.ok_or_else(|| SchematicError("schematic record is missing".to_string()))?;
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
