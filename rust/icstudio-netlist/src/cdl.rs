//! Bounded CDL subset reader/writer lowering to the structural [`Netlist`] IR.
//!
//! Accepted grammar (directives are case-insensitive, names keep their case):
//!
//! ```text
//! *.GLOBAL <net>...                      (top level only, repeatable)
//! *.SUBCKT <name> <port>...
//! *.PARAM <key>=<value>...               (inside a subckt; circuit parameters)
//! <device>                               (SPICE-like, see below)
//! *.ENDS [<name>]                        (name, when present, must match)
//! ```
//!
//! `.SUBCKT` and `.ENDS`, as foundry CDL files write them, are read the same
//! way; the writer emits the `*.` form.
//!
//! `*.PININFO` lines are ignored, and the `/` before a subcircuit name in an
//! `X` line is accepted.
//!
//! Device lines follow SPICE within this IR: `R`/`C`/`V`/`I` take two terminals
//! plus a value, `M` takes four terminals plus a model, and `X` takes two or
//! more terminals plus the subcircuit name. Trailing instance tokens must be
//! strict `key=value` assignments (non-empty name and value). Values remain
//! strings; no electrical semantics are attached.
//!
//! Comments: a line starting `*` (but not the `*.` directives) is a comment,
//! as is a `$`-led line; `$` and `;` also start an inline comment when they
//! appear at the start of a token. A leading `+` continues the previous
//! logical line (SPICE-style continuation); the joined instance keeps the
//! first line's number. The first leading comment line, when present, becomes
//! the netlist title; other comments are discarded.
//!
//! Anything else — unknown directives such as `*.MODEL`,
//! unknown device designators, instances outside a subckt, a mismatched
//! `*.ENDS` name, or a subckt left open at end of input — is rejected with a
//! line-numbered [`NetlistError`]. The first subckt is the top circuit, as in
//! the SPICE parser.

use std::collections::BTreeMap;

use super::{
    Circuit, Instance, Netlist, NetlistBuilder, NetlistError, at_line, device_kind, invalid,
    parse_assignment, validate_name,
};

/// Bounded CDL parser for the subset documented on this module.
pub struct CdlParser;

/// Canonical, deterministic CDL text for a validated netlist.
pub struct CdlWriter;

/// Parse CDL text into the structural IR. Equivalent to [`CdlParser::parse`].
pub fn parse(input: &str) -> Result<Netlist, NetlistError> {
    CdlParser::parse(input)
}

impl CdlParser {
    pub fn parse(input: &str) -> Result<Netlist, NetlistError> {
        let mut builder = NetlistBuilder::new(leading_title(input), "CDL", "*.SUBCKT", "*.ENDS");
        for (text, line_number) in logical_lines(input)? {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut tokens: Vec<&str> = trimmed.split_whitespace().collect();
            let head = tokens[0];
            // Pin directions carry nothing this structural IR holds.
            if head.eq_ignore_ascii_case("*.PININFO") {
                continue;
            }
            // `X... nets / cell` is CDL's subcircuit call; the slash only
            // separates the nets from the cell name.
            if head.starts_with(['X', 'x']) {
                tokens.retain(|token| *token != "/");
            }
            if let Some(directive) = head.strip_prefix("*.") {
                parse_directive(&mut builder, directive, head, &tokens, line_number)?;
            } else if head.eq_ignore_ascii_case(".SUBCKT") || head.eq_ignore_ascii_case(".ENDS") {
                // Foundry CDL writes these two without the `*` pragma.
                parse_directive(&mut builder, &head[1..], head, &tokens, line_number)?;
            } else if head.starts_with('.') {
                return Err(invalid(format!(
                    "unsupported CDL directive '{head}' at line {line_number}"
                )));
            } else {
                let instance = parse_instance(&tokens, line_number)?;
                builder.add_instance(instance, line_number)?;
            }
        }
        builder.finish()
    }
}

impl CdlWriter {
    /// Canonical CDL: title comment (when non-empty), one sorted `*.GLOBAL`
    /// line (when any), then circuits, instances, and parameters in the
    /// sorted order of the IR maps, closed by `*.ENDS <name>`.
    pub fn canonical_text(netlist: &Netlist) -> Result<String, NetlistError> {
        netlist.validate()?;
        let mut output = String::new();
        if !netlist.title().is_empty() {
            output.push_str(&format!("* {}\n", netlist.title()));
        }
        if !netlist.globals().is_empty() {
            output.push_str("*.GLOBAL");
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
    output.push_str(&format!("*.SUBCKT {}", circuit.name()));
    for port in circuit.ports() {
        output.push(' ');
        output.push_str(port);
    }
    output.push('\n');
    if !circuit.parameters().is_empty() {
        output.push_str("*.PARAM");
        for (key, value) in circuit.parameters() {
            output.push_str(&format!(" {key}={value}"));
        }
        output.push('\n');
    }
    for instance in circuit.instances().values() {
        output.push_str(&instance.name);
        for terminal in &instance.terminals {
            output.push(' ');
            output.push_str(terminal);
        }
        output.push(' ');
        output.push_str(&instance.model_or_value);
        for (key, value) in &instance.parameters {
            output.push_str(&format!(" {key}={value}"));
        }
        output.push('\n');
    }
    output.push_str(&format!("*.ENDS {}\n", circuit.name()));
}

fn parse_directive(
    builder: &mut NetlistBuilder,
    directive: &str,
    head: &str,
    tokens: &[&str],
    line_number: usize,
) -> Result<(), NetlistError> {
    if directive.eq_ignore_ascii_case("SUBCKT") {
        let Some(name) = tokens.get(1).copied() else {
            return Err(invalid(format!(
                "CDL *.SUBCKT requires a name at line {line_number}"
            )));
        };
        let ports: Vec<String> = tokens[2..].iter().map(|s| s.to_string()).collect();
        builder.open_circuit(name, ports, line_number)
    } else if directive.eq_ignore_ascii_case("ENDS") {
        if tokens.len() > 2 {
            return Err(invalid(format!(
                "CDL *.ENDS has unexpected token '{}' at line {line_number}",
                tokens[2]
            )));
        }
        builder.close_circuit(tokens.get(1).copied(), line_number)
    } else if directive.eq_ignore_ascii_case("GLOBAL") {
        if builder.is_active() {
            return Err(invalid(format!(
                "CDL *.GLOBAL inside subckt at line {line_number}"
            )));
        }
        if tokens.len() < 2 {
            return Err(invalid(format!(
                "CDL *.GLOBAL requires at least one net at line {line_number}"
            )));
        }
        for net in &tokens[1..] {
            builder.add_global(net, line_number)?;
        }
        Ok(())
    } else if directive.eq_ignore_ascii_case("PARAM") {
        if tokens.len() < 2 {
            return Err(invalid(format!(
                "CDL *.PARAM requires at least one assignment at line {line_number}"
            )));
        }
        for token in &tokens[1..] {
            let (key, value) = parse_assignment(token, "CDL", line_number)?;
            builder.add_parameter(&key, &value, line_number)?;
        }
        Ok(())
    } else {
        Err(invalid(format!(
            "unsupported CDL directive '{head}' at line {line_number}"
        )))
    }
}

fn parse_instance(tokens: &[&str], line_number: usize) -> Result<Instance, NetlistError> {
    let name = tokens[0];
    validate_name("instance", name).map_err(|e| at_line(e, line_number))?;
    let (kind, expected) = device_kind(name, "CDL", line_number)?;
    let (terminals, model_index): (Vec<String>, usize) = match expected {
        Some(count) => {
            if tokens.len() < count + 2 {
                return Err(invalid(format!(
                    "instance '{name}' is incomplete at line {line_number}"
                )));
            }
            (
                tokens[1..count + 1].iter().map(|s| s.to_string()).collect(),
                count + 1,
            )
        }
        None => {
            // Subcircuit instance: the model is the last token, or the token
            // just before the first `key=value` parameter token.
            let first_parameter = tokens
                .iter()
                .enumerate()
                .skip(1)
                .find(|(_, token)| token.contains('='))
                .map(|(index, _)| index);
            let model_index = first_parameter.map_or(tokens.len() - 1, |index| index - 1);
            if tokens.len() < 4 || model_index < 3 || tokens[model_index].contains('=') {
                return Err(invalid(format!(
                    "subcircuit instance '{name}' is incomplete at line {line_number}"
                )));
            }
            (
                tokens[1..model_index]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                model_index,
            )
        }
    };
    let mut parameters = BTreeMap::new();
    for token in &tokens[model_index + 1..] {
        let (key, value) = parse_assignment(token, "CDL", line_number)?;
        parameters.insert(key, value);
    }
    Ok(Instance {
        name: name.to_string(),
        kind,
        terminals,
        model_or_value: tokens[model_index].to_string(),
        parameters,
        source_line: line_number,
    })
}

/// Text of the first leading comment line (before any directive or device),
/// with tabs replaced by spaces. Empty when there is none.
fn leading_title(input: &str) -> String {
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("*.") {
            break;
        }
        let Some(rest) = line.strip_prefix('*').or_else(|| line.strip_prefix('$')) else {
            break;
        };
        let rest = rest.trim().trim_start_matches('$').trim();
        if rest.is_empty() {
            continue;
        }
        return rest.replace('\t', " ");
    }
    String::new()
}

fn strip_inline_comment(line: &str) -> &str {
    let mut previous: Option<char> = None;
    for (index, ch) in line.char_indices() {
        if (ch == '$' || ch == ';') && previous.is_none_or(char::is_whitespace) {
            return &line[..index];
        }
        previous = Some(ch);
    }
    line
}

/// Physical lines with comments removed and `+` continuations joined;
/// each logical line keeps its first physical line number.
fn logical_lines(input: &str) -> Result<Vec<(String, usize)>, NetlistError> {
    let mut logical: Vec<(String, usize)> = Vec::new();
    for (index, raw) in input.lines().enumerate() {
        let line_number = index + 1;
        let trimmed = raw.trim();
        if trimmed.starts_with('*') && !trimmed.starts_with("*.") {
            continue;
        }
        let stripped = strip_inline_comment(trimmed).trim();
        if stripped.is_empty() {
            continue;
        }
        if let Some(rest) = stripped.strip_prefix('+') {
            let Some((previous, _)) = logical.last_mut() else {
                return Err(invalid(format!(
                    "CDL continuation at line {line_number} without a previous line"
                )));
            };
            previous.push(' ');
            previous.push_str(rest.trim_start());
            continue;
        }
        logical.push((stripped.to_string(), line_number));
    }
    Ok(logical)
}
