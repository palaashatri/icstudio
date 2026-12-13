//! Typed parameter definitions (primitive CDF core, S7 Phase 0):
//! the declared type of a parameter, its intrinsic rules, the SPICE
//! number / strict-integer parsers, and the per-value check.
//!
//! Moved verbatim (messages included) from
//! `icstudio-schematic`'s IR so schematic and primitive devices
//! share one definition. The schematic crate re-exports these
//! types and wraps [`PdkError`] messages into its own error type,
//! keeping every schematic-facing string byte-identical.

use crate::{PdkError, invalid};

/// The declared type of a parameter.
///
/// This is a generic, typed parameter schema only: a type tag, an
/// optional enumeration of allowed values (for
/// [`Enum`](ParameterType::Enum)), optional numeric bounds (for
/// [`Integer`](ParameterType::Integer) and
/// [`Number`](ParameterType::Number)), and a visibility flag. There
/// are no callbacks and no expressions of any kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParameterType {
    /// An opaque token: any non-empty value without whitespace or
    /// control characters (SPICE literals and parameter references
    /// such as `{w}` are tokens).
    Token,
    /// A strict decimal integer (no SPICE suffixes), optionally
    /// bounded by `min`/`max`.
    Integer,
    /// A finite SPICE number (optional scale suffix), optionally
    /// bounded by `min`/`max`.
    Number,
    /// One of an enumerated set of allowed token values.
    Enum,
}

impl ParameterType {
    /// Durable token: `token`, `integer`, `number`, or `enum`.
    pub fn text(self) -> &'static str {
        match self {
            ParameterType::Token => "token",
            ParameterType::Integer => "integer",
            ParameterType::Number => "number",
            ParameterType::Enum => "enum",
        }
    }

    /// Parses a durable token produced by [`text`](ParameterType::text).
    pub fn parse(text: &str) -> Result<Self, PdkError> {
        match text {
            "token" => Ok(ParameterType::Token),
            "integer" => Ok(ParameterType::Integer),
            "number" => Ok(ParameterType::Number),
            "enum" => Ok(ParameterType::Enum),
            other => Err(invalid(format!(
                "unknown parameter type '{other}' (expected token, integer, number, or enum)"
            ))),
        }
    }
}

impl std::fmt::Display for ParameterType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.text())
    }
}

/// The typed definition of one declared parameter.
///
/// A definition names a parameter in the owning cell's declared
/// parameter map; the declared value is the default, and this
/// definition constrains the values instance parameters (and
/// overrides) may take. `min`/`max` are persisted as exact strings
/// and parsed only at validation time: strict `i64` decimals for
/// [`ParameterType::Integer`], finite SPICE numbers for
/// [`ParameterType::Number`]. `values` carries the allowed tokens
/// for [`ParameterType::Enum`] and must be empty for every other
/// type. `visible` is presentational (whether a form shows the
/// parameter); a hidden parameter is still validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterDef {
    /// Name of the declared parameter this definition constrains.
    pub name: String,
    /// The declared type.
    pub param_type: ParameterType,
    /// Allowed values, for `enum` definitions only (in declaration
    /// order); empty for every other type.
    pub values: Vec<String>,
    /// Lower bound as written, for `integer`/`number` definitions only.
    pub min: Option<String>,
    /// Upper bound as written, for `integer`/`number` definitions only.
    pub max: Option<String>,
    /// Whether the parameter is shown by parameter forms. Hidden
    /// definitions are validated exactly like visible ones.
    pub visible: bool,
}

/// Longest accepted parameter name, in UTF-8 bytes (mirrors the
/// schematic name rule, `icstudio-schematic`'s `MAX_NAME_BYTES`).
const MAX_PARAMETER_NAME_BYTES: usize = 128;

/// Validates a parameter name: non-empty, at most
/// [`MAX_PARAMETER_NAME_BYTES`] bytes, no whitespace or control
/// characters. Message-identical to the schematic name validator.
fn validate_parameter_name(value: &str) -> Result<(), PdkError> {
    if value.is_empty()
        || value.len() > MAX_PARAMETER_NAME_BYTES
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid(format!("parameter name '{value}' is invalid")));
    }
    Ok(())
}

impl ParameterDef {
    /// A definition with no values, no bounds, and `visible` set.
    ///
    /// Only the name syntax is checked here; the semantic rules
    /// (enum values, bounds, whether the named parameter is
    /// declared) are checked by the owning cell's validation /
    /// [`ParameterDef::validate`], mirroring deferred-existence
    /// builder patterns.
    pub fn new(name: impl Into<String>, param_type: ParameterType) -> Result<Self, PdkError> {
        let name = name.into();
        validate_parameter_name(&name)?;
        Ok(ParameterDef {
            name,
            param_type,
            values: Vec::new(),
            min: None,
            max: None,
            visible: true,
        })
    }

    /// Checks this definition's intrinsic rules: a valid name;
    /// value tokens (non-empty, no whitespace or control
    /// characters); `enum` values present and duplicate-free,
    /// `values` empty for every other type; `min`/`max` only on
    /// `integer`/`number`, each parseable in its type (strict `i64`
    /// for `integer`, finite SPICE number for `number`) with
    /// `min <= max` by parsed comparison. The persisted bound
    /// strings are never rewritten. Errors name the parameter.
    /// Whether its name is a declared parameter is a schematic-wide
    /// check made by the owning cell.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_parameter_name(&self.name)?;
        for value in &self.values {
            if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(invalid(format!(
                    "parameter definition '{}' has invalid value '{value}': values must be \
                     non-empty tokens without whitespace or control characters",
                    self.name
                )));
            }
        }
        if matches!(self.param_type, ParameterType::Token | ParameterType::Enum)
            && (self.min.is_some() || self.max.is_some())
        {
            return Err(invalid(format!(
                "parameter definition '{}' of type {} must not have min or max bounds \
                 (bounds apply only to integer and number parameters)",
                self.name,
                self.param_type.text()
            )));
        }
        match self.param_type {
            ParameterType::Enum => {
                if self.values.is_empty() {
                    return Err(invalid(format!(
                        "parameter definition '{}' of type enum must declare at least one value",
                        self.name
                    )));
                }
                let mut seen = std::collections::BTreeSet::new();
                for value in &self.values {
                    if !seen.insert(value) {
                        return Err(invalid(format!(
                            "parameter definition '{}' of type enum has duplicate value '{value}'",
                            self.name
                        )));
                    }
                }
            }
            other => {
                if !self.values.is_empty() {
                    return Err(invalid(format!(
                        "parameter definition '{}' of type {} must not declare values \
                         (values apply only to enum parameters)",
                        self.name,
                        other.text()
                    )));
                }
            }
        }
        match self.param_type {
            ParameterType::Integer => {
                let min = self
                    .min
                    .as_deref()
                    .map(|bound| {
                        parse_strict_integer(bound).ok_or_else(|| {
                            invalid(format!(
                                "parameter definition '{}' has invalid integer min bound \
                                 '{bound}': expected a strict i64 decimal",
                                self.name
                            ))
                        })
                    })
                    .transpose()?;
                let max = self
                    .max
                    .as_deref()
                    .map(|bound| {
                        parse_strict_integer(bound).ok_or_else(|| {
                            invalid(format!(
                                "parameter definition '{}' has invalid integer max bound \
                                 '{bound}': expected a strict i64 decimal",
                                self.name
                            ))
                        })
                    })
                    .transpose()?;
                if let (Some(min), Some(max)) = (min, max)
                    && min > max
                {
                    return Err(invalid(format!(
                        "parameter definition '{}' has min '{}' greater than max '{}'",
                        self.name,
                        self.min.as_deref().unwrap_or_default(),
                        self.max.as_deref().unwrap_or_default()
                    )));
                }
            }
            ParameterType::Number => {
                let min = self
                    .min
                    .as_deref()
                    .map(|bound| {
                        parse_spice_number(bound).ok_or_else(|| {
                            invalid(format!(
                                "parameter definition '{}' has invalid number min bound \
                                 '{bound}': expected a finite SPICE number",
                                self.name
                            ))
                        })
                    })
                    .transpose()?;
                let max = self
                    .max
                    .as_deref()
                    .map(|bound| {
                        parse_spice_number(bound).ok_or_else(|| {
                            invalid(format!(
                                "parameter definition '{}' has invalid number max bound \
                                 '{bound}': expected a finite SPICE number",
                                self.name
                            ))
                        })
                    })
                    .transpose()?;
                if let (Some(min), Some(max)) = (min, max)
                    && min > max
                {
                    return Err(invalid(format!(
                        "parameter definition '{}' has min '{}' greater than max '{}'",
                        self.name,
                        self.min.as_deref().unwrap_or_default(),
                        self.max.as_deref().unwrap_or_default()
                    )));
                }
            }
            ParameterType::Token | ParameterType::Enum => {}
        }
        Ok(())
    }

    /// Checks one value against this definition.
    ///
    /// On failure returns the expected-form clause completing
    /// `expected {clause}, found '{value}'`: e.g.
    /// `an integer value >= '1' (min bound of parameter definition 'n')`.
    /// The value is parsed before any bound, exactly as the
    /// schematic instance validator did. One exception: when a
    /// persisted `min`/`max` bound does not parse in the declared
    /// type (a definition [`validate`](ParameterDef::validate)
    /// would reject, unreachable for validated definitions), the
    /// returned string is the full parameter-definition message
    /// (`parameter definition '...' has invalid ... bound ...`)
    /// instead of a bare clause, so callers can pass it through
    /// unchanged. `visible` plays no part: hidden definitions are
    /// checked exactly like visible ones.
    pub fn check_value(&self, value: &str) -> Result<(), String> {
        match self.param_type {
            ParameterType::Token => {
                if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(
                        "a token value (non-empty, no whitespace or control characters)"
                            .to_string(),
                    );
                }
            }
            ParameterType::Integer => {
                let Some(parsed) = parse_strict_integer(value) else {
                    return Err("an integer value (strict i64 decimal)".to_string());
                };
                let min = optional_bound(
                    self.min.as_deref(),
                    &self.name,
                    "integer min",
                    parse_strict_integer,
                    "a strict i64 decimal",
                )?;
                let max = optional_bound(
                    self.max.as_deref(),
                    &self.name,
                    "integer max",
                    parse_strict_integer,
                    "a strict i64 decimal",
                )?;
                if let Some(min) = min
                    && parsed < min
                {
                    return Err(format!(
                        "an integer value >= '{}' (min bound of parameter definition '{}')",
                        self.min.as_deref().unwrap_or_default(),
                        self.name
                    ));
                }
                if let Some(max) = max
                    && parsed > max
                {
                    return Err(format!(
                        "an integer value <= '{}' (max bound of parameter definition '{}')",
                        self.max.as_deref().unwrap_or_default(),
                        self.name
                    ));
                }
            }
            ParameterType::Number => {
                let Some(parsed) = parse_spice_number(value) else {
                    return Err("a finite number (SPICE value)".to_string());
                };
                let min = optional_bound(
                    self.min.as_deref(),
                    &self.name,
                    "number min",
                    parse_spice_number,
                    "a finite SPICE number",
                )?;
                let max = optional_bound(
                    self.max.as_deref(),
                    &self.name,
                    "number max",
                    parse_spice_number,
                    "a finite SPICE number",
                )?;
                if let Some(min) = min
                    && parsed < min
                {
                    return Err(format!(
                        "a number >= '{}' (min bound of parameter definition '{}')",
                        self.min.as_deref().unwrap_or_default(),
                        self.name
                    ));
                }
                if let Some(max) = max
                    && parsed > max
                {
                    return Err(format!(
                        "a number <= '{}' (max bound of parameter definition '{}')",
                        self.max.as_deref().unwrap_or_default(),
                        self.name
                    ));
                }
            }
            ParameterType::Enum => {
                if !self.values.iter().any(|allowed| allowed == value) {
                    let allowed = self
                        .values
                        .iter()
                        .map(|allowed| format!("'{allowed}'"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(format!("one of {allowed}"));
                }
            }
        }
        Ok(())
    }
}

/// Parses an optional definition bound for
/// [`ParameterDef::check_value`], naming the parameter when the
/// persisted bound does not parse in its declared type.
fn optional_bound<T>(
    bound: Option<&str>,
    parameter: &str,
    kind: &str,
    parse: fn(&str) -> Option<T>,
    expected: &str,
) -> Result<Option<T>, String> {
    bound
        .map(|text| {
            parse(text).ok_or_else(|| {
                format!(
                    "parameter definition '{parameter}' has invalid {kind} bound \
                     '{text}': expected {expected}"
                )
            })
        })
        .transpose()
}

/// Parses a strict decimal `i64`: `str::parse::<i64>` accepts an
/// optional sign and digits only, so suffixes (`1k`), decimals
/// (`1.0`), exponents (`1e3`), and overflow are all rejected.
fn parse_strict_integer(text: &str) -> Option<i64> {
    text.parse::<i64>().ok()
}

/// Parses a finite SPICE number with an optional scale suffix.
///
/// This deliberately duplicates the small parser in
/// `icstudio_spice::parse_spice_value` (see that function for the
/// suffix rules): `icstudio-spice` depends on
/// `icstudio-schematic`, which depends on this crate, so this crate
/// cannot call it (dependency cycle), and relocating the original
/// into `icstudio-netlist` would change its error type from
/// `SimError` to `NetlistError`, breaking every existing
/// `icstudio-spice` caller. Keep the two parsers in parity; the
/// unit tests below exercise the `icstudio-spice` test cases
/// (`1k`, `2.5u`, `1meg`, `10m`, `1e-9`, `1kohm`, `2um`, `150nm`,
/// `1.8V`, `10ohm`, `1kHz`, `1mil`, `nope`) through this one.
fn parse_spice_number(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut split = text.len();
    while split > 0 {
        if let Ok(number) = text[..split].parse::<f64>() {
            let suffix = text[split..].to_ascii_lowercase();
            let scale = spice_scale(&suffix)?;
            let value = number * scale;
            return value.is_finite().then_some(value);
        }
        split -= 1;
        while split > 0 && !text.is_char_boundary(split) {
            split -= 1;
        }
    }
    None
}

/// Scale factor of a SPICE suffix; see [`parse_spice_number`].
fn spice_scale(suffix: &str) -> Option<f64> {
    if suffix.is_empty() {
        return Some(1.0);
    }
    if suffix.starts_with("meg") {
        return Some(1e6);
    }
    if suffix.starts_with("mil") {
        return Some(25.4e-6);
    }
    match suffix.chars().next().unwrap() {
        't' => Some(1e12),
        'g' => Some(1e9),
        'k' => Some(1e3),
        'm' => Some(1e-3),
        'u' => Some(1e-6),
        'n' => Some(1e-9),
        'p' => Some(1e-12),
        'f' => Some(1e-15),
        'a' => Some(1e-18),
        'v' | 'h' | 'z' | 'o' | 's' | 'w' => Some(1.0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(name: &str, param_type: ParameterType) -> ParameterDef {
        ParameterDef {
            name: name.to_string(),
            param_type,
            values: Vec::new(),
            min: None,
            max: None,
            visible: true,
        }
    }

    fn ranged(
        name: &str,
        param_type: ParameterType,
        min: Option<&str>,
        max: Option<&str>,
    ) -> ParameterDef {
        ParameterDef {
            min: min.map(str::to_string),
            max: max.map(str::to_string),
            ..def(name, param_type)
        }
    }

    #[test]
    fn parameter_type_text_round_trips() {
        for (kind, text) in [
            (ParameterType::Token, "token"),
            (ParameterType::Integer, "integer"),
            (ParameterType::Number, "number"),
            (ParameterType::Enum, "enum"),
        ] {
            assert_eq!(kind.text(), text);
            assert_eq!(kind.to_string(), text);
            assert_eq!(ParameterType::parse(text).unwrap(), kind);
        }
        let error = ParameterType::parse("float").unwrap_err();
        assert_eq!(
            error.0,
            "unknown parameter type 'float' (expected token, integer, number, or enum)"
        );
    }

    #[test]
    fn new_checks_name_syntax_only() {
        let definition = ParameterDef::new("w", ParameterType::Number).unwrap();
        assert_eq!(definition.name, "w");
        assert_eq!(definition.param_type, ParameterType::Number);
        assert!(definition.values.is_empty());
        assert_eq!(definition.min, None);
        assert_eq!(definition.max, None);
        assert!(definition.visible);
        // Name syntax only: semantic rules are deferred to validate().
        assert!(ParameterDef::new("mode", ParameterType::Enum).is_ok());

        let error = ParameterDef::new("bad name", ParameterType::Token).unwrap_err();
        assert_eq!(error.0, "parameter name 'bad name' is invalid");
        let error = ParameterDef::new("", ParameterType::Token).unwrap_err();
        assert_eq!(error.0, "parameter name '' is invalid");
        let too_long = "a".repeat(129);
        let error = ParameterDef::new(too_long.as_str(), ParameterType::Token).unwrap_err();
        assert!(error.0.starts_with("parameter name '"), "{error}");
        assert!(error.0.ends_with("' is invalid"), "{error}");
        assert!(ParameterDef::new("a".repeat(128).as_str(), ParameterType::Token).is_ok());
    }

    #[test]
    fn validate_intrinsic_matrix() {
        // Valid definitions pass.
        let mut enum_def = def("mode", ParameterType::Enum);
        enum_def.values = vec!["fast".to_string(), "slow".to_string()];
        for definition in [
            def("label", ParameterType::Token),
            enum_def.clone(),
            ranged("n", ParameterType::Integer, Some("5"), Some("5")),
            ranged("w", ParameterType::Number, Some("1k"), Some("1k")),
            ranged("w", ParameterType::Number, None, Some("10u")),
        ] {
            definition.validate().unwrap();
        }

        // Invalid name (via struct literal, bypassing new()).
        let error = def("bad name", ParameterType::Token)
            .validate()
            .unwrap_err();
        assert_eq!(error.0, "parameter name 'bad name' is invalid");

        // Invalid enum value tokens.
        for bad in ["", "a b", "a\tb"] {
            let mut definition = enum_def.clone();
            definition.values = vec![bad.to_string()];
            let error = definition.validate().unwrap_err();
            assert_eq!(
                error.0,
                format!(
                    "parameter definition 'mode' has invalid value '{bad}': values must be \
                     non-empty tokens without whitespace or control characters"
                )
            );
        }

        // Bounds on token/enum.
        let error = ranged("label", ParameterType::Token, Some("a"), None)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'label' of type token must not have min or max bounds \
             (bounds apply only to integer and number parameters)"
        );
        let mut enum_with_max = enum_def.clone();
        enum_with_max.max = Some("slow".to_string());
        let error = enum_with_max.validate().unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'mode' of type enum must not have min or max bounds \
             (bounds apply only to integer and number parameters)"
        );

        // Enum values: empty and duplicate.
        let error = def("mode", ParameterType::Enum).validate().unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'mode' of type enum must declare at least one value"
        );
        let mut dup = enum_def.clone();
        dup.values = vec!["fast".to_string(), "slow".to_string(), "fast".to_string()];
        let error = dup.validate().unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'mode' of type enum has duplicate value 'fast'"
        );

        // Values on a non-enum type.
        let mut token_with_values = def("label", ParameterType::Token);
        token_with_values.values = vec!["x".to_string()];
        let error = token_with_values.validate().unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'label' of type token must not declare values \
             (values apply only to enum parameters)"
        );

        // Integer bound rules.
        let error = ranged("n", ParameterType::Integer, Some("10"), Some("2"))
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'n' has min '10' greater than max '2'"
        );
        let error = ranged("n", ParameterType::Integer, Some("1k"), None)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'n' has invalid integer min bound '1k': expected a strict \
             i64 decimal"
        );
        let error = ranged("n", ParameterType::Integer, None, Some("1.0"))
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'n' has invalid integer max bound '1.0': expected a strict \
             i64 decimal"
        );

        // Number bound rules.
        let error = ranged("w", ParameterType::Number, Some("2k"), Some("1k"))
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'w' has min '2k' greater than max '1k'"
        );
        let error = ranged("w", ParameterType::Number, Some("nope"), None)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'w' has invalid number min bound 'nope': expected a finite \
             SPICE number"
        );
        let error = ranged("w", ParameterType::Number, None, Some("inf"))
            .validate()
            .unwrap_err();
        assert_eq!(
            error.0,
            "parameter definition 'w' has invalid number max bound 'inf': expected a finite \
             SPICE number"
        );
    }

    #[test]
    fn check_value_token_clauses() {
        let definition = def("label", ParameterType::Token);
        for value in ["1k", "{w}", "pulse:1,2", "fast", "a=b"] {
            definition.check_value(value).unwrap();
        }
        for value in ["", "a b", "a\tb"] {
            assert_eq!(
                definition.check_value(value).unwrap_err(),
                "a token value (non-empty, no whitespace or control characters)"
            );
        }
    }

    #[test]
    fn check_value_integer_clauses_and_bounds() {
        let definition = ranged("n", ParameterType::Integer, Some("1"), Some("10"));
        for value in ["1", "10", "5", "007"] {
            definition.check_value(value).unwrap();
        }
        assert_eq!(
            definition.check_value("0").unwrap_err(),
            "an integer value >= '1' (min bound of parameter definition 'n')"
        );
        assert_eq!(
            definition.check_value("11").unwrap_err(),
            "an integer value <= '10' (max bound of parameter definition 'n')"
        );
        // Strict i64 decimal: no suffixes, fractions, exponents, overflow.
        for value in ["1k", "1.0", "1e1", "9999999999999999999999", ""] {
            assert_eq!(
                definition.check_value(value).unwrap_err(),
                "an integer value (strict i64 decimal)"
            );
        }
        // Unbounded integer still requires the strict form.
        let unbounded = def("n", ParameterType::Integer);
        unbounded.check_value("-42").unwrap();
        assert_eq!(
            unbounded.check_value("4.2").unwrap_err(),
            "an integer value (strict i64 decimal)"
        );
    }

    #[test]
    fn check_value_number_clauses_and_bounds() {
        let definition = ranged("w", ParameterType::Number, Some("1k"), Some("2k"));
        for value in ["1500", "1k", "2k", "1999"] {
            definition.check_value(value).unwrap();
        }
        assert_eq!(
            definition.check_value("999").unwrap_err(),
            "a number >= '1k' (min bound of parameter definition 'w')"
        );
        assert_eq!(
            definition.check_value("3k").unwrap_err(),
            "a number <= '2k' (max bound of parameter definition 'w')"
        );
        for value in ["nope", "inf", "NaN", ""] {
            assert_eq!(
                definition.check_value(value).unwrap_err(),
                "a finite number (SPICE value)"
            );
        }
    }

    #[test]
    fn check_value_enum_clauses() {
        let mut definition = def("mode", ParameterType::Enum);
        definition.values = vec!["fast".to_string(), "slow".to_string()];
        definition.visible = false;
        definition.check_value("fast").unwrap();
        definition.check_value("slow").unwrap();
        assert_eq!(
            definition.check_value("medium").unwrap_err(),
            "one of 'fast', 'slow'"
        );
        assert_eq!(
            definition.check_value("").unwrap_err(),
            "one of 'fast', 'slow'"
        );
    }

    #[test]
    fn check_value_unparseable_bound_is_full_definition_message() {
        // Unreachable for validated definitions; pins the documented
        // exception the schematic wrapper passes through unchanged.
        let bad_min = ranged("n", ParameterType::Integer, Some("1k"), None);
        assert_eq!(
            bad_min.check_value("1").unwrap_err(),
            "parameter definition 'n' has invalid integer min bound '1k': expected a strict \
             i64 decimal"
        );
        let bad_max = ranged("w", ParameterType::Number, None, Some("nope"));
        assert_eq!(
            bad_max.check_value("1").unwrap_err(),
            "parameter definition 'w' has invalid number max bound 'nope': expected a finite \
             SPICE number"
        );
        // The value is parsed first, as before: a bad value reports
        // the value clause even when a bound is also unparseable.
        assert_eq!(
            bad_min.check_value("x").unwrap_err(),
            "an integer value (strict i64 decimal)"
        );
        assert_eq!(
            bad_max.check_value("nope").unwrap_err(),
            "a finite number (SPICE value)"
        );
    }

    #[test]
    fn spice_suffix_corpus_parity() {
        // The icstudio-spice parse_spice_value corpus, through this
        // crate's copy of the parser.
        let cases: &[(&str, f64)] = &[
            ("1k", 1000.0),
            ("2.5u", 2.5e-6),
            ("1meg", 1e6),
            ("10m", 0.01),
            ("1e-9", 1e-9),
            ("1kohm", 1000.0),
            ("2um", 2e-6),
            ("150nm", 150e-9),
            ("1.8V", 1.8),
            ("10ohm", 10.0),
            ("1kHz", 1000.0),
            ("1mil", 25.4e-6),
        ];
        for (text, expected) in cases {
            let parsed = parse_spice_number(text)
                .unwrap_or_else(|| panic!("{text} should parse as a SPICE number"));
            assert!(
                (parsed / expected - 1.0).abs() < 1e-9,
                "{text}: parsed {parsed}, expected {expected}"
            );
            // And through the public per-value check, unbounded.
            def("w", ParameterType::Number).check_value(text).unwrap();
        }
        assert_eq!(parse_spice_number("nope"), None);
        assert_eq!(parse_spice_number("inf"), None);
        assert_eq!(parse_spice_number(""), None);
        assert_eq!(
            def("w", ParameterType::Number)
                .check_value("nope")
                .unwrap_err(),
            "a finite number (SPICE value)"
        );
        // `m` is milli, not mega: 10m = 0.01.
        let milli = ranged("w", ParameterType::Number, Some("0"), Some("1"));
        milli.check_value("10m").unwrap();
        let not_milli = ranged("w", ParameterType::Number, Some("1"), Some("100"));
        assert!(not_milli.check_value("10m").is_err());
    }

    #[test]
    fn strict_integer_parser() {
        assert_eq!(parse_strict_integer("0"), Some(0));
        assert_eq!(parse_strict_integer("007"), Some(7));
        assert_eq!(parse_strict_integer("-1"), Some(-1));
        assert_eq!(parse_strict_integer("+5"), Some(5));
        for text in ["1k", "1.0", "1e3", "", "9999999999999999999999"] {
            assert_eq!(parse_strict_integer(text), None, "{text}");
        }
    }
}
