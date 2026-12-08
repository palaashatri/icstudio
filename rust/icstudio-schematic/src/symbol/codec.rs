//! Durable symbol text codec, format version 1.
//!
//! The format is deterministic UTF-8 with LF line endings and tab-separated
//! fields. Backslash, tab, LF, and CR inside a field are escaped as `\\`,
//! `\t`, `\n`, and `\r`.
//!
//! ```text
//! ICSTUDIO_SYMBOL<TAB>1
//! symbol<TAB>NAME<TAB>REVISION
//! pin<TAB>NAME<TAB>DIRECTION<TAB>X<TAB>Y<TAB>LENGTH<TAB>SHAPE
//! shape<TAB>line<TAB>AX<TAB>AY<TAB>BX<TAB>BY
//! shape<TAB>rect<TAB>AX<TAB>AY<TAB>BX<TAB>BY<TAB>FILLED
//! shape<TAB>circle<TAB>CX<TAB>CY<TAB>RADIUS
//! shape<TAB>text<TAB>X<TAB>Y<TAB>TEXT
//! ```
//!
//! `DIRECTION`, `SHAPE`, and shape kinds are the lowercase words documented on
//! [`PinDirection`], [`PinShape`], and [`SymbolShape`]. `FILLED` is `true` or
//! `false`. Pins and shapes are written in stored order, so the same symbol
//! always produces the same bytes.

use std::fmt::Write as _;

use super::ir::{PinDirection, PinShape, Symbol, SymbolError, SymbolPin, SymbolShape};

/// Durable symbol text codec (format version 1).
pub struct SymbolCodec;

const FORMAT_VERSION: &str = "1";

impl SymbolCodec {
    /// Serializes a symbol deterministically, always ending with a LF.
    pub fn serialize(symbol: &Symbol) -> Result<String, SymbolError> {
        symbol.validate()?;
        let mut output = String::new();
        let _ = writeln!(output, "ICSTUDIO_SYMBOL\t{FORMAT_VERSION}");
        let _ = writeln!(
            output,
            "symbol\t{}\t{}",
            escape(symbol.name()),
            symbol.revision()
        );
        for pin in symbol.pins() {
            let _ = writeln!(
                output,
                "pin\t{}\t{}\t{}\t{}\t{}\t{}",
                escape(pin.name()),
                pin.direction().text(),
                pin.position().0,
                pin.position().1,
                pin.length(),
                pin.shape().text()
            );
        }
        for shape in symbol.graphics() {
            match shape {
                SymbolShape::Line { a, b } => {
                    let _ = writeln!(output, "shape\tline\t{}\t{}\t{}\t{}", a.0, a.1, b.0, b.1);
                }
                SymbolShape::Rect { a, b, filled } => {
                    let _ = writeln!(
                        output,
                        "shape\trect\t{}\t{}\t{}\t{}\t{filled}",
                        a.0, a.1, b.0, b.1
                    );
                }
                SymbolShape::Circle { center, radius } => {
                    let _ = writeln!(
                        output,
                        "shape\tcircle\t{}\t{}\t{radius}",
                        center.0, center.1
                    );
                }
                SymbolShape::Text { position, text } => {
                    let _ = writeln!(
                        output,
                        "shape\ttext\t{}\t{}\t{}",
                        position.0,
                        position.1,
                        escape(text)
                    );
                }
            }
        }
        Ok(output)
    }

    /// Parses a format-version-1 symbol, rejecting anything ambiguous.
    pub fn deserialize(text: &str) -> Result<Symbol, SymbolError> {
        let mut lines = text.split('\n').enumerate().peekable();
        let mut header_seen = false;
        let mut symbol: Option<Symbol> = None;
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
                "ICSTUDIO_SYMBOL" => {
                    if header_seen || index != 0 {
                        return Err(invalid(line_number, "duplicate or misplaced header"));
                    }
                    if fields.len() != 2 || fields[1] != FORMAT_VERSION {
                        return Err(invalid(
                            line_number,
                            "unsupported symbol format; expected 'ICSTUDIO_SYMBOL\t1'",
                        ));
                    }
                    header_seen = true;
                }
                "symbol" => {
                    if symbol.is_some() {
                        return Err(invalid(line_number, "duplicate symbol record"));
                    }
                    expect_fields(line_number, &fields, 3)?;
                    let name = unescape(fields[1])?;
                    let revision: u64 = fields[2].parse().map_err(|_| {
                        invalid(line_number, &format!("invalid revision '{}'", fields[2]))
                    })?;
                    symbol = Some(Symbol::new(name)?.with_revision(revision));
                }
                "pin" => {
                    expect_fields(line_number, &fields, 7)?;
                    let name = unescape(fields[1])?;
                    let direction = PinDirection::parse(fields[2])
                        .map_err(|error| line_error(line_number, error))?;
                    let x = parse_i64(line_number, fields[3])?;
                    let y = parse_i64(line_number, fields[4])?;
                    let length = parse_i64(line_number, fields[5])?;
                    let shape = PinShape::parse(fields[6])
                        .map_err(|error| line_error(line_number, error))?;
                    let pin = SymbolPin::new(name, direction, (x, y), length, shape)
                        .map_err(|error| line_error(line_number, error))?;
                    with_current(&mut symbol, line_number, |current| current.with_pin(pin))?;
                }
                "shape" => {
                    let shape = parse_shape(line_number, &fields)?;
                    with_current(&mut symbol, line_number, |current| {
                        current.with_shape(shape)
                    })?;
                }
                other => {
                    return Err(invalid(line_number, &format!("unknown record '{other}'")));
                }
            }
        }
        if !header_seen {
            return Err(SymbolError(
                "symbol text is empty or missing the ICSTUDIO_SYMBOL header".to_string(),
            ));
        }
        symbol.ok_or_else(|| SymbolError("symbol record is missing".to_string()))
    }
}

fn parse_shape(line_number: usize, fields: &[&str]) -> Result<SymbolShape, SymbolError> {
    if fields.len() < 2 {
        return Err(invalid(line_number, "shape record is missing its kind"));
    }
    match fields[1] {
        "line" => {
            expect_fields(line_number, fields, 6)?;
            Ok(SymbolShape::Line {
                a: (
                    parse_i64(line_number, fields[2])?,
                    parse_i64(line_number, fields[3])?,
                ),
                b: (
                    parse_i64(line_number, fields[4])?,
                    parse_i64(line_number, fields[5])?,
                ),
            })
        }
        "rect" => {
            expect_fields(line_number, fields, 7)?;
            let filled = match fields[6] {
                "true" => true,
                "false" => false,
                other => {
                    return Err(invalid(
                        line_number,
                        &format!("invalid rectangle fill '{other}'"),
                    ));
                }
            };
            Ok(SymbolShape::Rect {
                a: (
                    parse_i64(line_number, fields[2])?,
                    parse_i64(line_number, fields[3])?,
                ),
                b: (
                    parse_i64(line_number, fields[4])?,
                    parse_i64(line_number, fields[5])?,
                ),
                filled,
            })
        }
        "circle" => {
            expect_fields(line_number, fields, 5)?;
            Ok(SymbolShape::Circle {
                center: (
                    parse_i64(line_number, fields[2])?,
                    parse_i64(line_number, fields[3])?,
                ),
                radius: parse_i64(line_number, fields[4])?,
            })
        }
        "text" => {
            expect_fields(line_number, fields, 5)?;
            Ok(SymbolShape::Text {
                position: (
                    parse_i64(line_number, fields[2])?,
                    parse_i64(line_number, fields[3])?,
                ),
                text: unescape(fields[4])?,
            })
        }
        other => Err(invalid(
            line_number,
            &format!("unknown shape kind '{other}'"),
        )),
    }
}

fn parse_i64(line_number: usize, field: &str) -> Result<i64, SymbolError> {
    field
        .parse()
        .map_err(|_| invalid(line_number, &format!("invalid integer '{field}'")))
}

fn expect_fields(line_number: usize, fields: &[&str], expected: usize) -> Result<(), SymbolError> {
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
    symbol: &mut Option<Symbol>,
    line_number: usize,
    update: impl FnOnce(Symbol) -> Result<Symbol, SymbolError>,
) -> Result<(), SymbolError> {
    let current = symbol
        .take()
        .ok_or_else(|| invalid(line_number, "record before the symbol line"))?;
    *symbol = Some(update(current).map_err(|error| line_error(line_number, error))?);
    Ok(())
}

fn line_error(line_number: usize, error: SymbolError) -> SymbolError {
    invalid(line_number, &error.0)
}

fn invalid(line_number: usize, message: &str) -> SymbolError {
    SymbolError(format!("line {line_number}: {message}"))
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
fn unescape(field: &str) -> Result<String, SymbolError> {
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
                return Err(SymbolError(format!("unsupported field escape '\\{other}'")));
            }
            None => {
                return Err(SymbolError(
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
}
