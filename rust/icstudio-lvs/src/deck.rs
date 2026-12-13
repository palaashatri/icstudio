//! Text LVS extraction-deck compiler.
//!
//! Directives are tab-separated; every error names the 1-based line:
//!
//! - `ICSTUDIO_LVS<TAB>1` header (exactly once, first non-blank line)
//! - `conductor<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (wires/plates)
//! - `contact<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (connects shapes it overlaps)
//! - `gate<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `diff<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `pdiffusion<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (p-type diode material)
//! - `ndiffusion<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (n-type diode material)
//! - `label<TAB>NAME<TAB>LAYER<TAB>DATATYPE` (a shape on this layer names a net)
//! - `resistor<TAB>NAME<TAB>LAYER<TAB>DATATYPE<TAB>SHEET_OHMS`
//! - `capacitor<TAB>NAME<TAB>LAYER<TAB>DATATYPE<TAB>FF_PER_UM2`
//!
//! Blank lines are ignored. Names must be unique across all directives, and a
//! layer/datatype pair may be bound to only one directive: a flattened shape is
//! exactly one of conductor, contact, gate, diff, pdiffusion, ndiffusion,
//! label, resistor, or capacitor. The two diffusion directives are optional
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
        }
    }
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

/// Compiled extraction deck: bindings in source order plus a geometry index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RuleDeck {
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
                other => {
                    return Err(LvsError::line(
                        line_number,
                        format!(
                            "unknown directive '{other}'; expected conductor, contact, gate, diff, pdiffusion, ndiffusion, label, resistor, or capacitor"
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

    fn compile_binding(
        &mut self,
        role: Role,
        fields: &[&str],
        line: usize,
    ) -> Result<(), LvsError> {
        let carries_density = matches!(role, Role::Resistor | Role::Capacitor);
        let expected_fields = if carries_density { 5 } else { 4 };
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
            "line 2: unknown directive 'frobnicate'; expected conductor, contact, gate, diff, pdiffusion, ndiffusion, label, resistor, or capacitor"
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
