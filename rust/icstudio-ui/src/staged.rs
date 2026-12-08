//! Staged multi-object field editing for the inspector.
//!
//! Pure data (no gpui): the inspector derives the common fields of a
//! selection, stages per-field text with validation, and commits only when
//! every staged field is valid. Unit fields parse through the shared SPICE
//! value parser in `icstudio-spice`, the same helper the solver uses.

use std::collections::BTreeMap;

use icstudio_spice::parse_spice_value;

/// How a field's text is validated before it can be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    /// Free text; must not be empty.
    Text,
    /// SPICE-suffixed number (`1u`, `2.5k`), parsed by the shared value parser.
    Unit,
    /// Signed 64-bit integer (database units, indices).
    Integer,
    /// Unsigned 16-bit integer (layers, datatypes, pin indices).
    Unsigned,
    /// Comma-separated non-empty names (terminals).
    CommaList,
}

impl FieldKind {
    /// Validates and normalizes the text.
    pub fn validate(self, text: &str) -> Result<String, String> {
        let text = text.trim();
        match self {
            FieldKind::Text => {
                if text.is_empty() {
                    Err("value is empty".to_string())
                } else {
                    Ok(text.to_string())
                }
            }
            FieldKind::Unit => {
                if text.is_empty() {
                    return Err("value is empty".to_string());
                }
                match parse_spice_value(text) {
                    Ok(value) if value.is_finite() => Ok(text.to_string()),
                    Ok(_) => Err(format!("'{text}' is not a finite number")),
                    Err(error) => Err(error.to_string()),
                }
            }
            FieldKind::Integer => text
                .parse::<i64>()
                .map(|_| text.to_string())
                .map_err(|_| format!("'{text}' is not an integer")),
            FieldKind::Unsigned => text
                .parse::<u16>()
                .map(|_| text.to_string())
                .map_err(|_| format!("'{text}' is not an unsigned 16-bit integer")),
            FieldKind::CommaList => {
                let items: Vec<&str> = text.split(',').map(str::trim).collect();
                if text.is_empty() || items.iter().any(|item| item.is_empty()) {
                    Err("list has an empty entry".to_string())
                } else {
                    Ok(items.join(","))
                }
            }
        }
    }
}

/// Value of one field across the selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldValue {
    /// Every selected object has this exact value.
    Same(String),
    /// The selected objects disagree.
    Mixed,
}

impl FieldValue {
    /// Text shown in the inspector.
    pub fn display(&self) -> &str {
        match self {
            FieldValue::Same(value) => value,
            FieldValue::Mixed => "mixed",
        }
    }

    /// The value when it is shared.
    pub fn same(&self) -> Option<&str> {
        match self {
            FieldValue::Same(value) => Some(value),
            FieldValue::Mixed => None,
        }
    }
}

/// Field kind inferred from a value: unit when it parses as a SPICE number,
/// text otherwise.
pub fn infer_kind(value: &str) -> FieldKind {
    if parse_spice_value(value).is_ok() {
        FieldKind::Unit
    } else {
        FieldKind::Text
    }
}

/// One field shared by every selected object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommonField {
    /// Stable field key (`model`, `param:w`, `layer`, ...).
    pub key: String,
    /// Validation of its text.
    pub kind: FieldKind,
    /// Value across the selection.
    pub value: FieldValue,
}

/// Derives one common field from the values of every selected object:
/// `None` when no object has it, `Mixed` when they disagree.
pub fn common_field(
    key: impl Into<String>,
    kind: FieldKind,
    values: impl IntoIterator<Item = String>,
) -> Option<CommonField> {
    let mut values = values.into_iter();
    let first = values.next()?;
    let mut mixed = false;
    for value in values {
        if value != first {
            mixed = true;
        }
    }
    Some(CommonField {
        key: key.into(),
        kind,
        value: if mixed {
            FieldValue::Mixed
        } else {
            FieldValue::Same(first)
        },
    })
}

/// Per-field staging state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedField {
    /// Field key.
    pub key: String,
    /// Validation of the text.
    pub kind: FieldKind,
    /// Value the selection had when the field was created.
    pub original: FieldValue,
    /// Text currently typed (empty means "not staged").
    pub text: String,
    /// Inline validation message, when the text is invalid.
    pub error: Option<String>,
}

impl StagedField {
    /// Whether the field holds a valid edit different from its original.
    pub fn is_staged(&self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        match &self.original {
            FieldValue::Same(value) => value != &self.text,
            FieldValue::Mixed => true,
        }
    }

    /// Text shown in the editor: the staged text or the current value.
    pub fn display(&self) -> String {
        if !self.text.is_empty() {
            self.text.clone()
        } else {
            match &self.original {
                FieldValue::Same(value) => value.clone(),
                FieldValue::Mixed => String::new(),
            }
        }
    }
}

/// Staged edits over a selection's common fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagedEdit {
    fields: BTreeMap<String, StagedField>,
}

impl StagedEdit {
    /// Creates one staged field per common field, all at their original value.
    pub fn new(fields: &[CommonField]) -> Self {
        StagedEdit {
            fields: fields
                .iter()
                .map(|field| {
                    (
                        field.key.clone(),
                        StagedField {
                            key: field.key.clone(),
                            kind: field.kind,
                            original: field.value.clone(),
                            text: String::new(),
                            error: None,
                        },
                    )
                })
                .collect(),
        }
    }

    /// Fields in key order.
    pub fn fields(&self) -> impl Iterator<Item = &StagedField> {
        self.fields.values()
    }

    /// One field by key.
    pub fn field(&self, key: &str) -> Option<&StagedField> {
        self.fields.get(key)
    }

    /// Stages `text` for one field; returns whether it is valid.
    ///
    /// Invalid text is kept with its error so the user can correct it, and an
    /// empty text reverts the field.
    pub fn stage(&mut self, key: &str, text: &str) -> bool {
        let Some(field) = self.fields.get_mut(key) else {
            return false;
        };
        if text.trim().is_empty() {
            field.text.clear();
            field.error = None;
            return true;
        }
        match field.kind.validate(text) {
            Ok(normalized) => {
                field.text = normalized;
                field.error = None;
                true
            }
            Err(error) => {
                field.text = text.trim().to_string();
                field.error = Some(error);
                false
            }
        }
    }

    /// Reverts one field to the selection's original value.
    pub fn revert(&mut self, key: &str) {
        if let Some(field) = self.fields.get_mut(key) {
            field.text.clear();
            field.error = None;
        }
    }

    /// Reverts every field.
    pub fn revert_all(&mut self) {
        for field in self.fields.values_mut() {
            field.text.clear();
            field.error = None;
        }
    }

    /// Valid staged fields as `(key, normalized text)`.
    pub fn staged(&self) -> Vec<(&str, &str)> {
        self.fields
            .values()
            .filter(|field| field.is_staged() && field.error.is_none())
            .map(|field| (field.key.as_str(), field.text.as_str()))
            .collect()
    }

    /// Whether any field is staged.
    pub fn has_staged(&self) -> bool {
        self.fields.values().any(StagedField::is_staged)
    }

    /// Whether every staged field is valid (Apply is enabled).
    pub fn is_valid(&self) -> bool {
        self.fields.values().all(|field| field.error.is_none())
    }

    /// First validation message, for the Apply button's hint.
    pub fn first_error(&self) -> Option<&str> {
        self.fields
            .values()
            .find_map(|field| field.error.as_deref())
    }

    /// Applies fields to their originals after a successful commit, so the
    /// inspector shows the new values without a reload.
    pub fn commit(&mut self) {
        for field in self.fields.values_mut() {
            if field.is_staged() {
                field.original = FieldValue::Same(field.text.clone());
                field.text.clear();
                field.error = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(key: &str, kind: FieldKind, values: &[&str]) -> CommonField {
        common_field(key, kind, values.iter().map(|value| value.to_string()))
            .expect("at least one value")
    }

    #[test]
    fn common_values_are_same_or_mixed() {
        let same = common_field(
            "model",
            FieldKind::Text,
            ["nmos".to_string(), "nmos".to_string()],
        )
        .expect("field");
        assert_eq!(same.value, FieldValue::Same("nmos".to_string()));
        assert_eq!(same.value.display(), "nmos");

        let mixed = common_field(
            "model",
            FieldKind::Text,
            ["nmos".to_string(), "10k".to_string()],
        )
        .expect("field");
        assert_eq!(mixed.value, FieldValue::Mixed);
        assert_eq!(mixed.value.display(), "mixed");
        assert!(common_field("model", FieldKind::Text, []).is_none());
    }

    #[test]
    fn staging_and_reverting_restores_the_original() {
        let fields = [
            field("model", FieldKind::Text, &["nmos", "10k"]),
            field("terminals", FieldKind::CommaList, &["d,g,s,b", "a,b"]),
        ];
        let mut edit = StagedEdit::new(&fields);
        assert!(!edit.has_staged());
        assert!(edit.stage("model", "nmos2"));
        assert!(edit.has_staged());
        assert_eq!(edit.staged(), [("model", "nmos2")]);
        assert_eq!(
            edit.field("model").map(StagedField::display),
            Some("nmos2".to_string())
        );

        edit.revert("model");
        assert!(!edit.has_staged());
        assert_eq!(
            edit.field("model").map(|field| field.original.clone()),
            Some(FieldValue::Mixed)
        );

        // A shared value reverts to itself, so staging it again is no edit.
        let single = [field("model", FieldKind::Text, &["nmos"])];
        let mut edit = StagedEdit::new(&single);
        assert!(edit.stage("model", "nmos"));
        assert!(!edit.has_staged());
    }

    #[test]
    fn unit_fields_parse_through_the_spice_value_parser() {
        let fields = [field("value", FieldKind::Unit, &["1k", "2k"])];
        let mut edit = StagedEdit::new(&fields);
        assert!(edit.stage("value", "1u"));
        assert!(edit.stage("value", "2.5k"));
        assert!(!edit.stage("value", "1q"));
        assert!(!edit.is_valid());
        assert!(edit.first_error().is_some());
        // The invalid text stays staged with its error so it can be fixed.
        assert_eq!(edit.staged().len(), 0);
        edit.revert("value");
        assert!(edit.is_valid());
    }

    #[test]
    fn kinds_are_inferred_from_values() {
        assert_eq!(infer_kind("1u"), FieldKind::Unit);
        assert_eq!(infer_kind("2.5k"), FieldKind::Unit);
        assert_eq!(infer_kind("nmos"), FieldKind::Text);
        assert_eq!(infer_kind("active"), FieldKind::Text);
    }

    #[test]
    fn every_field_kind_validates() {
        assert!(FieldKind::Text.validate("  ").is_err());
        assert_eq!(FieldKind::Text.validate(" nmos ").unwrap(), "nmos");
        assert!(FieldKind::Integer.validate("-12").is_ok());
        assert!(FieldKind::Integer.validate("1.5").is_err());
        assert!(FieldKind::Unsigned.validate("65535").is_ok());
        assert!(FieldKind::Unsigned.validate("65536").is_err());
        assert_eq!(FieldKind::CommaList.validate(" a, b ,c ").unwrap(), "a,b,c");
        assert!(FieldKind::CommaList.validate("a,,b").is_err());
    }

    #[test]
    fn invalid_fields_block_apply_and_commit_clears() {
        let fields = [field("model", FieldKind::Text, &["a", "b"])];
        let mut edit = StagedEdit::new(&fields);
        edit.stage("model", "nmos");
        assert!(edit.is_valid());
        edit.commit();
        assert!(!edit.has_staged());
        assert_eq!(
            edit.field("model").map(|field| field.original.clone()),
            Some(FieldValue::Same("nmos".to_string()))
        );

        edit.stage("model", "");
        assert!(edit.stage("model", " "));
        assert!(!edit.has_staged());
    }
}
