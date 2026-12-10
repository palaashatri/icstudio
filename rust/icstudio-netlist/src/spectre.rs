//! Bounded Spectre subset reader/writer lowering to the structural
//! [`Netlist`] IR (the same IR as SPICE and CDL).
//!
//! Accepted grammar:
//!
//! ```text
//! simulator lang=spectre ...             (top level; recognised and ignored)
//! global <net>...                        (top level only, repeatable)
//! subckt <name> (<port>...) [parameters <key>=<value>... | <key>=<value>...]
//! parameters <key>=<value>...            (inside a subckt; circuit parameters)
//! <instance> (<terminal>...) <model> <key>=<value>...
//! ends [<name>]                          (name, when present, must match)
//! ```
//!
//! Instance kinds come from the instance-name designator (`R`/`C`/`V`/`I` two
//! terminals, `M` four, `X` any positive count), exactly as in SPICE. The
//! model token follows the parenthesised terminals; every remaining token
//! must be a strict `key=value` assignment. Values remain strings.
//!
//! Comments: `//` runs to end of line and `/* ... */` may span lines; both
//! are removed before parsing with physical line numbers preserved. A
//! backslash at end of line continues the logical line, which keeps its
//! first line's number. The first leading comment, when present, becomes
//! the netlist title; other comments are discarded.
//!
//! Anything else — unknown statements or directives, unknown device
//! designators, missing parentheses or model, instances outside a subckt, a
//! mismatched `ends` name, an unterminated block comment, or a subckt left
//! open at end of input — is rejected with a line-numbered [`NetlistError`].
//! The first subckt is the top circuit, as in the SPICE parser. Flat
//! (subckt-less) netlists are outside this subset. Canonical SPICE output
//! has no global-net declaration, so a declared global survives a SPICE
//! round trip only where it also appears as a port or instance terminal.

use std::collections::BTreeMap;

use super::{
    Circuit, Instance, Netlist, NetlistBuilder, NetlistError, at_line, device_kind, invalid,
    parse_assignment, validate_name,
};

/// Bounded Spectre parser for the subset documented on this module.
pub struct SpectreParser;

/// Canonical, deterministic Spectre text for a validated netlist.
pub struct SpectreWriter;

/// Parse Spectre text into the structural IR. Equivalent to
/// [`SpectreParser::parse`].
pub fn parse(input: &str) -> Result<Netlist, NetlistError> {
    SpectreParser::parse(input)
}

impl SpectreParser {
    pub fn parse(input: &str) -> Result<Netlist, NetlistError> {
        let (physical, title) = strip_comments(input)?;
        let mut builder = NetlistBuilder::new(title, "Spectre", "subckt", "ends");
        for (text, line_number) in logical_lines(physical)? {
            let tokens = tokenize(&text);
            if tokens.is_empty() {
                continue;
            }
            let head = &tokens[0];
            if head.eq_ignore_ascii_case("subckt") {
                open_circuit(&mut builder, &tokens, line_number)?;
            } else if head.eq_ignore_ascii_case("ends") {
                if tokens.len() > 2 {
                    return Err(invalid(format!(
                        "Spectre ends has unexpected token '{}' at line {line_number}",
                        tokens[2]
                    )));
                }
                builder.close_circuit(tokens.get(1).map(String::as_str), line_number)?;
            } else if head.eq_ignore_ascii_case("parameters") {
                add_parameters(&mut builder, &tokens[1..], line_number)?;
            } else if head.eq_ignore_ascii_case("global") {
                add_globals(&mut builder, &tokens, line_number)?;
            } else if head.eq_ignore_ascii_case("simulator") {
                check_simulator(&builder, &tokens, line_number)?;
            } else if head.starts_with('.') {
                return Err(invalid(format!(
                    "unsupported Spectre directive '{head}' at line {line_number}"
                )));
            } else {
                let instance = parse_instance(&tokens, line_number)?;
                builder.add_instance(instance, line_number)?;
            }
        }
        builder.finish()
    }
}

impl SpectreWriter {
    /// Canonical Spectre: title comment (when non-empty), one sorted `global`
    /// line (when any), then circuits, instances, and parameters in the
    /// sorted order of the IR maps, closed by `ends <name>`.
    pub fn canonical_text(netlist: &Netlist) -> Result<String, NetlistError> {
        netlist.validate()?;
        let mut output = String::new();
        if !netlist.title().is_empty() {
            output.push_str(&format!("// {}\n", netlist.title()));
        }
        if !netlist.globals().is_empty() {
            output.push_str("global");
            for net in netlist.globals() {
                output.push(' ');
                output.push_str(net);
            }
            output.push('\n');
        }
        for circuit in netlist.circuits().values() {
            write_circuit(&mut output, circuit);
        }
        Ok(output)
    }
}

fn write_circuit(output: &mut String, circuit: &Circuit) {
    output.push_str(&format!("subckt {} (", circuit.name()));
    for (index, port) in circuit.ports().iter().enumerate() {
        if index > 0 {
            output.push(' ');
        }
        output.push_str(port);
    }
    output.push_str(")\n");
    if !circuit.parameters().is_empty() {
        output.push_str("parameters");
        for (key, value) in circuit.parameters() {
            output.push_str(&format!(" {key}={value}"));
        }
        output.push('\n');
    }
    for instance in circuit.instances().values() {
        output.push_str(&instance.name);
        output.push_str(" (");
        for (index, terminal) in instance.terminals.iter().enumerate() {
            if index > 0 {
                output.push(' ');
            }
            output.push_str(terminal);
        }
        output.push_str(") ");
        output.push_str(&instance.model_or_value);
        for (key, value) in &instance.parameters {
            output.push_str(&format!(" {key}={value}"));
        }
        output.push('\n');
    }
    output.push_str(&format!("ends {}\n", circuit.name()));
}

fn open_circuit(
    builder: &mut NetlistBuilder,
    tokens: &[String],
    line_number: usize,
) -> Result<(), NetlistError> {
    let Some(name) = tokens.get(1) else {
        return Err(invalid(format!(
            "Spectre subckt requires a name at line {line_number}"
        )));
    };
    let Some(open) = tokens.iter().position(|token| token == "(") else {
        return Err(invalid(format!(
            "Spectre subckt '{name}' missing '(' at line {line_number}"
        )));
    };
    let Some(close_offset) = tokens[open + 1..].iter().position(|token| token == ")") else {
        return Err(invalid(format!(
            "Spectre subckt '{name}' missing ')' at line {line_number}"
        )));
    };
    let close = open + 1 + close_offset;
    let ports: Vec<String> = tokens[open + 1..close].to_vec();
    builder.open_circuit(name, ports, line_number)?;
    let trailing = &tokens[close + 1..];
    let assignments = trailing_assignments(trailing, name, line_number)?;
    for (key, value) in &assignments {
        builder.add_parameter(key, value, line_number)?;
    }
    Ok(())
}

fn trailing_assignments(
    tokens: &[String],
    subckt_name: &str,
    line_number: usize,
) -> Result<Vec<(String, String)>, NetlistError> {
    let start = match tokens.first() {
        None => return Ok(Vec::new()),
        Some(head) if head.eq_ignore_ascii_case("parameters") => {
            if tokens.len() < 2 {
                return Err(invalid(format!(
                    "Spectre subckt '{subckt_name}' parameters require at least one \
                     assignment at line {line_number}"
                )));
            }
            1
        }
        Some(_) => 0,
    };
    let mut assignments = Vec::new();
    for token in &tokens[start..] {
        assignments.push(parse_assignment(token, "Spectre", line_number)?);
    }
    Ok(assignments)
}

fn add_parameters(
    builder: &mut NetlistBuilder,
    tokens: &[String],
    line_number: usize,
) -> Result<(), NetlistError> {
    if tokens.is_empty() {
        return Err(invalid(format!(
            "Spectre parameters requires at least one assignment at line {line_number}"
        )));
    }
    for token in tokens {
        let (key, value) = parse_assignment(token, "Spectre", line_number)?;
        builder.add_parameter(&key, &value, line_number)?;
    }
    Ok(())
}

fn add_globals(
    builder: &mut NetlistBuilder,
    tokens: &[String],
    line_number: usize,
) -> Result<(), NetlistError> {
    if builder.is_active() {
        return Err(invalid(format!(
            "Spectre global inside subckt at line {line_number}"
        )));
    }
    if tokens.len() < 2 {
        return Err(invalid(format!(
            "Spectre global requires at least one net at line {line_number}"
        )));
    }
    for net in &tokens[1..] {
        builder.add_global(net, line_number)?;
    }
    Ok(())
}

fn check_simulator(
    builder: &NetlistBuilder,
    tokens: &[String],
    line_number: usize,
) -> Result<(), NetlistError> {
    let recognised = !builder.is_active()
        && tokens
            .get(1)
            .is_some_and(|token| token.to_ascii_lowercase().starts_with("lang="));
    if recognised {
        Ok(())
    } else {
        Err(invalid(format!(
            "unsupported Spectre construct 'simulator' at line {line_number}"
        )))
    }
}

fn parse_instance(tokens: &[String], line_number: usize) -> Result<Instance, NetlistError> {
    let name = &tokens[0];
    validate_name("instance", name).map_err(|e| at_line(e, line_number))?;
    let (kind, expected) = device_kind(name, "Spectre", line_number)?;
    if tokens.get(1).map(String::as_str) != Some("(") {
        return Err(invalid(format!(
            "Spectre instance '{name}' missing '(' at line {line_number}"
        )));
    }
    let Some(close_offset) = tokens[2..].iter().position(|token| token == ")") else {
        return Err(invalid(format!(
            "Spectre instance '{name}' missing ')' at line {line_number}"
        )));
    };
    let close = 2 + close_offset;
    let terminals: Vec<String> = tokens[2..close].to_vec();
    match expected {
        Some(count) if terminals.len() != count => {
            return Err(invalid(format!(
                "Spectre instance '{name}' expects {count} terminals but got {} \
                 at line {line_number}",
                terminals.len()
            )));
        }
        None if terminals.is_empty() => {
            return Err(invalid(format!(
                "Spectre instance '{name}' is incomplete at line {line_number}: \
                 missing terminals"
            )));
        }
        _ => {}
    }
    let Some(model) = tokens.get(close + 1) else {
        return Err(invalid(format!(
            "Spectre instance '{name}' is incomplete at line {line_number}: missing model"
        )));
    };
    if model.contains('=') {
        return Err(invalid(format!(
            "Spectre instance '{name}' has invalid model '{model}' at line {line_number}"
        )));
    }
    let mut parameters = BTreeMap::new();
    for token in &tokens[close + 2..] {
        let (key, value) = parse_assignment(token, "Spectre", line_number)?;
        parameters.insert(key, value);
    }
    Ok(Instance {
        name: name.clone(),
        kind,
        terminals,
        model_or_value: model.clone(),
        parameters,
        source_line: line_number,
    })
}

/// Split a logical line on whitespace and commas, with `(` and `)` as
/// standalone tokens even when attached to a neighbouring word.
fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in line.chars() {
        match ch {
            c if c.is_whitespace() || c == ',' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            '(' | ')' => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
                tokens.push(ch.to_string());
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn clean_title(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\t' { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Remove `//` and `/* ... */` comments, returning the physical lines (one
/// per input line, so line numbers are preserved) plus the first leading
/// comment as title candidate.
fn strip_comments(input: &str) -> Result<(Vec<(String, usize)>, String), NetlistError> {
    let chars: Vec<char> = input.chars().collect();
    let mut lines: Vec<(String, usize)> = Vec::new();
    let mut current = String::new();
    let mut line_number = 1usize;
    let mut in_block = false;
    let mut block_start = 1usize;
    let mut block_line = String::new();
    let mut title: Option<String> = None;
    let mut seen_content = false;
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if in_block {
            if ch == '*' && next == Some('/') {
                if title.is_none() && !seen_content {
                    let candidate = clean_title(&block_line);
                    if !candidate.is_empty() {
                        title = Some(candidate);
                    }
                }
                block_line.clear();
                in_block = false;
                current.push(' ');
                index += 2;
                continue;
            }
            if ch == '\n' {
                if title.is_none() && !seen_content {
                    let candidate = clean_title(&block_line);
                    if !candidate.is_empty() {
                        title = Some(candidate);
                    }
                }
                block_line.clear();
                lines.push((std::mem::take(&mut current), line_number));
                line_number += 1;
                index += 1;
                continue;
            }
            block_line.push(ch);
            index += 1;
            continue;
        }
        if ch == '/' && next == Some('/') {
            let start = index + 2;
            let mut end = start;
            while end < chars.len() && chars[end] != '\n' {
                end += 1;
            }
            if title.is_none() && !seen_content {
                let comment: String = chars[start..end].iter().collect();
                let candidate = clean_title(&comment);
                if !candidate.is_empty() {
                    title = Some(candidate);
                }
            }
            index = end;
            continue;
        }
        if ch == '/' && next == Some('*') {
            in_block = true;
            block_start = line_number;
            block_line.clear();
            index += 2;
            continue;
        }
        if ch == '\n' {
            lines.push((std::mem::take(&mut current), line_number));
            line_number += 1;
            index += 1;
            continue;
        }
        if !ch.is_whitespace() {
            seen_content = true;
        }
        current.push(ch);
        index += 1;
    }
    if in_block {
        return Err(invalid(format!(
            "unterminated Spectre block comment starting at line {block_start}"
        )));
    }
    lines.push((current, line_number));
    Ok((lines, title.unwrap_or_default()))
}

/// Join physical lines ending in a backslash into logical lines; each keeps
/// its first physical line number.
fn logical_lines(physical: Vec<(String, usize)>) -> Result<Vec<(String, usize)>, NetlistError> {
    let mut logical: Vec<(String, usize)> = Vec::new();
    let mut index = 0usize;
    while index < physical.len() {
        let (mut text, start_line) = physical[index].clone();
        index += 1;
        loop {
            let trimmed_len = text.trim_end().len();
            if trimmed_len == 0 || !text[..trimmed_len].ends_with('\\') {
                break;
            }
            text.truncate(trimmed_len - 1);
            let Some((next, _)) = physical.get(index) else {
                return Err(invalid(format!(
                    "Spectre line continuation at line {start_line} has no following line"
                )));
            };
            text.push(' ');
            text.push_str(next);
            index += 1;
        }
        logical.push((text, start_line));
    }
    Ok(logical)
}
