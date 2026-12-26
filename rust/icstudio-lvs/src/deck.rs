//! Text LVS extraction-deck compiler.
//!
//! Directives are tab-separated; every error names the 1-based line:
//!
//! - `ICSTUDIO_LVS<TAB>1` header (exactly once, first non-blank line)
//! - `conductor<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (wires/plates)
//! - `contact<TAB>NAME<TAB>LAYER<TAB>DATATYPE[<TAB>JOINS]` (connects the
//!   shapes it touches; `JOINS`, a comma-separated list of earlier binding
//!   names, limits it to those layers. Without the list it joins every layer,
//!   including wires that merely pass over it)
//! - `gate<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `diff<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `pdiffusion<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (p-type diode material)
//! - `ndiffusion<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (n-type diode material)
//! - `label<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (a shape on this layer names a net)
//! - `resistor<TAB>NAME<TAB>LAYER<TAB>DATATYPE<TAB>SHEET_OHMS`
//! - `capacitor<TAB>NAME<TAB>LAYER<TAB>DATATYPE<TAB>FF_PER_UM2`
//! - `nwell<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (a MOSFET channel inside it is
//!   PMOS, outside it NMOS; without this line polarity is not checked)
//! - `text<TAB>CONDUCTOR<TAB>LAYER<TAB>TEXTTYPE` (a top-cell GDSII text
//!   label on this layer names the CONDUCTOR net under it)
//! - `model<TAB>NAME<TAB>nmos|pmos` (the type of a netlist model; models
//!   named `nmos` or `pmos` need no line)
//!
//! Blank lines are ignored. Names must be unique across all directives, and a
//! layer/datatype pair may be bound to only one directive: a flattened shape is
//! exactly one of conductor, contact, gate, diff, pdiffusion, ndiffusion,
//! label, resistor, capacitor, or nwell. The two diffusion directives are optional
//! and additive: a deck without them compiles and extracts exactly as before
//! (no diode devices), and a layer bound to one of them is diode material
//! only, never MOSFET `diff`.
//!
//! `SHEET_OHMS` is ohms per square and `FF_PER_UM2` femtofarads per square
//! micrometre; both must be finite and non-negative.

use std::collections::BTreeMap;

use crate::LvsError;

/// Deck header keyword.
pub const HEADER: &str = "ICSTUDIO_LVS";
/// Supported deck version.
pub const VERSION: u32 = 1;

/// The extraction purpose of one layer/datatype pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Conductor,
    Contact,
    Gate,
    Diff,
    /// P-type diffusion: anode material of a diode junction.
    PDiffusion,
    /// N-type diffusion: cathode material of a diode junction.
    NDiffusion,
    Label,
    /// Resistor body: two-terminal device with sheet resistance.
    Resistor,
    /// Capacitor marker: two-terminal device with areal capacitance.
    Capacitor,
    /// N-well: a MOSFET channel inside it is PMOS, outside it NMOS.
    Nwell,
}

/// Transistor type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Polarity {
    Nmos,
    Pmos,
}

impl Polarity {
    /// Canonical spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Polarity::Nmos => "nmos",
            Polarity::Pmos => "pmos",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.to_ascii_lowercase().as_str() {
            "nmos" => Some(Polarity::Nmos),
            "pmos" => Some(Polarity::Pmos),
            _ => None,
        }
    }
}

impl Role {
    /// Canonical deck spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Conductor => "conductor",
            Role::Contact => "contact",
            Role::Gate => "gate",
            Role::Diff => "diff",
            Role::PDiffusion => "pdiffusion",
            Role::NDiffusion => "ndiffusion",
            Role::Label => "label",
            Role::Resistor => "resistor",
            Role::Capacitor => "capacitor",
            Role::Nwell => "nwell",
        }
    }
}

/// Fixed mask-name-to-role table for [`lvs_deck_text_from_calma`].
///
/// Only these Magic `cifintech` mask names are bound by the skeleton
/// generator; every other mask is ignored. `RDL` is present in the
/// sky130A table at `74/20` (verified against the real file, which
/// also redefines `RDL` at `10/0` under a second style section; the
/// generator's first-occurrence-wins rule keeps `74/20`).
const CALMA_ROLE_TABLE: &[(&str, Role)] = &[
    ("LI", Role::Conductor),
    ("MET1", Role::Conductor),
    ("MET2", Role::Conductor),
    ("MET3", Role::Conductor),
    ("MET4", Role::Conductor),
    ("MET5", Role::Conductor),
    ("RDL", Role::Conductor),
    ("CONT", Role::Contact),
    ("MCON", Role::Contact),
    ("VIA1", Role::Contact),
    ("VIA2", Role::Contact),
    ("VIA3", Role::Contact),
    ("VIA4", Role::Contact),
    ("POLY", Role::Gate),
    ("DIFF", Role::Diff),
];

/// Generates a partial ("skeleton") LVS deck from Magic `cifintech`
/// text by reading only its `calma` lines.
///
/// # Input grammar (verified against the real sky130A file)
///
/// A calma line is exactly four whitespace-separated tokens,
/// `calma NAME LAYER DATATYPE` (for example `calma DIFF 65 20`,
/// `calma CONT 66 44`, `calma LI 67 20`, `calma MET1 68 20`,
/// `calma RDL 74 20`; leading whitespace and runs of spaces/tabs are
/// allowed). Only lines whose first token is exactly `calma` are
/// considered; every other line (comments, `layer`/`and` derivations,
/// styles, `scalefactor`, ...) is ignored verbatim. A calma line with
/// the wrong token count or a non-integer / out-of-range layer or
/// datatype is a named refusal carrying its 1-based line number,
/// whether or not its mask is a known one.
///
/// # Fixed role table and emission
///
/// Masks are bound by the fixed table in this module:
/// `conductor` = {LI, MET1, MET2, MET3, MET4, MET5, RDL},
/// `contact` = {CONT, MCON, VIA1, VIA2, VIA3, VIA4},
/// `gate` = {POLY}, `diff` = {DIFF}. A binding is emitted for each
/// known mask present in the input, in first-occurrence input order,
/// after the `ICSTUDIO_LVS\t1` header; a missing known mask is simply
/// omitted, and unknown masks are ignored but absent from the deck.
///
/// Duplicate handling is first-occurrence-wins, which is what makes
/// the real sky130A file usable: that file defines `RDL` twice
/// (`74/20`, then `10/0` under a second `style rdlimport` section),
/// so later calma lines for an already-seen mask name are ignored,
/// and the first binding wins. Two different mask names on the same
/// `(layer, datatype)` pair with the same role likewise dedupe to the
/// first binding. The same pair bound to two different roles is a
/// named refusal (line number, pair, and both masks/roles). If no
/// known mask is present at all, the result is a named refusal
/// rather than a header-only deck: an empty skeleton binds nothing
/// and would extract nothing.
///
/// # Recusals (partial by construction)
///
/// This is a skeleton, never complete signoff. Only calma lines are
/// evaluated; derived-type expressions in the cifintech file (`and`,
/// `layer ...` derivations building ndiff/pdiff/taps and the like)
/// are NOT evaluated, so derived types (n-diffusion, p-diffusion,
/// taps) are unsupported here and no `pdiffusion`/`ndiffusion`/
/// `label`/`resistor`/`capacitor` binding is ever emitted. Device
/// polarity, `bulk` connections, tap/well diodes, and SPICE model
/// names are therefore unchecked by a deck generated this way (the
/// extractor recognises a MOSFET from one gate over one `diff`
/// shape; polarity and bulk are not extracted -- see the crate-level
/// extraction conventions). W/L comparison keeps the extractor's
/// existing axis convention (`L = min(extent_x, extent_y)`,
/// `W = max(...)` for a rectangular channel) and is not adjusted by
/// this generator. The returned text compiles under the same deck
/// grammar as a hand-written deck, so run ids derived from the text
/// are identical for a generated deck and a hand deck with the same
/// text.
pub fn lvs_deck_text_from_calma(cifin_text: &str) -> Result<String, LvsError> {
    // (role, name, layer, datatype) for each emitted binding, in
    // first-occurrence input order.
    let mut bindings: Vec<(Role, &str, u16, u16)> = Vec::new();
    // Known mask names already considered, for first-occurrence-wins.
    let mut seen_masks: Vec<&str> = Vec::new();
    for (index, line) in cifin_text.lines().enumerate() {
        let line_number = index + 1;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.first() != Some(&"calma") {
            continue;
        }
        if tokens.len() != 4 {
            return Err(LvsError::line(
                line_number,
                format!(
                    "malformed calma line: expected 'calma NAME LAYER DATATYPE' (4 fields), found {}",
                    tokens.len()
                ),
            ));
        }
        let name = tokens[1];
        let layer = parse_u16(tokens[2], "calma layer number", line_number)?;
        let datatype = parse_u16(tokens[3], "calma datatype", line_number)?;
        let Some(role) = CALMA_ROLE_TABLE
            .iter()
            .find(|(mask, _)| *mask == name)
            .map(|(_, role)| *role)
        else {
            // Unknown mask: ignored, and absent from the deck.
            continue;
        };
        if seen_masks.contains(&name) {
            // First occurrence wins (the real file redefines RDL).
            continue;
        }
        seen_masks.push(name);
        if let Some(existing) = bindings.iter().find(|(_, _, bound_layer, bound_datatype)| {
            *bound_layer == layer && *bound_datatype == datatype
        }) {
            if existing.0 != role {
                return Err(LvsError::line(
                    line_number,
                    format!(
                        "calma mask '{name}' ({}) conflicts on layer/datatype {layer}/{datatype} with mask '{}' ({}) already bound there",
                        role.as_str(),
                        existing.1,
                        existing.0.as_str()
                    ),
                ));
            }
            // Same pair, same role: dedupe to the first binding.
            continue;
        }
        bindings.push((role, name, layer, datatype));
    }
    if bindings.is_empty() {
        return Err(LvsError(
            "generated LVS deck would contain no bindings: no known calma masks \
             (LI, MET1, MET2, MET3, MET4, MET5, RDL, CONT, MCON, VIA1, VIA2, VIA3, VIA4, POLY, DIFF) \
             found in cifintech input"
                .to_string(),
        ));
    }
    let mut out = format!("{HEADER}\t{VERSION}\n");
    for (role, name, layer, datatype) in bindings {
        out.push_str(&format!("{}\t{name}\t{layer}\t{datatype}\n", role.as_str()));
    }
    Ok(out)
}

/// One named layer/datatype binding.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerSpec {
    pub role: Role,
    pub name: String,
    pub layer: u16,
    pub datatype: u16,
    /// Electrical density of the binding: sheet resistance in ohms per
    /// square for [`Role::Resistor`], areal capacitance in femtofarads per
    /// square micrometre for [`Role::Capacitor`], `None` for other roles.
    pub density: Option<f64>,
}

/// GDSII text labels on one layer/texttype name nets of one conductor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextBinding {
    /// Index of the conductor binding in [`RuleDeck::layers`].
    pub conductor: usize,
    pub layer: u16,
    pub texttype: u16,
}

/// Compiled extraction deck: bindings in source order plus a geometry index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuleDeck {
    models: BTreeMap<String, Polarity>,
    texts: Vec<TextBinding>,
    joins: BTreeMap<usize, Vec<usize>>,
    layers: Vec<LayerSpec>,
    index: BTreeMap<(u16, u16), usize>,
}

impl RuleDeck {
    /// Compiles a tab-separated deck, validating the header, field counts,
    /// name uniqueness, layer/datatype uniqueness, and numeric ranges.
    pub fn compile(text: &str) -> Result<Self, LvsError> {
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
                    return Err(LvsError::line(
                        line_number,
                        format!("missing {HEADER} header"),
                    ));
                }
                if fields.len() != 2 {
                    return Err(LvsError::line(
                        line_number,
                        format!("{HEADER} header must have 2 fields, found {}", fields.len()),
                    ));
                }
                let version: u32 = fields[1].parse().map_err(|_| {
                    LvsError::line(
                        line_number,
                        format!("invalid deck version '{}'; expected {VERSION}", fields[1]),
                    )
                })?;
                if version != VERSION {
                    return Err(LvsError::line(
                        line_number,
                        format!("unsupported deck version {version}; expected {VERSION}"),
                    ));
                }
                header_seen = true;
                continue;
            }
            if fields[0] == HEADER {
                return Err(LvsError::line(
                    line_number,
                    format!("duplicate {HEADER} header"),
                ));
            }
            let role = match fields[0] {
                "conductor" => Role::Conductor,
                "contact" => Role::Contact,
                "gate" => Role::Gate,
                "diff" => Role::Diff,
                "pdiffusion" => Role::PDiffusion,
                "ndiffusion" => Role::NDiffusion,
                "label" => Role::Label,
                "resistor" => Role::Resistor,
                "capacitor" => Role::Capacitor,
                "nwell" => Role::Nwell,
                "text" => {
                    deck.compile_text(&fields, line_number)?;
                    continue;
                }
                "model" => {
                    deck.compile_model(&fields, line_number)?;
                    continue;
                }
                other => {
                    return Err(LvsError::line(
                        line_number,
                        format!(
                            "unknown directive '{other}'; expected conductor, contact, gate, diff, pdiffusion, ndiffusion, label, resistor, capacitor, nwell, text, or model"
                        ),
                    ));
                }
            };
            deck.compile_binding(role, &fields, line_number)?;
        }
        if !header_seen {
            return Err(LvsError::line(1, format!("missing {HEADER} header")));
        }
        Ok(deck)
    }

    fn compile_text(&mut self, fields: &[&str], line: usize) -> Result<(), LvsError> {
        if fields.len() != 4 {
            return Err(LvsError::line(
                line,
                format!("text directive must have 4 fields, found {}", fields.len()),
            ));
        }
        let conductor = self
            .layers
            .iter()
            .position(|spec| spec.name == fields[1] && spec.role == Role::Conductor)
            .ok_or_else(|| {
                LvsError::line(
                    line,
                    format!(
                        "text names '{}', which is not an earlier conductor",
                        fields[1]
                    ),
                )
            })?;
        let layer = parse_u16(fields[2], "layer number", line)?;
        let texttype = parse_u16(fields[3], "texttype", line)?;
        if self
            .texts
            .iter()
            .any(|text| (text.layer, text.texttype) == (layer, texttype))
        {
            return Err(LvsError::line(
                line,
                format!("text layer/texttype {layer}/{texttype} is already bound"),
            ));
        }
        self.texts.push(TextBinding {
            conductor,
            layer,
            texttype,
        });
        Ok(())
    }

    /// Every text-label binding, in source order.
    pub fn texts(&self) -> &[TextBinding] {
        &self.texts
    }

    fn compile_model(&mut self, fields: &[&str], line: usize) -> Result<(), LvsError> {
        if fields.len() != 3 {
            return Err(LvsError::line(
                line,
                format!("model directive must have 3 fields, found {}", fields.len()),
            ));
        }
        validate_name(fields[1], "model", line)?;
        let polarity = Polarity::parse(fields[2]).ok_or_else(|| {
            LvsError::line(
                line,
                format!("model polarity must be nmos or pmos, found '{}'", fields[2]),
            )
        })?;
        // SPICE names are case-insensitive.
        let name = fields[1].to_ascii_lowercase();
        if self.models.insert(name, polarity).is_some() {
            return Err(LvsError::line(
                line,
                format!("duplicate model '{}'", fields[1]),
            ));
        }
        Ok(())
    }

    /// The declared or self-describing (`nmos`/`pmos`) type of a model.
    pub fn polarity(&self, model: &str) -> Option<Polarity> {
        self.models
            .get(&model.to_ascii_lowercase())
            .copied()
            .or_else(|| Polarity::parse(model))
    }

    /// The layer indices a contact's `JOINS` list names.
    fn compile_joins(&self, list: &str, line: usize) -> Result<Vec<usize>, LvsError> {
        list.split(',')
            .map(|name| {
                self.layers
                    .iter()
                    .position(|spec| spec.name == name && spec.role != Role::Contact)
                    .ok_or_else(|| {
                        LvsError::line(
                            line,
                            format!("contact joins '{name}', which is not an earlier layer"),
                        )
                    })
            })
            .collect()
    }

    /// Whether the contact binding `contact` connects the binding `layer`.
    pub fn contact_joins(&self, contact: usize, layer: usize) -> bool {
        self.joins
            .get(&contact)
            .is_none_or(|joins| joins.contains(&layer))
    }

    fn compile_binding(
        &mut self,
        role: Role,
        fields: &[&str],
        line: usize,
    ) -> Result<(), LvsError> {
        let carries_density = matches!(role, Role::Resistor | Role::Capacitor);
        let listed = role == Role::Contact && fields.len() == 5;
        let expected_fields = if carries_density || listed { 5 } else { 4 };
        let joins = if listed {
            Some(self.compile_joins(fields[4], line)?)
        } else {
            None
        };
        if fields.len() != expected_fields {
            return Err(LvsError::line(
                line,
                format!(
                    "{} directive must have {expected_fields} fields, found {}",
                    role.as_str(),
                    fields.len()
                ),
            ));
        }
        let density = if carries_density {
            let field = match role {
                Role::Resistor => "sheet resistance",
                Role::Capacitor => "capacitance",
                _ => unreachable!("only resistor and capacitor bindings carry a density"),
            };
            Some(parse_density(fields[4], field, line)?)
        } else {
            None
        };
        let name = fields[1];
        validate_name(name, role.as_str(), line)?;
        if self.layers.iter().any(|spec| spec.name == name) {
            return Err(LvsError::line(
                line,
                format!("duplicate layer name '{name}'"),
            ));
        }
        let layer = parse_u16(fields[2], "layer number", line)?;
        let datatype = parse_u16(fields[3], "datatype", line)?;
        if let Some(existing) = self.index.get(&(layer, datatype)) {
            let existing = &self.layers[*existing];
            return Err(LvsError::line(
                line,
                format!(
                    "layer/datatype {layer}/{datatype} is already bound to {} '{}'",
                    existing.role.as_str(),
                    existing.name
                ),
            ));
        }
        self.index.insert((layer, datatype), self.layers.len());
        if let Some(joins) = joins {
            self.joins.insert(self.layers.len(), joins);
        }
        self.layers.push(LayerSpec {
            role,
            name: name.to_string(),
            layer,
            datatype,
            density,
        });
        Ok(())
    }

    /// Every binding, in source order.
    pub fn layers(&self) -> &[LayerSpec] {
        &self.layers
    }

    /// The binding of a layer/datatype pair, when the deck declares it.
    pub fn spec(&self, layer: u16, datatype: u16) -> Option<&LayerSpec> {
        self.index
            .get(&(layer, datatype))
            .map(|index| &self.layers[*index])
    }

    /// Index of the binding of a layer/datatype pair.
    pub fn spec_index(&self, layer: u16, datatype: u16) -> Option<usize> {
        self.index.get(&(layer, datatype)).copied()
    }

    /// Indices of every binding with `role`, in source order.
    pub fn indices(&self, role: Role) -> Vec<usize> {
        self.layers
            .iter()
            .enumerate()
            .filter(|(_, spec)| spec.role == role)
            .map(|(index, _)| index)
            .collect()
    }
}

fn validate_name(name: &str, kind: &str, line: usize) -> Result<(), LvsError> {
    if name.is_empty() {
        return Err(LvsError::line(
            line,
            format!("{kind} name must not be empty"),
        ));
    }
    if !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(LvsError::line(
            line,
            format!("{kind} name '{name}' must be printable ASCII without whitespace"),
        ));
    }
    Ok(())
}

fn parse_u16(text: &str, field: &str, line: usize) -> Result<u16, LvsError> {
    text.parse().map_err(|_| {
        LvsError::line(
            line,
            format!("invalid {field} '{text}'; expected 0..=65535"),
        )
    })
}

fn parse_density(text: &str, field: &str, line: usize) -> Result<f64, LvsError> {
    let value: f64 = text.parse().map_err(|_| {
        LvsError::line(line, format!("invalid {field} '{text}'; expected a number"))
    })?;
    if !value.is_finite() {
        return Err(LvsError::line(
            line,
            format!("{field} must be finite, found '{text}'"),
        ));
    }
    if value < 0.0 {
        return Err(LvsError::line(
            line,
            format!("{field} must be non-negative, found '{text}'"),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER_LINE: &str = "ICSTUDIO_LVS\t1";

    #[test]
    fn compiles_every_role_in_source_order() {
        let text = format!(
            "{HEADER_LINE}\nconductor\tM1\t1\t0\ncontact\tVIA1\t2\t0\n\
gate\tPOLY\t3\t0\ndiff\tNDIFF\t4\t0\nlabel\tPIN\t5\t0\n"
        );
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 5);
        assert_eq!(deck.spec(4, 0).unwrap().role, Role::Diff);
        assert_eq!(deck.spec(4, 0).unwrap().name, "NDIFF");
        assert_eq!(deck.indices(Role::Label), [4]);
        assert!(deck.spec(9, 0).is_none());
    }

    #[test]
    fn blank_lines_are_ignored() {
        let text = format!("\n{HEADER_LINE}\n\nconductor\tM1\t1\t0\n\n");
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 1);
    }

    #[test]
    fn header_errors_name_the_line() {
        assert_eq!(
            RuleDeck::compile("").unwrap_err().0,
            "line 1: missing ICSTUDIO_LVS header"
        );
        assert_eq!(
            RuleDeck::compile("conductor\tM1\t1\t0\n").unwrap_err().0,
            "line 1: missing ICSTUDIO_LVS header"
        );
        assert_eq!(
            RuleDeck::compile("ICSTUDIO_LVS\t2\n").unwrap_err().0,
            "line 1: unsupported deck version 2; expected 1"
        );
        assert_eq!(
            RuleDeck::compile("ICSTUDIO_LVS\n").unwrap_err().0,
            "line 1: ICSTUDIO_LVS header must have 2 fields, found 1"
        );
        assert_eq!(
            RuleDeck::compile("ICSTUDIO_LVS\t1\nICSTUDIO_LVS\t1\n")
                .unwrap_err()
                .0,
            "line 2: duplicate ICSTUDIO_LVS header"
        );
    }

    #[test]
    fn malformed_directives_name_the_line() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: conductor directive must have 4 fields, found 3"
        );
        let text = format!("{HEADER_LINE}\nfrobnicate\tM1\t1\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: unknown directive 'frobnicate'; expected conductor, contact, gate, diff, pdiffusion, ndiffusion, label, resistor, capacitor, nwell, text, or model"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\tx\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: invalid layer number 'x'; expected 0..=65535"
        );
    }

    #[test]
    fn duplicate_names_and_layers_are_rejected() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\ngate\tM1\t2\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 3: duplicate layer name 'M1'"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\ncontact\tVIA\t1\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 3: layer/datatype 1/0 is already bound to conductor 'M1'"
        );
    }

    #[test]
    fn empty_names_are_rejected() {
        let text = format!("{HEADER_LINE}\nconductor\t\t1\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: conductor name must not be empty"
        );
    }

    #[test]
    fn resistor_and_capacitor_directives_carry_a_density() {
        let text =
            format!("{HEADER_LINE}\nresistor\tRPOLY\t20\t0\t100\ncapacitor\tCMIM\t21\t0\t1000\n");
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 2);
        let resistor = deck.spec(20, 0).unwrap();
        assert_eq!(resistor.role, Role::Resistor);
        assert_eq!(resistor.name, "RPOLY");
        assert_eq!(resistor.density, Some(100.0));
        let capacitor = deck.spec(21, 0).unwrap();
        assert_eq!(capacitor.role, Role::Capacitor);
        assert_eq!(capacitor.density, Some(1000.0));
        assert_eq!(deck.indices(Role::Resistor), [0]);
        assert_eq!(deck.indices(Role::Capacitor), [1]);
    }

    #[test]
    fn malformed_resistor_and_capacitor_directives_name_the_line() {
        let text = format!("{HEADER_LINE}\nresistor\tRPOLY\t20\t0\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: resistor directive must have 5 fields, found 4"
        );
        let text = format!("{HEADER_LINE}\ncapacitor\tCMIM\t21\t0\tmany\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: invalid capacitance 'many'; expected a number"
        );
        let text = format!("{HEADER_LINE}\nresistor\tRPOLY\t20\t0\t-1\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: sheet resistance must be non-negative, found '-1'"
        );
        let text = format!("{HEADER_LINE}\ncapacitor\tCMIM\t21\t0\tinf\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: capacitance must be finite, found 'inf'"
        );
    }

    #[test]
    fn pdiffusion_and_ndiffusion_directives_compile_without_a_density() {
        let text = format!("{HEADER_LINE}\npdiffusion\tPDIFF\t30\t0\nndiffusion\tNDIFF\t31\t0\n");
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 2);
        let p = deck.spec(30, 0).unwrap();
        assert_eq!(p.role, Role::PDiffusion);
        assert_eq!(p.name, "PDIFF");
        assert_eq!(p.density, None);
        let n = deck.spec(31, 0).unwrap();
        assert_eq!(n.role, Role::NDiffusion);
        assert_eq!(n.name, "NDIFF");
        assert_eq!(n.density, None);
        assert_eq!(deck.indices(Role::PDiffusion), [0]);
        assert_eq!(deck.indices(Role::NDiffusion), [1]);
        // Same 4-field grammar and line-named errors as `diff`.
        let text = format!("{HEADER_LINE}\npdiffusion\tPDIFF\t30\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 2: pdiffusion directive must have 4 fields, found 3"
        );
        // Backward compatible: a deck without the new directives is unchanged.
        let text = format!("{HEADER_LINE}\ndiff\tDIFF\t4\t0\n");
        assert_eq!(RuleDeck::compile(&text).unwrap().layers().len(), 1);
    }

    #[test]
    fn calma_skeleton_exact_text_unknown_ignored_missing_omitted() {
        // Synthetic snippet in the verified sky130A calma shape:
        // comments/other lines ignored by the first-token rule,
        // unknown masks (NWELL, TAP, LVSTEXT) ignored-but-absent,
        // known masks absent from the input (MET2..5, VIA2..4, RDL,
        // MCON) omitted rather than erroring.
        let cifin = "# synthetic cifintech excerpt\n\
            layer ndiff DIFF and NSDM\n\
            calma NWELL 64 20\n\
             calma DIFF\t65\t20\n\
            calma POLY 66 20\n\
            calma CONT 66 44\n\
            calma TAP 65 44\n\
            calma LI   67 20\n\
            calma MET1 68 20\n\
            calma VIA1 68 44\n\
            calma LVSTEXT 83 44\n";
        let text = lvs_deck_text_from_calma(cifin).unwrap();
        assert_eq!(
            text,
            "ICSTUDIO_LVS\t1\n\
             diff\tDIFF\t65\t20\n\
             gate\tPOLY\t66\t20\n\
             contact\tCONT\t66\t44\n\
             conductor\tLI\t67\t20\n\
             conductor\tMET1\t68\t20\n\
             contact\tVIA1\t68\t44\n"
        );
        // The generated text compiles under the ordinary deck grammar.
        let deck = RuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 6);
        assert_eq!(deck.spec(65, 20).unwrap().role, Role::Diff);
        assert_eq!(deck.spec(66, 20).unwrap().role, Role::Gate);
        assert_eq!(deck.spec(64, 20), None);
    }

    #[test]
    fn calma_skeleton_malformed_lines_name_the_line() {
        // Non-integer layer.
        let cifin = "calma DIFF 65 20\ncalma POLY x 20\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 2: invalid calma layer number 'x'; expected 0..=65535"
        );
        // Non-integer datatype.
        let cifin = "calma DIFF 65 nope\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 1: invalid calma datatype 'nope'; expected 0..=65535"
        );
        // Wrong token count (too many and too few), checked even for
        // masks the table does not know.
        let cifin = "# heading\ncalma CONT 66 44 trailing\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 2: malformed calma line: expected 'calma NAME LAYER DATATYPE' (4 fields), found 5"
        );
        let cifin = "calma DIFF 65\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 1: malformed calma line: expected 'calma NAME LAYER DATATYPE' (4 fields), found 3"
        );
        let cifin = "calma UNKNOWNMASK 1\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 1: malformed calma line: expected 'calma NAME LAYER DATATYPE' (4 fields), found 3"
        );
        // Out-of-range layer number.
        let cifin = "calma DIFF 65536 20\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 1: invalid calma layer number '65536'; expected 0..=65535"
        );
    }

    #[test]
    fn calma_skeleton_empty_result_is_a_named_refusal() {
        for cifin in [
            "",
            "# no calma lines at all\nlayer ndiff DIFF and NSDM\n",
            "calma NWELL 64 20\ncalma TAP 65 44\ncalma LVSTEXT 83 44\n",
        ] {
            let error = lvs_deck_text_from_calma(cifin).unwrap_err().0;
            assert!(
                error.contains("no bindings") && error.contains("no known calma masks"),
                "{error} for input {cifin:?}"
            );
        }
    }

    #[test]
    fn calma_skeleton_duplicate_pair_conflict_and_same_role_dedupe() {
        // Same pair, different roles (LI conductor vs CONT contact on
        // a synthetic shared pair): named refusal with the line.
        let cifin = "calma LI 67 20\ncalma CONT 67 20\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap_err().0,
            "line 2: calma mask 'CONT' (contact) conflicts on layer/datatype 67/20 \
             with mask 'LI' (conductor) already bound there"
        );
        // Same pair, same role (two conductor names): dedupe to first.
        let cifin = "calma LI 67 20\ncalma MET1 67 20\ncalma POLY 66 20\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap(),
            "ICSTUDIO_LVS\t1\nconductor\tLI\t67\t20\ngate\tPOLY\t66\t20\n"
        );
        // Same mask redefined later (the real file's second RDL
        // definition at 10/0): first occurrence wins, no error.
        let cifin = "calma RDL 74 20\ncalma DIFF 65 20\ncalma RDL 10 0\n";
        assert_eq!(
            lvs_deck_text_from_calma(cifin).unwrap(),
            "ICSTUDIO_LVS\t1\nconductor\tRDL\t74\t20\ndiff\tDIFF\t65\t20\n"
        );
    }

    #[test]
    fn resistor_and_capacitor_names_and_layers_are_unique() {
        let text =
            format!("{HEADER_LINE}\nresistor\tRPOLY\t20\t0\t100\ncapacitor\tRPOLY\t21\t0\t1\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 3: duplicate layer name 'RPOLY'"
        );
        let text =
            format!("{HEADER_LINE}\nresistor\tRPOLY\t20\t0\t100\ncapacitor\tCMIM\t20\t0\t1\n");
        assert_eq!(
            RuleDeck::compile(&text).unwrap_err().0,
            "line 3: layer/datatype 20/0 is already bound to resistor 'RPOLY'"
        );
    }
}
