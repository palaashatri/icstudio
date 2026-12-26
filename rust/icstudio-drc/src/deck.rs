//! Text rule-deck compiler.
//!
//! Directives are tab-separated; every error names the 1-based line:
//!
//! - `ICSTUDIO_DRC<TAB>1` header (exactly once, first non-blank line)
//! - `layer<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `rule<TAB>NAME<TAB>min_width<TAB>LAYER<TAB>DBU`
//! - `rule<TAB>NAME<TAB>min_spacing<TAB>LAYER_A<TAB>LAYER_B<TAB>DBU`
//! - `rule<TAB>NAME<TAB>enclosure<TAB>ENCLOSING<TAB>ENCLOSED<TAB>DBU`
//! - `rule<TAB>NAME<TAB>spacing_table<TAB>LAYER_A<TAB>LAYER_B<TAB>RUN_DBU<TAB>WIDTH_DBU<TAB>SPACING_DBU`
//!   (one rule per spacing-table cell; see [`Rule::params`])
//! - `rule<TAB>NAME<TAB>min_area<TAB>LAYER<TAB>DBU2`
//! - `rule<TAB>NAME<TAB>empty<TAB>LAYER` (any geometry on the layer violates)
//! - `derive<TAB>NAME<TAB>and|or|not|xor<TAB>LAYER_A<TAB>LAYER_B`
//! - `derive<TAB>NAME<TAB>size<TAB>LAYER<TAB>DBU` (positive grows, negative
//!   shrinks, square corners)
//!
//! A derived layer can be used wherever a drawn layer can, including by later
//! `derive` directives. Its inputs must be orthogonal geometry.
//!
//! Blank lines are ignored. Layer and rule names must be unique, every layer
//! reference must name a declared layer, and DBU values are non-negative.

use std::collections::BTreeMap;

use crate::DrcError;

/// Deck header keyword.
pub const HEADER: &str = "ICSTUDIO_DRC";
/// Supported deck version.
pub const VERSION: u32 = 1;

/// One named layer/datatype pair.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LayerSpec {
    pub name: String,
    pub layer: u16,
    pub datatype: u16,
}

/// The geometric check a rule performs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    MinWidth,
    MinSpacing,
    Enclosure,
    SpacingTable,
    MinArea,
    Empty,
}

impl RuleKind {
    /// Canonical deck/report spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            RuleKind::MinWidth => "min_width",
            RuleKind::MinSpacing => "min_spacing",
            RuleKind::Enclosure => "enclosure",
            RuleKind::SpacingTable => "spacing_table",
            RuleKind::MinArea => "min_area",
            RuleKind::Empty => "empty",
        }
    }
}

/// One compiled rule.
///
/// `layers` holds the referenced layers in deck order: one for `min_width`
/// and `min_area`, two for `min_spacing` and `spacing_table` (A, B) and
/// `enclosure` (enclosing, enclosed).
///
/// `value` is the rule's single threshold in DBU (DBU² for `min_area`): the
/// width, spacing, enclosure margin, or one spacing-table cell's required
/// spacing. `params` carries the extra threshold pair of a `spacing_table`
/// cell — `[run_length_dbu, width_dbu]` — and is `[0, 0]` for every other
/// kind, so those kinds keep their pre-existing semantics unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub name: String,
    pub kind: RuleKind,
    pub layers: Vec<LayerSpec>,
    pub value: i64,
    pub params: [i64; 2],
}

/// Operation producing a derived layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeriveOp {
    And,
    Or,
    Not,
    Xor,
    /// Square sizing by a signed DBU amount.
    Size(i64),
}

/// One `derive` directive, in source order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Derivation {
    /// Synthetic layer the result lives on: layer 65535, one datatype each.
    pub layer: LayerSpec,
    pub op: DeriveOp,
    pub inputs: Vec<LayerSpec>,
}

/// Layer number reserved for derived layers.
pub const DERIVED_LAYER: u16 = u16::MAX;

/// Compiled deck: named layers plus rules in source order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuleDeck {
    pub layers: BTreeMap<String, LayerSpec>,
    pub rules: Vec<Rule>,
    pub derived: Vec<Derivation>,
}

impl RuleDeck {
    /// Compiles a tab-separated deck, validating the header, field counts,
    /// name uniqueness, layer references, and non-negative DBU values.
    pub fn compile(text: &str) -> Result<Self, DrcError> {
        let mut deck = RuleDeck::default();
        let mut header_seen = false;
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if !header_seen {
                if fields[0] != HEADER {
                    return Err(DrcError::line(
                        line_number,
                        format!("missing {HEADER} header"),
                    ));
                }
                if fields.len() != 2 {
                    return Err(DrcError::line(
                        line_number,
                        format!("{HEADER} header must have 2 fields, found {}", fields.len()),
                    ));
                }
                let version: u32 = fields[1].parse().map_err(|_| {
                    DrcError::line(
                        line_number,
                        format!("invalid deck version '{}'; expected {VERSION}", fields[1]),
                    )
                })?;
                if version != VERSION {
                    return Err(DrcError::line(
                        line_number,
                        format!("unsupported deck version {version}; expected {VERSION}"),
                    ));
                }
                header_seen = true;
                continue;
            }
            match fields[0] {
                "layer" => deck.compile_layer(&fields, line_number)?,
                "rule" => deck.compile_rule(&fields, line_number)?,
                "derive" => deck.compile_derive(&fields, line_number)?,
                other => {
                    return Err(DrcError::line(
                        line_number,
                        format!(
                            "unknown directive '{other}'; expected 'layer', 'derive' or 'rule'"
                        ),
                    ));
                }
            }
        }
        if !header_seen {
            return Err(DrcError::line(1, format!("missing {HEADER} header")));
        }
        // A rule on a drawn layer with this number would see derived shapes.
        if !deck.derived.is_empty()
            && let Some(alias) = deck.layers.values().find(|layer| {
                layer.layer == DERIVED_LAYER
                    && !deck.derived.iter().any(|d| d.layer.name == layer.name)
            })
        {
            return Err(DrcError(format!(
                "layer '{}' uses number {DERIVED_LAYER}, which is reserved for derived layers",
                alias.name
            )));
        }
        Ok(deck)
    }

    fn compile_layer(&mut self, fields: &[&str], line: usize) -> Result<(), DrcError> {
        if fields.len() != 4 {
            return Err(DrcError::line(
                line,
                format!("layer directive must have 4 fields, found {}", fields.len()),
            ));
        }
        let name = fields[1];
        validate_name(name, "layer", line)?;
        if self.layers.contains_key(name) {
            return Err(DrcError::line(
                line,
                format!("duplicate layer name '{name}'"),
            ));
        }
        let layer = parse_u16(fields[2], "layer number", line)?;
        let datatype = parse_u16(fields[3], "datatype", line)?;
        self.layers.insert(
            name.to_string(),
            LayerSpec {
                name: name.to_string(),
                layer,
                datatype,
            },
        );
        Ok(())
    }

    fn compile_derive(&mut self, fields: &[&str], line: usize) -> Result<(), DrcError> {
        if fields.len() != 5 {
            return Err(DrcError::line(
                line,
                format!(
                    "derive directive must have 5 fields, found {}",
                    fields.len()
                ),
            ));
        }
        let name = fields[1];
        validate_name(name, "layer", line)?;
        if self.layers.contains_key(name) {
            return Err(DrcError::line(
                line,
                format!("duplicate layer name '{name}'"),
            ));
        }
        let first = self.reference(fields[3], line)?;
        let (op, inputs) = match fields[2] {
            "size" => {
                let by: i64 = fields[4].parse().map_err(|_| {
                    DrcError::line(line, format!("invalid DBU value '{}'", fields[4]))
                })?;
                (DeriveOp::Size(by), vec![first])
            }
            other => {
                let op = match other {
                    "and" => DeriveOp::And,
                    "or" => DeriveOp::Or,
                    "not" => DeriveOp::Not,
                    "xor" => DeriveOp::Xor,
                    _ => {
                        return Err(DrcError::line(
                            line,
                            format!(
                                "unknown derive operation '{other}'; expected and, or, not, \
                                 xor, or size"
                            ),
                        ));
                    }
                };
                (op, vec![first, self.reference(fields[4], line)?])
            }
        };
        let datatype = u16::try_from(self.derived.len())
            .map_err(|_| DrcError::line(line, "too many derived layers"))?;
        let layer = LayerSpec {
            name: name.to_string(),
            layer: DERIVED_LAYER,
            datatype,
        };
        self.layers.insert(name.to_string(), layer.clone());
        self.derived.push(Derivation { layer, op, inputs });
        Ok(())
    }

    fn compile_rule(&mut self, fields: &[&str], line: usize) -> Result<(), DrcError> {
        if fields.len() < 3 {
            return Err(DrcError::line(
                line,
                "rule directive needs a name and a kind",
            ));
        }
        let name = fields[1];
        validate_name(name, "rule", line)?;
        if self.rules.iter().any(|rule| rule.name == name) {
            return Err(DrcError::line(
                line,
                format!("duplicate rule name '{name}'"),
            ));
        }
        let kind = match fields[2] {
            "min_width" => RuleKind::MinWidth,
            "min_spacing" => RuleKind::MinSpacing,
            "enclosure" => RuleKind::Enclosure,
            "spacing_table" => RuleKind::SpacingTable,
            "min_area" => RuleKind::MinArea,
            "empty" => RuleKind::Empty,
            other => {
                return Err(DrcError::line(
                    line,
                    format!(
                        "unknown rule kind '{other}'; expected min_width, min_spacing, \
                         enclosure, spacing_table, min_area, or empty"
                    ),
                ));
            }
        };
        let expected = match kind {
            RuleKind::Empty => 4,
            RuleKind::MinWidth | RuleKind::MinArea => 5,
            RuleKind::MinSpacing | RuleKind::Enclosure => 6,
            RuleKind::SpacingTable => 8,
        };
        if fields.len() != expected {
            return Err(DrcError::line(
                line,
                format!(
                    "{} rule must have {expected} fields, found {}",
                    kind.as_str(),
                    fields.len()
                ),
            ));
        }
        let layers = match kind {
            RuleKind::MinWidth | RuleKind::MinArea | RuleKind::Empty => {
                vec![self.reference(fields[3], line)?]
            }
            RuleKind::MinSpacing | RuleKind::Enclosure | RuleKind::SpacingTable => {
                vec![
                    self.reference(fields[3], line)?,
                    self.reference(fields[4], line)?,
                ]
            }
        };
        let value = match kind {
            RuleKind::Empty => 0,
            _ => parse_dbu(fields[expected - 1], line)?,
        };
        let params = match kind {
            RuleKind::SpacingTable => [parse_dbu(fields[5], line)?, parse_dbu(fields[6], line)?],
            _ => [0, 0],
        };
        self.rules.push(Rule {
            name: name.to_string(),
            kind,
            layers,
            value,
            params,
        });
        Ok(())
    }

    fn reference(&self, name: &str, line: usize) -> Result<LayerSpec, DrcError> {
        self.layers
            .get(name)
            .cloned()
            .ok_or_else(|| DrcError::line(line, format!("unknown layer '{name}'")))
    }
}

fn validate_name(name: &str, kind: &str, line: usize) -> Result<(), DrcError> {
    if name.is_empty() {
        return Err(DrcError::line(
            line,
            format!("{kind} name must not be empty"),
        ));
    }
    if !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(DrcError::line(
            line,
            format!("{kind} name '{name}' must be printable ASCII without whitespace"),
        ));
    }
    Ok(())
}

fn parse_u16(text: &str, field: &str, line: usize) -> Result<u16, DrcError> {
    text.parse().map_err(|_| {
        DrcError::line(
            line,
            format!("invalid {field} '{text}'; expected 0..=65535"),
        )
    })
}

fn parse_dbu(text: &str, line: usize) -> Result<i64, DrcError> {
    let value: i64 = text
        .parse()
        .map_err(|_| DrcError::line(line, format!("invalid DBU value '{text}'")))?;
    if value < 0 {
        return Err(DrcError::line(
            line,
            format!("DBU value must be non-negative, found {value}"),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER_LINE: &str = "ICSTUDIO_DRC\t1";

    #[test]
    fn compiles_layers_and_rules_in_source_order() {
        let text = format!(
            "{HEADER_LINE}\nlayer\tM1\t1\t0\nlayer\tM2\t2\t5\n\
rule\tWIDTH\tmin_width\tM1\t10\nrule\tSPACE\tmin_spacing\tM1\tM2\t20\n\
rule\tENC\tenclosure\tM2\tM1\t5\n"
        );
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers.len(), 2);
        assert_eq!(deck.layers["M2"].layer, 2);
        assert_eq!(deck.rules.len(), 3);
        assert_eq!(deck.rules[0].kind, RuleKind::MinWidth);
        assert_eq!(deck.rules[0].layers.len(), 1);
        assert_eq!(deck.rules[1].layers.len(), 2);
        assert_eq!(deck.rules[2].value, 5);
    }

    #[test]
    fn compiles_spacing_table_and_min_area_rules() {
        let text = format!(
            "{HEADER_LINE}\nlayer\tM1\t1\t0\n\
             rule\tT\tspacing_table\tM1\tM1\t2500\t3000\t280\n\
             rule\tA\tmin_area\tM1\t14400\n"
        );
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.rules.len(), 2);
        let table = &deck.rules[0];
        assert_eq!(table.kind, RuleKind::SpacingTable);
        assert_eq!(table.kind.as_str(), "spacing_table");
        assert_eq!(table.layers.len(), 2);
        assert_eq!(table.params, [2500, 3000]);
        assert_eq!(table.value, 280);
        let area = &deck.rules[1];
        assert_eq!(area.kind, RuleKind::MinArea);
        assert_eq!(area.kind.as_str(), "min_area");
        assert_eq!(area.layers.len(), 1);
        assert_eq!(area.params, [0, 0]);
        assert_eq!(area.value, 14400);
        // Pre-existing kinds keep params [0, 0].
        let legacy = RuleDeck::compile(&format!(
            "{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n"
        ))
        .unwrap();
        assert_eq!(legacy.rules[0].params, [0, 0]);
        // A spacing_table cell with a missing field is a field-count error.
        let short =
            format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tT\tspacing_table\tM1\tM1\t0\t0\n");
        let error = RuleDeck::compile(&short).unwrap_err();
        assert_eq!(
            error.0,
            "line 3: spacing_table rule must have 8 fields, found 7"
        );
    }

    #[test]
    fn blank_lines_are_ignored() {
        let text = format!("\n{HEADER_LINE}\n\nlayer\tM1\t1\t0\n\n");
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers.len(), 1);
    }

    #[test]
    fn header_errors_name_the_line() {
        let error = RuleDeck::compile("").unwrap_err();
        assert_eq!(error.0, "line 1: missing ICSTUDIO_DRC header");
        let error = RuleDeck::compile("layer\tM1\t1\t0\n").unwrap_err();
        assert_eq!(error.0, "line 1: missing ICSTUDIO_DRC header");
        let error = RuleDeck::compile("ICSTUDIO_DRC\t2\n").unwrap_err();
        assert_eq!(error.0, "line 1: unsupported deck version 2; expected 1");
        let error = RuleDeck::compile("ICSTUDIO_DRC\n").unwrap_err();
        assert_eq!(
            error.0,
            "line 1: ICSTUDIO_DRC header must have 2 fields, found 1"
        );

        let text = format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tR\tmin_width\tM1\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(
            error.0,
            "line 3: min_width rule must have 5 fields, found 4"
        );
    }

    #[test]
    fn unknown_layer_references_are_rejected() {
        let text = format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tR\tmin_width\tM9\t10\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(error.0, "line 3: unknown layer 'M9'");
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let text = format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nlayer\tM1\t2\t0\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(error.0, "line 3: duplicate layer name 'M1'");

        let text = format!(
            "{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tR\tmin_width\tM1\t10\nrule\tR\tmin_width\tM1\t20\n"
        );
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(error.0, "line 4: duplicate rule name 'R'");
    }

    #[test]
    fn negative_values_are_rejected() {
        let text = format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tR\tmin_width\tM1\t-5\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(error.0, "line 3: DBU value must be non-negative, found -5");
    }

    #[test]
    fn malformed_numbers_are_rejected() {
        let text = format!("{HEADER_LINE}\nlayer\tM1\tx\t0\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(
            error.0,
            "line 2: invalid layer number 'x'; expected 0..=65535"
        );

        let text = format!("{HEADER_LINE}\nlayer\tM1\t1\t0\nrule\tR\tmin_width\tM1\tnope\n");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert_eq!(error.0, "line 3: invalid DBU value 'nope'");
    }
}
