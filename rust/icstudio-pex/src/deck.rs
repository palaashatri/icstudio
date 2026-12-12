//! Text PEX extraction-deck compiler.
//!
//! Directives are tab-separated; every error names the 1-based line:
//!
//! - `ICSTUDIO_PEX<TAB>1` header (exactly once, first non-blank line)
//! - `conductor<TAB>NAME<TAB>LAYER<TAB>DATATYPE<TAB>SHEET_OHMS<TAB>AREA_CAP_FF_PER_UM2`
//! - `contact<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `label<TAB>NAME<TAB>LAYER<TAB>DATATYPE`
//! - `coupling<TAB>LAYER_A<TAB>LAYER_B<TAB>FF_PER_UM2`
//!
//! `LAYER_A` and `LAYER_B` name conductor layers. Blank lines are ignored.
//! Names must be unique across all directives, and a layer/datatype pair may
//! be bound to only one directive: a flattened shape is exactly one of
//! conductor, contact, or label.
//!
//! Sheet resistance and capacitance values must be finite and non-negative.
//! Repeated coupling declarations between the same layer pair are additive.

use std::collections::BTreeMap;

use crate::PexError;

/// Deck header keyword.
pub const HEADER: &str = "ICSTUDIO_PEX";
/// Supported deck version.
pub const VERSION: u32 = 1;

/// The extraction purpose of one layer/datatype pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Conductor,
    Contact,
    Label,
}

impl Role {
    /// Canonical deck spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Conductor => "conductor",
            Role::Contact => "contact",
            Role::Label => "label",
        }
    }
}

/// Electrical properties of a conductor layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConductorProperties {
    /// Sheet resistance in ohms per square.
    pub sheet_ohms: f64,
    /// Area capacitance in femtofarads per square micrometre.
    pub area_cap_ff_per_um2: f64,
}

/// One named layer/datatype binding.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerSpec {
    pub role: Role,
    pub name: String,
    pub layer: u16,
    pub datatype: u16,
    /// Electrical properties; `Some` exactly for conductors.
    pub conductor: Option<ConductorProperties>,
}

/// One declared coupling between two conductor layers.
#[derive(Debug, Clone, PartialEq)]
pub struct CouplingSpec {
    /// Index into [`PexRuleDeck::layers`] of the first conductor.
    pub layer_a: usize,
    /// Index into [`PexRuleDeck::layers`] of the second conductor.
    pub layer_b: usize,
    /// Coupling capacitance in femtofarads per square micrometre.
    pub ff_per_um2: f64,
}

/// Compiled extraction deck: bindings in source order plus a geometry index.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PexRuleDeck {
    layers: Vec<LayerSpec>,
    index: BTreeMap<(u16, u16), usize>,
    couplings: Vec<CouplingSpec>,
}

impl PexRuleDeck {
    /// Compiles a tab-separated deck, validating the header, field counts,
    /// name uniqueness, layer/datatype uniqueness, and numeric ranges.
    pub fn compile(text: &str) -> Result<Self, PexError> {
        let mut deck = PexRuleDeck::default();
        let mut header_seen = false;
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if !header_seen {
                if fields[0] != HEADER {
                    return Err(PexError::line(
                        line_number,
                        format!("missing {HEADER} header"),
                    ));
                }
                if fields.len() != 2 {
                    return Err(PexError::line(
                        line_number,
                        format!("{HEADER} header must have 2 fields, found {}", fields.len()),
                    ));
                }
                let version: u32 = fields[1].parse().map_err(|_| {
                    PexError::line(
                        line_number,
                        format!("invalid deck version '{}'; expected {VERSION}", fields[1]),
                    )
                })?;
                if version != VERSION {
                    return Err(PexError::line(
                        line_number,
                        format!("unsupported deck version {version}; expected {VERSION}"),
                    ));
                }
                header_seen = true;
                continue;
            }
            if fields[0] == HEADER {
                return Err(PexError::line(
                    line_number,
                    format!("duplicate {HEADER} header"),
                ));
            }
            match fields[0] {
                "conductor" => deck.compile_conductor(&fields, line_number)?,
                "contact" => deck.compile_binding(Role::Contact, &fields, line_number)?,
                "label" => deck.compile_binding(Role::Label, &fields, line_number)?,
                "coupling" => deck.compile_coupling(&fields, line_number)?,
                other => {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "unknown directive '{other}'; expected conductor, contact, label, or coupling"
                        ),
                    ));
                }
            }
        }
        if !header_seen {
            return Err(PexError::line(1, format!("missing {HEADER} header")));
        }
        Ok(deck)
    }

    fn compile_conductor(&mut self, fields: &[&str], line: usize) -> Result<(), PexError> {
        if fields.len() != 6 {
            return Err(PexError::line(
                line,
                format!(
                    "conductor directive must have 6 fields, found {}",
                    fields.len()
                ),
            ));
        }
        let sheet_ohms = parse_non_negative(fields[4], "sheet resistance", line)?;
        let area_cap_ff_per_um2 = parse_non_negative(fields[5], "area capacitance", line)?;
        self.compile_layer(Role::Conductor, fields[1], fields[2], fields[3], line)?;
        let spec = self.layers.last_mut().expect("just pushed");
        spec.conductor = Some(ConductorProperties {
            sheet_ohms,
            area_cap_ff_per_um2,
        });
        Ok(())
    }

    fn compile_binding(
        &mut self,
        role: Role,
        fields: &[&str],
        line: usize,
    ) -> Result<(), PexError> {
        if fields.len() != 4 {
            return Err(PexError::line(
                line,
                format!(
                    "{} directive must have 4 fields, found {}",
                    role.as_str(),
                    fields.len()
                ),
            ));
        }
        self.compile_layer(role, fields[1], fields[2], fields[3], line)
    }

    fn compile_layer(
        &mut self,
        role: Role,
        name: &str,
        layer: &str,
        datatype: &str,
        line: usize,
    ) -> Result<(), PexError> {
        validate_name(name, role.as_str(), line)?;
        if self.layers.iter().any(|spec| spec.name == name) {
            return Err(PexError::line(
                line,
                format!("duplicate layer name '{name}'"),
            ));
        }
        let layer = parse_u16(layer, "layer number", line)?;
        let datatype = parse_u16(datatype, "datatype", line)?;
        if let Some(existing) = self.index.get(&(layer, datatype)) {
            let existing = &self.layers[*existing];
            return Err(PexError::line(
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
            conductor: None,
        });
        Ok(())
    }

    fn compile_coupling(&mut self, fields: &[&str], line: usize) -> Result<(), PexError> {
        if fields.len() != 4 {
            return Err(PexError::line(
                line,
                format!(
                    "coupling directive must have 4 fields, found {}",
                    fields.len()
                ),
            ));
        }
        let ff_per_um2 = parse_non_negative(fields[3], "coupling capacitance", line)?;
        let layer_a = self.conductor_index(fields[1], line)?;
        let layer_b = self.conductor_index(fields[2], line)?;
        self.couplings.push(CouplingSpec {
            layer_a,
            layer_b,
            ff_per_um2,
        });
        Ok(())
    }

    fn conductor_index(&self, name: &str, line: usize) -> Result<usize, PexError> {
        self.layers
            .iter()
            .position(|spec| spec.role == Role::Conductor && spec.name == name)
            .ok_or_else(|| PexError::line(line, format!("unknown layer '{name}'")))
    }

    /// Every binding, in source order.
    pub fn layers(&self) -> &[LayerSpec] {
        &self.layers
    }

    /// Every coupling declaration, in source order.
    pub fn couplings(&self) -> &[CouplingSpec] {
        &self.couplings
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
}

fn validate_name(name: &str, kind: &str, line: usize) -> Result<(), PexError> {
    if name.is_empty() {
        return Err(PexError::line(
            line,
            format!("{kind} name must not be empty"),
        ));
    }
    if !name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(PexError::line(
            line,
            format!("{kind} name '{name}' must be printable ASCII without whitespace"),
        ));
    }
    Ok(())
}

fn parse_u16(text: &str, field: &str, line: usize) -> Result<u16, PexError> {
    text.parse().map_err(|_| {
        PexError::line(
            line,
            format!("invalid {field} '{text}'; expected 0..=65535"),
        )
    })
}

fn parse_non_negative(text: &str, field: &str, line: usize) -> Result<f64, PexError> {
    let value: f64 = text.parse().map_err(|_| {
        PexError::line(line, format!("invalid {field} '{text}'; expected a number"))
    })?;
    if !value.is_finite() {
        return Err(PexError::line(
            line,
            format!("{field} must be finite, found '{text}'"),
        ));
    }
    if value < 0.0 {
        return Err(PexError::line(
            line,
            format!("{field} must be non-negative, found '{text}'"),
        ));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER_LINE: &str = "ICSTUDIO_PEX\t1";

    #[test]
    fn compiles_every_directive_in_source_order() {
        let text = format!(
            "{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\ncontact\tVIA1\t2\t0\n\
label\tIN\t5\t0\ncoupling\tM1\tM2\t0.5\nconductor\tM2\t3\t0\t0.2\t0.5\n"
        );
        // The coupling precedes M2: layers must be declared before use.
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 5: unknown layer 'M2'"
        );
        let text = format!(
            "{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\nconductor\tM2\t3\t0\t0.2\t0.5\n\
contact\tVIA1\t2\t0\nlabel\tIN\t5\t0\ncoupling\tM1\tM2\t0.5\n"
        );
        let deck = PexRuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 4);
        assert_eq!(deck.layers()[0].role, Role::Conductor);
        assert_eq!(
            deck.layers()[0].conductor,
            Some(ConductorProperties {
                sheet_ohms: 0.1,
                area_cap_ff_per_um2: 1.0
            })
        );
        assert_eq!(deck.spec(5, 0).unwrap().role, Role::Label);
        assert_eq!(deck.couplings().len(), 1);
        assert_eq!(deck.couplings()[0].layer_a, 0);
        assert_eq!(deck.couplings()[0].layer_b, 1);
        assert_eq!(deck.couplings()[0].ff_per_um2, 0.5);
        assert!(deck.spec(9, 0).is_none());
    }

    #[test]
    fn blank_lines_are_ignored() {
        let text = format!("\n{HEADER_LINE}\n\nconductor\tM1\t1\t0\t0.1\t1.0\n\n");
        let deck = PexRuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 1);
    }

    #[test]
    fn header_errors_name_the_line() {
        assert_eq!(
            PexRuleDeck::compile("").unwrap_err().0,
            "line 1: missing ICSTUDIO_PEX header"
        );
        assert_eq!(
            PexRuleDeck::compile("conductor\tM1\t1\t0\t0.1\t1.0\n")
                .unwrap_err()
                .0,
            "line 1: missing ICSTUDIO_PEX header"
        );
        assert_eq!(
            PexRuleDeck::compile("ICSTUDIO_PEX\t2\n").unwrap_err().0,
            "line 1: unsupported deck version 2; expected 1"
        );
        assert_eq!(
            PexRuleDeck::compile("ICSTUDIO_PEX\n").unwrap_err().0,
            "line 1: ICSTUDIO_PEX header must have 2 fields, found 1"
        );
        assert_eq!(
            PexRuleDeck::compile("ICSTUDIO_PEX\t1\nICSTUDIO_PEX\t1\n")
                .unwrap_err()
                .0,
            "line 2: duplicate ICSTUDIO_PEX header"
        );
    }

    #[test]
    fn malformed_directives_name_the_line() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: conductor directive must have 6 fields, found 5"
        );
        let text = format!("{HEADER_LINE}\nfrobnicate\tM1\t1\t0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: unknown directive 'frobnicate'; expected conductor, contact, label, or coupling"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\tx\t0\t0.1\t1.0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: invalid layer number 'x'; expected 0..=65535"
        );
    }

    #[test]
    fn negative_and_non_finite_values_are_rejected() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t-0.1\t1.0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: sheet resistance must be non-negative, found '-0.1'"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t-1\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: area capacitance must be non-negative, found '-1'"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\tinf\t1\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: sheet resistance must be finite, found 'inf'"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1\ncoupling\tM1\tM1\t-0.5\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 3: coupling capacitance must be non-negative, found '-0.5'"
        );
    }

    #[test]
    fn unknown_coupling_layer_names_the_line() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\ncoupling\tM1\tM9\t0.5\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 3: unknown layer 'M9'"
        );
        // A non-conductor binding is not a coupling layer.
        let text = format!(
            "{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\ncontact\tVIA\t2\t0\ncoupling\tM1\tVIA\t0.5\n"
        );
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 4: unknown layer 'VIA'"
        );
    }

    #[test]
    fn duplicate_names_and_layers_are_rejected() {
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\ncontact\tM1\t2\t0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 3: duplicate layer name 'M1'"
        );
        let text = format!("{HEADER_LINE}\nconductor\tM1\t1\t0\t0.1\t1.0\nlabel\tPIN\t1\t0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 3: layer/datatype 1/0 is already bound to conductor 'M1'"
        );
    }

    #[test]
    fn empty_names_are_rejected() {
        let text = format!("{HEADER_LINE}\nconductor\t\t1\t0\t0.1\t1.0\n");
        assert_eq!(
            PexRuleDeck::compile(&text).unwrap_err().0,
            "line 2: conductor name must not be empty"
        );
    }
}
