//! Dependency licence policy for the CycloneDX SBOM.
//!
//! Every library component must declare at least one licence from the reviewed
//! allowlist: permissive or public-domain grants, plus MPL-2.0 file-level
//! copyleft used unmodified (ADR-0003). Anything else, including an undeclared
//! licence, fails the gate. Rust port of
//! `dev.icstudio.platform.evidence.LicencePolicy`.

use std::collections::BTreeSet;
use std::path::Path;

use crate::evidence::EvidenceError;
use crate::json::{JsonValue, parse};

fn invalid(message: impl Into<String>) -> EvidenceError {
    EvidenceError(message.into())
}

/// Dependency licence policy.
pub struct LicencePolicy;

impl LicencePolicy {
    /// Reviewed allowlist (ADR-0003).
    ///
    /// Permissive/public-domain: 0BSD, Apache-2.0, BSD-2-Clause, BSD-3-Clause,
    /// BSL-1.0, CC0-1.0, EPL-2.0, ISC, MIT, Unicode-3.0, Zlib. File-level
    /// copyleft: MPL-2.0, allowed only while the covered crates stay unmodified.
    /// GPL, AGPL, SSPL and LGPL are deliberately absent.
    pub const ALLOWED_LICENCES: &'static [&'static str] = &[
        "0BSD",
        "Apache-2.0",
        "BSD-2-Clause",
        "BSD-3-Clause",
        "BSL-1.0",
        "CC0-1.0",
        "EPL-2.0",
        "ISC",
        "MIT",
        "MPL-2.0",
        "Unicode-3.0",
        "Zlib",
    ];

    /// Returns a sorted, human-readable summary of every library component and its licence.
    pub fn check(cyclone_dx_bom: &Path) -> Result<Vec<String>, EvidenceError> {
        let text = std::fs::read_to_string(cyclone_dx_bom)?;
        let parsed = parse(&text)?;
        let document = as_object(&parsed)?;
        let components = match document.get("components") {
            Some(JsonValue::Array(items)) => items,
            _ => return Err(invalid("SBOM contains no components array")),
        };
        let mut summary = BTreeSet::new();
        let mut violations = Vec::new();
        for item in components {
            let component = as_object(item)?;
            if component.get("type").and_then(JsonValue::as_str) != Some("library") {
                continue;
            }
            let label = format!(
                "{}:{}@{}",
                field_or_null(component.get("group")),
                field_or_null(component.get("name")),
                field_or_null(component.get("version"))
            );
            let licences = licences(component)?;
            if licences.is_empty() {
                violations.push(format!("{label} declares no licence"));
                continue;
            }
            for licence in &licences {
                if !Self::ALLOWED_LICENCES.contains(&licence.as_str()) {
                    violations.push(format!("{label} uses disallowed licence {licence}"));
                }
            }
            summary.insert(format!("{label} {}", licences.join(" OR ")));
        }
        if summary.is_empty() {
            return Err(invalid("SBOM contains no library components"));
        }
        if !violations.is_empty() {
            return Err(invalid(format!(
                "licence policy violation: {}",
                violations.join("; ")
            )));
        }
        Ok(summary.into_iter().collect())
    }
}

fn field_or_null(value: Option<&JsonValue>) -> String {
    value
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "null".to_string())
}

fn licences(component: &crate::json::JsonObject) -> Result<Vec<String>, EvidenceError> {
    let mut licences = BTreeSet::new();
    if let Some(JsonValue::Array(entries)) = component.get("licenses") {
        for entry in entries {
            let wrapper = as_object(entry)?;
            if let Some(license) = wrapper.get("license") {
                let license = as_object(license)?;
                if let Some(id) = license.get("id").and_then(JsonValue::as_str) {
                    licences.insert(id.to_string());
                } else if let Some(name) = license.get("name").and_then(JsonValue::as_str) {
                    licences.insert(name.to_string());
                }
            } else if let Some(expression) = wrapper.get("expression").and_then(JsonValue::as_str) {
                for term in expression.split(" OR ") {
                    licences.insert(term.trim().to_string());
                }
            }
        }
    }
    Ok(licences.into_iter().collect())
}

fn as_object(value: &JsonValue) -> Result<&crate::json::JsonObject, EvidenceError> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(invalid("SBOM value is not a JSON object")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_covers_the_reviewed_groups_and_excludes_copyleft() {
        for permissive in ["MIT", "Apache-2.0", "0BSD", "ISC", "EPL-2.0"] {
            assert!(
                LicencePolicy::ALLOWED_LICENCES.contains(&permissive),
                "{permissive} must stay allowed"
            );
        }
        // ADR-0003: permissive/public-domain grants.
        for reviewed in ["Unicode-3.0", "Zlib", "CC0-1.0", "BSL-1.0"] {
            assert!(
                LicencePolicy::ALLOWED_LICENCES.contains(&reviewed),
                "{reviewed} must be allowed (ADR-0003)"
            );
        }
        // ADR-0003: file-level copyleft, only while the crates stay unmodified.
        assert!(LicencePolicy::ALLOWED_LICENCES.contains(&"MPL-2.0"));
        // Strong/network copyleft stays out until a dedicated legal review.
        for disallowed in [
            "GPL-2.0-only",
            "GPL-3.0-only",
            "AGPL-3.0-only",
            "SSPL-1.0",
            "LGPL-2.1-only",
            "LGPL-3.0-only",
        ] {
            assert!(
                !LicencePolicy::ALLOWED_LICENCES.contains(&disallowed),
                "{disallowed} must remain disallowed"
            );
        }
    }
}
