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

/// Calma mask names bound as conductors by [`pex_deck_text_from_extract`].
const CONDUCTOR_MASKS: &[&str] = &["LI", "MET1", "MET2", "MET3", "MET4", "MET5", "RDL", "POLY"];

/// Calma mask names bound as contacts by [`pex_deck_text_from_extract`]
/// (the same contact set as the LVS skeleton generator).
const CONTACT_MASKS: &[&str] = &["CONT", "MCON", "VIA1", "VIA2", "VIA3", "VIA4"];

/// Magic derived type -> raw calma conductor mask bridge used by
/// [`pex_deck_text_from_extract`]. Magic extraction types are plane
/// families built by boolean derivation in the cifintech file (for
/// example `allm1` is the metal1-plane family, defined in sky130A.tech
/// as `*m1,rm1`); only the listed families are bridged to the raw mask
/// whose shapes the generated deck binds. Every other derived type is
/// skipped (see the generator docs).
const DERIVED_CONDUCTOR_MASKS: &[(&str, &str)] = &[
    ("ALLLI", "LI"),
    ("ALLM1", "MET1"),
    ("ALLM2", "MET2"),
    ("ALLM3", "MET3"),
    ("ALLM4", "MET4"),
    ("ALLM5", "MET5"),
    ("MRDL", "RDL"),
    ("ALLPOLYNONRES", "POLY"),
    ("RMP", "POLY"),
];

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

/// Generates a partial ("skeleton") PEX deck from Magic `extract.tech`
/// text plus Magic `cifintech` text, by reading only the `resist`,
/// `contact`, `defaultareacap`, and `defaultoverlap` lines of the
/// extract file's default variant section and the `calma` lines of the
/// cifintech file.
///
/// # Dependency note (duplicated calma tokenizer)
///
/// `icstudio-pex` does not depend on `icstudio-lvs` (see
/// `rust/icstudio-pex/Cargo.toml`), so the ~40-line calma tokenizer
/// below is a documented copy of the one in
/// `icstudio-lvs::lvs_deck_text_from_calma`, adapted to return raw
/// mask bindings instead of role-bound LVS bindings. The two copies
/// must be kept in step by hand; adding a crate dependency the other
/// way round was rejected to avoid a dependency cycle risk between
/// the signoff crates.
///
/// # Input grammar (verified against the real sky130A files)
///
/// Calma lines are exactly four whitespace-separated tokens,
/// `calma NAME LAYER DATATYPE`; a calma line with the wrong token
/// count or a non-integer / out-of-range layer or datatype is a named
/// refusal carrying its 1-based line number, whether or not its mask
/// is a known one. Only the masks in the fixed tables of this module
/// are bound (`LI`, `MET1`..`MET5`, `RDL`, `POLY` as conductors;
/// `CONT`, `MCON`, `VIA1`..`VIA4` as contacts); every other calma mask
/// is ignored and absent from the deck. Duplicate mask definitions
/// are first-occurrence-wins (the real file redefines `RDL` at `10/0`
/// under a second style section after `74/20`), two different masks
/// on the same `(layer, datatype)` pair with the same class dedupe to
/// the first, and the same pair bound as both conductor and contact
/// is a named refusal.
///
/// Extract lines are evaluated only in the *default* variant section:
/// a `variants` line whose list contains the empty variant `()` (in
/// sky130A-extract.tech the nominal section is
/// `variants (),(orig),(si)`). Lines before the first `variants`
/// directive count as default; every other variant section (the
/// `(hrhc)`/`(hrlc)` high corner and `(lrhc)`/`(lrlc)` low corner in
/// sky130A) is ignored entirely, including its malformed lines. In
/// the default section the recognised forms (verified against the
/// real file) are:
///
/// - `resist TYPE/PLANE VALUE [CORNER]` (`VALUE` in milliohms per
///   square; the optional corner-adjustment fraction, when present,
///   must be a finite non-negative number and is dropped), e.g.
///   `resist (allm1)/metal1 125`, `resist (allli)/locali 12800`,
///   `resist (allpolynonres)/active 48200`,
///   `resist (*ndiff,nsd)/active 120000`.
/// - `contact TYPES VALUE` (`VALUE` in milliohms, e.g.
///   `contact pc,xpc 152000`, `contact mcon 9300`): parsed and
///   validated, then dropped (see Recusals).
/// - `defaultareacap TYPE PLANE VALUE`, or the six-token form
///   `defaultareacap TYPE PLANE TYPE2 PLANE2 VALUE` naming the plane
///   below explicitly (`VALUE` in attofarads/um^2; the value is the
///   last token either way), e.g. `defaultareacap allli locali 36.888`,
///   `defaultareacap allm1 metal1 26.009`,
///   `defaultareacap *poly active 105.860`,
///   `defaultareacap nwell well dnwell dwell 120`.
/// - `defaultoverlap TYPE1 PLANE1 TYPE2 PLANE2 VALUE`
///   (`VALUE` in attofarads/um^2), e.g.
///   `defaultoverlap allm1 metal1 allli locali 116.950`.
///
/// A recognised line with the wrong token count, a `resist` type with
/// no `/` plane separator, or a non-numeric / negative / non-finite
/// value is a named refusal carrying its 1-based line. Every other
/// line (comments, `defaultperimeter`, `defaultsidewall`,
/// `defaultsideoverlap`, `substrate`, `device`, styles, ...) is
/// ignored verbatim. Duplicate default `resist`/`defaultareacap`
/// values for the same mapped mask are first-occurrence-wins.
///
/// # Type mapping and emission
///
/// A Magic derived type token maps to a raw calma conductor mask by:
/// a comma-containing token (a type list such as `nwell,pwell` or
/// `(*ndiff,nsd)`) never maps; a leading `*` and one pair of
/// surrounding parentheses are stripped and the remainder uppercased;
/// the fixed bridge table in this module is consulted (`allm1` ->
/// `MET1`, `allli` -> `LI`, `mrdl` -> `RDL`, `allpolynonres`/`rmp` ->
/// `POLY`, ...); otherwise the token itself must be one of the fixed
/// conductor masks (`met1`, `li`, `poly`, ...). Anything else has no
/// raw mask and is skipped.
///
/// A `conductor` line is emitted, in calma first-occurrence order,
/// for each bound conductor mask that has **both** a default `resist`
/// and a default `defaultareacap` value mapped to it: sheet resistance
/// is milliohms/sq / 1000 (ohms/sq) and area capacitance is
/// aF/um^2 / 1000 (fF/um^2). A type with only one of the two is
/// omitted (sheet unknown, or capacitance unknown) rather than
/// guessed; on the real sky130A file this omits `RDL`, which has a
/// default `resist mrdl/metali 5` but no `defaultareacap` anywhere.
/// If no conductor qualifies, the result is a named refusal rather
/// than a header-only deck. `contact` lines follow (calma order) for
/// each bound contact mask present. `coupling` lines follow, in
/// first-occurrence extract order with unordered pairs deduped to the
/// first value, for each default overlap whose **both** sides map to
/// emitted conductors (self-pairs dropped), at value / 1000
/// (fF/um^2); conductor layers must be declared before use, which
/// this ordering satisfies. The returned text compiles under the same
/// deck grammar as a hand-written deck, so run ids derived from the
/// text are identical for a generated deck and a hand deck with the
/// same text.
///
/// # Recusals (partial by construction)
///
/// This is a skeleton, never complete signoff. Dropped, by name:
///
/// - `defaultperimeter`, `defaultsidewall`, and `defaultsideoverlap`
///   (fringe/sidewall capacitance): ground capacitance is the single
///   `defaultareacap * area` approximation, and coupling is the
///   area-overlap term only. Magic's `defaultareacap` is itself a
///   to-the-plane-below value obtained with a plane stack and
///   shielding (`fringeshieldhalo`, `planeorder`); flattening it to
///   one per-layer number loses the intervening-plane and shielding
///   dependence, so ground capacitance from a generated deck is an
///   area-to-ground approximation, not a field solve.
/// - `substrate` and shielding/halo directives, and every quantity
///   that needs the plane stack (`height`, `planeorder`, ...).
/// - Contact resistance: the deck grammar's `contact` directive
///   carries no resistance value, so the milliohms from `contact`
///   lines are validated and dropped; contacts merge nets with zero
///   added resistance.
/// - Derived types with no bridge entry and no raw mask: the
///   diffusion families (`*ndiff`/`*pdiff` and their `res`/`mv`/`fet`
///   relatives, e.g. `ndiffres`, `scnfet`-style fet types), the well
///   types (`dnwell`, `nwell`, `pwell`, `isosub`) whose areacap/resist
///   lines exist but whose masks are not in the conductor table, type
///   lists (`nwell,pwell`), `blocktypes`/`commenttypes`, and the
///   device-layer families (`allactivenonfet`, `allm1fill`, ...).
///   Shapes on unbound layers extract nothing.
/// - Labels: no `label` binding is emitted (the cifintech label
///   layers are not in the tables), so net names come from the
///   extractor's deterministic naming, not from layout text.
/// - Corner variants: only the default `()` variant values are used;
///   high/low corner resistivities and capacitances are ignored.
/// - The derived->mask bridge is an approximation: a Magic derived
///   family (e.g. `allm1` = `*m1,rm1` in sky130A.tech, or `*poly`
///   including fet poly types) is not identical to its raw mask
///   (`MET1`, `POLY`), whose shapes are the only ones bound here.
pub fn pex_deck_text_from_extract(
    extract_text: &str,
    calma_text: &str,
) -> Result<String, PexError> {
    // (mask, layer, datatype, is_contact) for known masks, in
    // first-occurrence input order. Duplicated calma tokenizer: see
    // the dependency note in the docs above.
    let mut bindings: Vec<(String, u16, u16, bool)> = Vec::new();
    let mut seen_masks: Vec<&str> = Vec::new();
    for (index, line) in calma_text.lines().enumerate() {
        let line_number = index + 1;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.first() != Some(&"calma") {
            continue;
        }
        if tokens.len() != 4 {
            return Err(PexError::line(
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
        let is_contact = if CONDUCTOR_MASKS.contains(&name) {
            false
        } else if CONTACT_MASKS.contains(&name) {
            true
        } else {
            // Unknown mask: ignored, and absent from the deck.
            continue;
        };
        if seen_masks.contains(&name) {
            // First occurrence wins (the real file redefines RDL).
            continue;
        }
        seen_masks.push(name);
        if let Some(existing) = bindings.iter().find(|(_, bound_layer, bound_datatype, _)| {
            *bound_layer == layer && *bound_datatype == datatype
        }) {
            if existing.3 != is_contact {
                let (mine, theirs) = if is_contact {
                    ("contact", "conductor")
                } else {
                    ("conductor", "contact")
                };
                return Err(PexError::line(
                    line_number,
                    format!(
                        "calma mask '{name}' ({mine}) conflicts on layer/datatype {layer}/{datatype} with mask '{}' ({theirs}) already bound there",
                        existing.0
                    ),
                ));
            }
            // Same pair, same class: dedupe to the first binding.
            continue;
        }
        bindings.push((name.to_string(), layer, datatype, is_contact));
    }

    // Default-variant extract tables, keyed by calma conductor mask.
    let mut resist_milliohms: BTreeMap<String, f64> = BTreeMap::new();
    let mut areacap_af: BTreeMap<String, f64> = BTreeMap::new();
    let mut overlaps: Vec<(String, String, f64)> = Vec::new();
    let mut default_section = true;
    for (index, line) in extract_text.lines().enumerate() {
        let line_number = index + 1;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        match tokens.first() {
            Some(&"variants") => {
                default_section = tokens[1..].iter().any(|token| token.contains("()"));
                continue;
            }
            _ if !default_section => continue,
            _ => {}
        }
        match tokens.first() {
            Some(&"resist") => {
                if tokens.len() != 3 && tokens.len() != 4 {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "malformed resist line: expected 'resist TYPE/PLANE VALUE [CORNER]' (3 or 4 fields), found {}",
                            tokens.len()
                        ),
                    ));
                }
                let Some((derived, _plane)) = tokens[1].split_once('/') else {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "malformed resist line: type/plane '{}' has no '/' separator",
                            tokens[1]
                        ),
                    ));
                };
                let value = parse_non_negative(
                    tokens[2],
                    "resist value (milliohms per square)",
                    line_number,
                )?;
                if tokens.len() == 4 {
                    parse_non_negative(tokens[3], "resist corner adjustment", line_number)?;
                }
                if let Some(mask) = derived_conductor_mask(derived) {
                    resist_milliohms.entry(mask.to_string()).or_insert(value);
                }
            }
            Some(&"contact") => {
                if tokens.len() != 3 {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "malformed contact line: expected 'contact TYPES VALUE' (3 fields), found {}",
                            tokens.len()
                        ),
                    ));
                }
                // Validated, then dropped: the deck's contact
                // directive carries no resistance (see docs).
                parse_non_negative(tokens[2], "contact resistance (milliohms)", line_number)?;
            }
            Some(&"defaultareacap") => {
                if tokens.len() != 4 && tokens.len() != 6 {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "malformed defaultareacap line: expected 'defaultareacap TYPE PLANE VALUE' or 'defaultareacap TYPE PLANE TYPE2 PLANE2 VALUE' (4 or 6 fields), found {}",
                            tokens.len()
                        ),
                    ));
                }
                let value = parse_non_negative(
                    tokens[tokens.len() - 1],
                    "defaultareacap value",
                    line_number,
                )?;
                if let Some(mask) = derived_conductor_mask(tokens[1]) {
                    areacap_af.entry(mask.to_string()).or_insert(value);
                }
            }
            Some(&"defaultoverlap") => {
                if tokens.len() != 6 {
                    return Err(PexError::line(
                        line_number,
                        format!(
                            "malformed defaultoverlap line: expected 'defaultoverlap TYPE1 PLANE1 TYPE2 PLANE2 VALUE' (6 fields), found {}",
                            tokens.len()
                        ),
                    ));
                }
                let value = parse_non_negative(tokens[5], "overlap capacitance", line_number)?;
                if let (Some(a), Some(b)) = (
                    derived_conductor_mask(tokens[1]),
                    derived_conductor_mask(tokens[3]),
                ) {
                    overlaps.push((a.to_string(), b.to_string(), value));
                }
            }
            _ => {}
        }
    }

    let mut out = format!("{HEADER}\t{VERSION}\n");
    let mut emitted_conductors: Vec<&str> = Vec::new();
    for (mask, layer, datatype, is_contact) in &bindings {
        if *is_contact {
            continue;
        }
        let (Some(&resist), Some(&areacap)) = (
            resist_milliohms.get(mask.as_str()),
            areacap_af.get(mask.as_str()),
        ) else {
            // Both resist and areacap are required; a type with only
            // one known is omitted rather than guessed (see docs).
            continue;
        };
        out.push_str(&format!(
            "conductor\t{mask}\t{layer}\t{datatype}\t{}\t{}\n",
            resist / 1000.0,
            areacap / 1000.0
        ));
        emitted_conductors.push(mask.as_str());
    }
    if emitted_conductors.is_empty() {
        return Err(PexError(
            "generated PEX deck would contain no conductors: no conductor mask \
             (LI, MET1, MET2, MET3, MET4, MET5, RDL, POLY) has both a default-section \
             resist and a defaultareacap in the extract input matched to a calma mask"
                .to_string(),
        ));
    }
    for (mask, layer, datatype, is_contact) in &bindings {
        if *is_contact {
            out.push_str(&format!("contact\t{mask}\t{layer}\t{datatype}\n"));
        }
    }
    let mut emitted_pairs: Vec<(&str, &str)> = Vec::new();
    for (a, b, value) in &overlaps {
        if a == b
            || !emitted_conductors.contains(&a.as_str())
            || !emitted_conductors.contains(&b.as_str())
        {
            continue;
        }
        let pair = if a.as_str() < b.as_str() {
            (a.as_str(), b.as_str())
        } else {
            (b.as_str(), a.as_str())
        };
        if emitted_pairs.contains(&pair) {
            continue;
        }
        emitted_pairs.push(pair);
        out.push_str(&format!("coupling\t{a}\t{b}\t{}\n", value / 1000.0));
    }
    Ok(out)
}

/// Maps one Magic derived type token to a raw calma conductor mask,
/// per the rules in [`pex_deck_text_from_extract`]'s docs.
fn derived_conductor_mask(token: &str) -> Option<&'static str> {
    if token.contains(',') {
        return None;
    }
    let token = token.trim_start_matches('*');
    let token = token
        .strip_prefix('(')
        .and_then(|stripped| stripped.strip_suffix(')'))
        .unwrap_or(token);
    let upper = token.to_ascii_uppercase();
    if let Some((_, mask)) = DERIVED_CONDUCTOR_MASKS
        .iter()
        .find(|(derived, _)| *derived == upper)
    {
        return Some(mask);
    }
    CONDUCTOR_MASKS.iter().copied().find(|mask| *mask == upper)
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

    /// Synthetic calma snippet in the verified sky130A shape: NWELL is
    /// not a bound mask, MET1 is redefined later (first wins), and the
    /// bound masks appear in POLY, CONT, LI, MET1, MET2, MCON, VIA1,
    /// RDL order.
    const EXTRACT_SYNTHETIC_CALMA: &str = "# synthetic cifintech excerpt\n\
        layer mrdl RDL\n\
        calma NWELL 64 20\n\
        calma POLY 66 20\n\
        calma CONT 66 44\n\
        calma LI 67 20\n\
        calma MET1 68 20\n\
        calma MET2 69 20\n\
        calma MCON 67 44\n\
        calma VIA1 68 44\n\
        calma RDL 74 20\n\
        calma MET1 68 99\n";

    /// Synthetic extract snippet in the verified sky130A grammar:
    /// default variant section first, high-corner section second.
    /// MET2 has resist but no areacap and RDL (`mrdl`) likewise, so
    /// both are omitted; the `(*ndiff,nsd)` list, the unbridged
    /// `scpoly` derived type, the `nwell,pwell` overlap side, and the
    /// MET2 overlap side are all skipped; perimeter lines and the
    /// whole corner section (including its malformed line) are
    /// ignored.
    const EXTRACT_SYNTHETIC: &str = "# synthetic extract excerpt\n\
        variants (),(orig),(si)\n\
        resist (allpolynonres)/active 48200\n\
        resist (allli)/locali 12800\n\
        resist (allm1)/metal1 125\n\
        resist (allm2)/metal2 125\n\
        resist mrdl/metali 5\n\
        resist (*ndiff,nsd)/active 120000\n\
        resist scpoly/active 9999\n\
        contact pc,xpc 152000\n\
        contact mcon 9300\n\
        # defaultareacap allm1 metal1 999\n\
        defaultareacap *poly active 105.860\n\
        defaultareacap allli locali 36.888\n\
        defaultareacap allli locali dnwell dwell 999\n\
        defaultareacap allm1 metal1 26.009\n\
        defaultperimeter allm1 metal1 36.253\n\
        defaultoverlap allm1 metal1 allli locali 116.950\n\
        defaultoverlap allli locali allm1 metal1 116.950\n\
        defaultoverlap allm2 metal2 allm1 metal1 147.570\n\
        defaultoverlap *poly active nwell,pwell well 105.860\n\
        variants (hrhc),(hrlc)\n\
        resist (allm1)/metal1 145\n\
        resist bogus\n\
        defaultareacap allm1 metal1 99\n";

    /// The exact deck text the synthetic pair above generates:
    /// milliohms/sq and aF/um^2 divided by 1000, conductors in calma
    /// order, then contacts in calma order, then the one mappable
    /// coupling (the reversed duplicate deduped).
    const EXTRACT_SYNTHETIC_GENERATED: &str = "ICSTUDIO_PEX\t1\n\
        conductor\tPOLY\t66\t20\t48.2\t0.10586\n\
        conductor\tLI\t67\t20\t12.8\t0.036888\n\
        conductor\tMET1\t68\t20\t0.125\t0.026009\n\
        contact\tCONT\t66\t44\n\
        contact\tMCON\t67\t44\n\
        contact\tVIA1\t68\t44\n\
        coupling\tMET1\tLI\t0.11695\n";

    #[test]
    fn extract_skeleton_exact_text_conversions_skips_and_recusals() {
        let text = pex_deck_text_from_extract(EXTRACT_SYNTHETIC, EXTRACT_SYNTHETIC_CALMA).unwrap();
        assert_eq!(text, EXTRACT_SYNTHETIC_GENERATED);
        // The generated text compiles under the ordinary deck grammar.
        let deck = PexRuleDeck::compile(&text).unwrap();
        assert_eq!(deck.layers().len(), 6);
        assert_eq!(
            deck.spec(68, 20).unwrap().conductor,
            Some(ConductorProperties {
                sheet_ohms: 0.125,
                area_cap_ff_per_um2: 0.026009
            })
        );
        // MET2 (resist only) and RDL (resist only) are absent.
        assert!(deck.spec(69, 20).is_none());
        assert!(deck.spec(74, 20).is_none());
        assert_eq!(deck.couplings().len(), 1);
        assert_eq!(deck.couplings()[0].ff_per_um2, 0.11695);
    }

    #[test]
    fn extract_skeleton_malformed_lines_name_the_line() {
        let calma = "calma MET1 68 20\n";
        // Calma side mirrors the LVS tokenizer's refusals.
        let bad_calma = "calma MET1 68 20\ncalma LI x 20\n";
        assert_eq!(
            pex_deck_text_from_extract("", bad_calma).unwrap_err().0,
            "line 2: invalid calma layer number 'x'; expected 0..=65535"
        );
        // Resist: wrong field count.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\nresist (allm1)/metal1\n", calma)
                .unwrap_err()
                .0,
            "line 2: malformed resist line: expected 'resist TYPE/PLANE VALUE [CORNER]' (3 or 4 fields), found 2"
        );
        // Resist: no '/' plane separator.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\nresist allm1 125\n", calma)
                .unwrap_err()
                .0,
            "line 2: malformed resist line: type/plane 'allm1' has no '/' separator"
        );
        // Resist: non-numeric value.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\nresist (allm1)/metal1 many\n", calma)
                .unwrap_err()
                .0,
            "line 2: invalid resist value (milliohms per square) 'many'; expected a number"
        );
        // Areacap: negative value.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\ndefaultareacap allm1 metal1 -1\n", calma)
                .unwrap_err()
                .0,
            "line 2: defaultareacap value must be non-negative, found '-1'"
        );
        // Overlap: wrong field count.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\ndefaultoverlap allm1 metal1 allli\n", calma)
                .unwrap_err()
                .0,
            "line 2: malformed defaultoverlap line: expected 'defaultoverlap TYPE1 PLANE1 TYPE2 PLANE2 VALUE' (6 fields), found 4"
        );
        // Contact: non-numeric milliohms.
        assert_eq!(
            pex_deck_text_from_extract("variants ()\ncontact mcon lots\n", calma)
                .unwrap_err()
                .0,
            "line 2: invalid contact resistance (milliohms) 'lots'; expected a number"
        );
    }

    #[test]
    fn extract_skeleton_empty_result_is_a_named_refusal() {
        let calma = "calma MET1 68 20\ncalma VIA1 68 44\n";
        for extract in [
            "",
            // Resist present but no areacap anywhere: the
            // both-required rule leaves no conductor to emit.
            "variants ()\nresist (allm1)/metal1 125\n",
            // Areacap present but only for an unbridged derived type.
            "variants ()\ndefaultareacap scpoly active 10\nresist (allm1)/metal1 125\n",
            // Corner-section values do not count.
            "variants (hrhc)\nresist (allm1)/metal1 145\ndefaultareacap allm1 metal1 20\n",
        ] {
            let error = pex_deck_text_from_extract(extract, calma).unwrap_err().0;
            assert!(
                error.contains("no conductors") && error.contains("both a default-section"),
                "{error} for extract {extract:?}"
            );
        }
        // Conductor/contact pair conflict on one layer/datatype.
        let conflict = "calma MET1 68 20\ncalma VIA1 68 20\n";
        assert_eq!(
            pex_deck_text_from_extract(EXTRACT_SYNTHETIC, conflict)
                .unwrap_err()
                .0,
            "line 2: calma mask 'VIA1' (contact) conflicts on layer/datatype 68/20 \
             with mask 'MET1' (conductor) already bound there"
        );
    }
}
