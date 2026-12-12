//! CycloneDX 1.5 SBOM generation and dependency licence evidence.
//!
//! Everything here is bounded and dependency-free: the Cargo.lock reader only
//! understands `[[package]]` records (`name`, `version`, `dependencies`) and the
//! licence evidence is a plain `name version SPDX-ID` text file. No TOML crate,
//! no SPDX crate, no external licence database.
//!
//! The allowlist source is `.project/dependency-licences.txt` when it exists;
//! otherwise the compiled-in [`DEFAULT_DEPENDENCY_LICENCES`] covers the graph
//! that was locked when it was generated. A locked package with no allowlist
//! entry is a hard error: silence must never be read as "no licence".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::evidence::EvidenceError;
use crate::json::{JsonValue, escape, parse};
use crate::licence::LicencePolicy;

/// Checked-in allowlist source, relative to the project root.
pub const DEPENDENCY_LICENCES_PATH: &str = ".project/dependency-licences.txt";

/// In-crate allowlist used when [`DEPENDENCY_LICENCES_PATH`] is absent.
///
/// Derived from each locked crate's declared `license` expression: the first
/// SPDX term accepted by the permissive policy when the expression offers one,
/// otherwise the first term (which the policy then rejects, by design).
pub const DEFAULT_DEPENDENCY_LICENCES: &str = include_str!("../data/dependency-licences.txt");

/// SBOM metadata component name.
pub const PROJECT_NAME: &str = "icstudio";
/// SBOM metadata component version.
pub const PROJECT_VERSION: &str = "0.1.0";
/// Project licence recorded in the SBOM metadata.
pub const PROJECT_LICENCE: &str = "MIT";
/// CycloneDX specification version emitted.
pub const SBOM_SPEC_VERSION: &str = "1.5";
/// Tool name recorded under `metadata.tools`.
pub const SBOM_TOOL_NAME: &str = "icstudio";
/// Tool vendor recorded under `metadata.tools`.
pub const SBOM_TOOL_VENDOR: &str = "ICStudio";

fn invalid(message: impl Into<String>) -> EvidenceError {
    EvidenceError(message.into())
}

/// One `[[package]]` record of a Cargo.lock file.
///
/// Deliberately bounded: `source`, `checksum` and any future keys are ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    /// Raw dependency entries (`"name"`, `"name version"` or `"name version (source)"`).
    pub dependencies: Vec<String>,
}

impl LockedPackage {
    /// `name@version`, the label used in policy messages.
    pub fn label(&self) -> String {
        format!("{}@{}", self.name, self.version)
    }
}

#[derive(Debug)]
struct PartialPackage {
    start_line: usize,
    name: Option<String>,
    version: Option<String>,
    dependencies: Vec<String>,
}

/// Parses the `[[package]]` records of a Cargo.lock file.
///
/// The reader is a linear scan bounded to `name`, `version` and `dependencies`
/// inside `[[package]]` sections; every other table and key is skipped.
pub fn parse_cargo_lock(text: &str) -> Result<Vec<LockedPackage>, EvidenceError> {
    let mut packages = Vec::new();
    let mut current: Option<PartialPackage> = None;
    let mut in_dependencies = false;
    for (index, raw) in text.lines().enumerate() {
        let line_number = index + 1;
        let line = raw.trim();
        if in_dependencies {
            if line == "]" {
                in_dependencies = false;
                continue;
            }
            let entry = line.strip_suffix(',').unwrap_or(line).trim();
            let value = quoted(entry).ok_or_else(|| {
                invalid(format!(
                    "Cargo.lock line {line_number}: malformed dependency entry"
                ))
            })?;
            if let Some(package) = current.as_mut() {
                package.dependencies.push(value.to_string());
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            finish_package(&mut packages, current.take())?;
            if line == "[[package]]" {
                current = Some(PartialPackage {
                    start_line: line_number,
                    name: None,
                    version: None,
                    dependencies: Vec::new(),
                });
            }
            continue;
        }
        let Some(package) = current.as_mut() else {
            // Top-level scalars such as `version = 4`.
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            return Err(invalid(format!(
                "Cargo.lock line {line_number}: expected 'key = value'"
            )));
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "name" => {
                package.name = Some(required_quoted(value, line_number, "name")?.to_string());
            }
            "version" => {
                package.version = Some(required_quoted(value, line_number, "version")?.to_string());
            }
            "dependencies" => {
                if value == "[]" {
                    continue;
                }
                if value == "[" {
                    in_dependencies = true;
                } else {
                    return Err(invalid(format!(
                        "Cargo.lock line {line_number}: malformed dependencies array"
                    )));
                }
            }
            // Bounded: source, checksum and any future keys are not needed.
            _ => {}
        }
    }
    if in_dependencies {
        return Err(invalid("Cargo.lock ends inside a dependencies array"));
    }
    finish_package(&mut packages, current.take())?;
    Ok(packages)
}

fn finish_package(
    packages: &mut Vec<LockedPackage>,
    partial: Option<PartialPackage>,
) -> Result<(), EvidenceError> {
    let Some(partial) = partial else {
        return Ok(());
    };
    let name = partial.name.ok_or_else(|| {
        invalid(format!(
            "Cargo.lock package at line {} is missing name",
            partial.start_line
        ))
    })?;
    let version = partial.version.ok_or_else(|| {
        invalid(format!(
            "Cargo.lock package at line {} is missing version",
            partial.start_line
        ))
    })?;
    if packages
        .iter()
        .any(|package| package.name == name && package.version == version)
    {
        return Err(invalid(format!(
            "Cargo.lock contains duplicate package {name}@{version}"
        )));
    }
    packages.push(LockedPackage {
        name,
        version,
        dependencies: partial.dependencies,
    });
    Ok(())
}

fn quoted(value: &str) -> Option<&str> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.contains('"')).then_some(inner)
}

fn required_quoted<'a>(
    value: &'a str,
    line_number: usize,
    field: &str,
) -> Result<&'a str, EvidenceError> {
    quoted(value).ok_or_else(|| {
        invalid(format!(
            "Cargo.lock line {line_number}: {field} is not a quoted string"
        ))
    })
}

/// Where the licence evidence came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LicenceSource {
    /// `.project/dependency-licences.txt` under the project root.
    Project(PathBuf),
    /// [`DEFAULT_DEPENDENCY_LICENCES`] compiled into this crate.
    BuiltIn,
}

impl std::fmt::Display for LicenceSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LicenceSource::Project(path) => write!(f, "{}", path.display()),
            LicenceSource::BuiltIn => f.write_str("built-in default"),
        }
    }
}

/// `name version -> SPDX-ID` evidence for the locked dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DependencyLicences {
    entries: BTreeMap<String, String>,
}

impl DependencyLicences {
    /// Parses `name version SPDX-ID` lines; blank lines and `#` comments are skipped.
    ///
    /// Every other line must have exactly three whitespace-separated fields, and
    /// a package may appear only once.
    pub fn parse(text: &str) -> Result<Self, EvidenceError> {
        let mut entries = BTreeMap::new();
        for (index, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() != 3 {
                return Err(invalid(format!(
                    "dependency licence line {}: expected 'name version SPDX-ID'",
                    index + 1
                )));
            }
            let key = format!("{} {}", fields[0], fields[1]);
            if entries.insert(key.clone(), fields[2].to_string()).is_some() {
                return Err(invalid(format!(
                    "dependency licence line {}: duplicate entry for {key}",
                    index + 1
                )));
            }
        }
        Ok(Self { entries })
    }

    /// Parses the in-crate default allowlist.
    pub fn default_allowlist() -> Result<Self, EvidenceError> {
        Self::parse(DEFAULT_DEPENDENCY_LICENCES)
    }

    /// Reads `.project/dependency-licences.txt` when present, else the default.
    ///
    /// The project file is the complete allowlist, not an overlay: a crate it
    /// omits is reported as missing rather than silently falling back.
    pub fn load(root: &Path) -> Result<(Self, LicenceSource), EvidenceError> {
        let path = root.join(DEPENDENCY_LICENCES_PATH);
        if path.is_file() {
            let text = std::fs::read_to_string(&path)?;
            Ok((Self::parse(&text)?, LicenceSource::Project(path)))
        } else {
            Ok((Self::default_allowlist()?, LicenceSource::BuiltIn))
        }
    }

    /// Recorded SPDX id for a locked package, if any.
    pub fn get(&self, package: &LockedPackage) -> Option<&str> {
        self.entries
            .get(&format!("{} {}", package.name, package.version))
            .map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Checks every locked package against the allowlist and the permissive policy.
///
/// A package with no allowlist entry or with a licence outside
/// [`LicencePolicy::ALLOWED_LICENCES`] is reported by name. All violations are
/// collected so one run names every crate that needs attention.
pub fn check_dependency_licences(
    packages: &[LockedPackage],
    licences: &DependencyLicences,
) -> Result<(), EvidenceError> {
    let mut sorted: Vec<&LockedPackage> = packages.iter().collect();
    sorted.sort_by(|left, right| (&left.name, &left.version).cmp(&(&right.name, &right.version)));
    let mut violations = Vec::new();
    for package in sorted {
        match licences.get(package) {
            None => violations.push(format!("{} has no licence evidence", package.label())),
            Some(id) if !LicencePolicy::ALLOWED_LICENCES.contains(&id) => {
                violations.push(format!("{} uses disallowed licence {id}", package.label()));
            }
            Some(_) => {}
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(invalid(format!(
            "licence policy violation: {}",
            violations.join("; ")
        )))
    }
}

/// Generates a deterministic CycloneDX 1.5 JSON SBOM for the locked graph.
///
/// Components are sorted by `(name, version)`, carry `bom-ref`/`purl`
/// `pkg:cargo/<name>@<version>` and exactly one SPDX licence id each. There is
/// no timestamp and no random serial number, so two runs over the same inputs
/// are byte-identical. The output is re-parsed with the strict JSON reader
/// before it is returned.
pub fn generate_sbom(
    packages: &[LockedPackage],
    licences: &DependencyLicences,
) -> Result<String, EvidenceError> {
    let mut sorted: Vec<&LockedPackage> = packages.iter().collect();
    sorted.sort_by(|left, right| (&left.name, &left.version).cmp(&(&right.name, &right.version)));
    for package in &sorted {
        if licences.get(package).is_none() {
            return Err(invalid(format!(
                "{} has no licence evidence",
                package.label()
            )));
        }
    }

    let project_ref = format!("pkg:cargo/{PROJECT_NAME}@{PROJECT_VERSION}");
    let mut output = String::new();
    output.push_str("{\n");
    output.push_str("  \"bomFormat\": \"CycloneDX\",\n");
    output.push_str(&format!(
        "  \"specVersion\": \"{}\",\n",
        escape(SBOM_SPEC_VERSION)
    ));
    output.push_str("  \"version\": 1,\n");
    output.push_str("  \"metadata\": {\n");
    output.push_str("    \"tools\": [\n");
    output.push_str("      {\n");
    output.push_str(&format!(
        "        \"vendor\": \"{}\",\n",
        escape(SBOM_TOOL_VENDOR)
    ));
    output.push_str(&format!(
        "        \"name\": \"{}\",\n",
        escape(SBOM_TOOL_NAME)
    ));
    output.push_str(&format!(
        "        \"version\": \"{}\"\n",
        escape(PROJECT_VERSION)
    ));
    output.push_str("      }\n");
    output.push_str("    ],\n");
    output.push_str("    \"component\": {\n");
    output.push_str("      \"type\": \"application\",\n");
    output.push_str(&format!(
        "      \"bom-ref\": \"{}\",\n",
        escape(&project_ref)
    ));
    output.push_str(&format!("      \"name\": \"{}\",\n", escape(PROJECT_NAME)));
    output.push_str(&format!(
        "      \"version\": \"{}\",\n",
        escape(PROJECT_VERSION)
    ));
    output.push_str("      \"licenses\": [\n");
    output.push_str("        {\n");
    output.push_str("          \"license\": {\n");
    output.push_str(&format!(
        "            \"id\": \"{}\"\n",
        escape(PROJECT_LICENCE)
    ));
    output.push_str("          }\n");
    output.push_str("        }\n");
    output.push_str("      ]\n");
    output.push_str("    }\n");
    output.push_str("  },\n");
    output.push_str("  \"components\": [\n");
    for (index, package) in sorted.iter().enumerate() {
        let reference = format!("pkg:cargo/{}@{}", package.name, package.version);
        let licence = licences.get(package).expect("checked above");
        output.push_str("    {\n");
        output.push_str("      \"type\": \"library\",\n");
        output.push_str(&format!("      \"bom-ref\": \"{}\",\n", escape(&reference)));
        output.push_str(&format!("      \"name\": \"{}\",\n", escape(&package.name)));
        output.push_str(&format!(
            "      \"version\": \"{}\",\n",
            escape(&package.version)
        ));
        output.push_str(&format!("      \"purl\": \"{}\",\n", escape(&reference)));
        output.push_str("      \"licenses\": [\n");
        output.push_str("        {\n");
        output.push_str("          \"license\": {\n");
        output.push_str(&format!("            \"id\": \"{}\"\n", escape(licence)));
        output.push_str("          }\n");
        output.push_str("        }\n");
        output.push_str("      ]\n");
        output.push_str("    }");
        if index + 1 < sorted.len() {
            output.push(',');
        }
        output.push('\n');
    }
    output.push_str("  ]\n");
    output.push_str("}\n");

    // Self-check: the strict reader must accept exactly what we emit.
    parse(&output)?;
    Ok(output)
}

/// The number of library components in a generated SBOM document.
pub fn component_count(sbom: &str) -> Result<usize, EvidenceError> {
    let parsed = parse(sbom)?;
    match parsed.get("components") {
        Some(JsonValue::Array(items)) => Ok(items.len()),
        _ => Err(invalid("SBOM contains no components array")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE_LOCK: &str = "\
# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = \"zeta\"
version = \"2.0.0\"
source = \"registry+https://github.com/rust-lang/crates.io-index\"
checksum = \"0000000000000000000000000000000000000000000000000000000000000000\"
dependencies = [
 \"alpha\",
 \"beta 0.2.0 (registry+https://github.com/rust-lang/crates.io-index)\",
]

[[package]]
name = \"alpha\"
version = \"1.0.0\"

[[package]]
name = \"beta\"
version = \"0.2.0\"
";

    fn fixture_packages() -> Vec<LockedPackage> {
        parse_cargo_lock(FIXTURE_LOCK).unwrap()
    }

    fn fixture_licences() -> DependencyLicences {
        DependencyLicences::parse(
            "# fixture\n\
             alpha 1.0.0 MIT\n\
             beta 0.2.0 Apache-2.0\n\
             zeta 2.0.0 BSD-3-Clause\n",
        )
        .unwrap()
    }

    fn real_lock_text() -> String {
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.lock"))
            .expect("read workspace Cargo.lock")
    }

    #[test]
    fn lockfile_parsing_is_bounded_to_package_records() {
        let packages = fixture_packages();
        assert_eq!(packages.len(), 3);
        let zeta = packages
            .iter()
            .find(|package| package.name == "zeta")
            .unwrap();
        assert_eq!(zeta.version, "2.0.0");
        assert_eq!(
            zeta.dependencies,
            vec![
                "alpha".to_string(),
                "beta 0.2.0 (registry+https://github.com/rust-lang/crates.io-index)".to_string()
            ]
        );
        // The top-level `version = 4` is not a package version.
        assert!(packages.iter().all(|package| package.version != "4"));
        let alpha = packages
            .iter()
            .find(|package| package.name == "alpha")
            .unwrap();
        assert!(alpha.dependencies.is_empty());
    }

    #[test]
    fn the_workspace_lockfile_parses_to_its_package_count() {
        let text = real_lock_text();
        let expected = text
            .lines()
            .filter(|line| line.trim() == "[[package]]")
            .count();
        let packages = parse_cargo_lock(&text).unwrap();
        assert_eq!(expected, packages.len());
        assert!(
            packages
                .iter()
                .any(|package| package.name == "icstudio-platform" && package.version == "0.1.0")
        );
    }

    #[test]
    fn malformed_lockfiles_are_rejected() {
        assert!(parse_cargo_lock("[[package]]\nname = \"a\"\n").is_err());
        assert!(
            parse_cargo_lock("[[package]]\nname = \"a\"\nversion = \"1\"\n[[package]]\nname = \"a\"\nversion = \"1\"\n")
                .is_err()
        );
        assert!(
            parse_cargo_lock("[[package]]\nname = \"a\"\nversion = \"1\"\ndependencies = [\n")
                .is_err()
        );
        assert!(
            parse_cargo_lock(
                "[[package]]\nname = \"a\"\nversion = \"1\"\ndependencies = [ unquoted ]\n"
            )
            .is_err()
        );
    }

    #[test]
    fn allowlist_parsing_requires_three_fields_and_unique_entries() {
        let licences =
            DependencyLicences::parse("# comment\n\nfoo 1.0.0 MIT\nbar 2.0.0 Apache-2.0\n")
                .unwrap();
        assert_eq!(licences.len(), 2);
        assert!(DependencyLicences::parse("foo 1.0.0").is_err());
        assert!(DependencyLicences::parse("foo 1.0.0 MIT extra").is_err());
        assert!(DependencyLicences::parse("foo 1.0.0 MIT\nfoo 1.0.0 ISC\n").is_err());
    }

    #[test]
    fn a_crate_missing_from_the_allowlist_is_a_hard_error() {
        let packages = fixture_packages();
        let licences = DependencyLicences::parse("alpha 1.0.0 MIT\nbeta 0.2.0 MIT\n").unwrap();
        let error = check_dependency_licences(&packages, &licences).unwrap_err();
        assert!(error.0.contains("zeta@2.0.0"), "{}", error.0);
        assert!(error.0.contains("no licence evidence"), "{}", error.0);
        let error = generate_sbom(&packages, &licences).unwrap_err();
        assert!(error.0.contains("zeta@2.0.0"), "{}", error.0);
    }

    #[test]
    fn a_disallowed_licence_is_a_hard_error_naming_the_crate() {
        let packages = fixture_packages();
        let mut licences = fixture_licences();
        licences
            .entries
            .insert("beta 0.2.0".to_string(), "GPL-3.0-only".to_string());
        let error = check_dependency_licences(&packages, &licences).unwrap_err();
        assert!(error.0.contains("beta@0.2.0"), "{}", error.0);
        assert!(error.0.contains("GPL-3.0-only"), "{}", error.0);
        // The permissive entries still pass on their own.
        assert!(
            check_dependency_licences(
                &packages,
                &DependencyLicences::parse("alpha 1.0.0 MIT\nbeta 0.2.0 ISC\nzeta 2.0.0 0BSD\n")
                    .unwrap()
            )
            .is_ok()
        );
    }

    #[test]
    fn sbom_generation_is_byte_identical_across_runs() {
        let packages = fixture_packages();
        let licences = fixture_licences();
        let first = generate_sbom(&packages, &licences).unwrap();
        let second = generate_sbom(&packages, &licences).unwrap();
        assert_eq!(first, second);
        // Feeding the same records back from a reordered lock must not change a byte.
        let reordered = parse_cargo_lock(
            "[[package]]\nname = \"beta\"\nversion = \"0.2.0\"\n\
             [[package]]\nname = \"alpha\"\nversion = \"1.0.0\"\n\
             [[package]]\nname = \"zeta\"\nversion = \"2.0.0\"\n",
        )
        .unwrap();
        assert_eq!(first, generate_sbom(&reordered, &licences).unwrap());
    }

    #[test]
    fn sbom_is_valid_cyclonedx_json_for_the_strict_parser() {
        let sbom = generate_sbom(&fixture_packages(), &fixture_licences()).unwrap();
        let parsed = parse(&sbom).unwrap();
        assert_eq!(
            parsed.get("bomFormat").and_then(JsonValue::as_str),
            Some("CycloneDX")
        );
        assert_eq!(
            parsed.get("specVersion").and_then(JsonValue::as_str),
            Some("1.5")
        );
        let metadata = parsed.get("metadata").unwrap();
        let tools = metadata.get("tools").unwrap().as_array().unwrap();
        assert_eq!(
            tools[0].get("name").and_then(JsonValue::as_str),
            Some("icstudio")
        );
        let project = metadata.get("component").unwrap();
        assert_eq!(
            project.get("bom-ref").and_then(JsonValue::as_str),
            Some("pkg:cargo/icstudio@0.1.0")
        );
        assert_eq!(
            project.get("version").and_then(JsonValue::as_str),
            Some("0.1.0")
        );
        let components = parsed.get("components").unwrap().as_array().unwrap();
        assert_eq!(components.len(), 3);
        // Deterministic ordering by name.
        let names: Vec<&str> = components
            .iter()
            .map(|component| component.get("name").unwrap().as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["alpha", "beta", "zeta"]);
        let alpha = &components[0];
        assert_eq!(
            alpha.get("purl").and_then(JsonValue::as_str),
            Some("pkg:cargo/alpha@1.0.0")
        );
        assert_eq!(
            alpha.get("bom-ref").and_then(JsonValue::as_str),
            Some("pkg:cargo/alpha@1.0.0")
        );
        assert_eq!(
            alpha
                .get("licenses")
                .and_then(|licences| licences.as_array())
                .and_then(|licences| licences[0].get("license"))
                .and_then(|license| license.get("id"))
                .and_then(JsonValue::as_str),
            Some("MIT")
        );
        assert_eq!(component_count(&sbom).unwrap(), 3);
    }

    #[test]
    fn the_default_allowlist_covers_the_workspace_locked_graph() {
        let packages = parse_cargo_lock(&real_lock_text()).unwrap();
        let licences = DependencyLicences::default_allowlist().unwrap();
        let missing: Vec<String> = packages
            .iter()
            .filter(|package| licences.get(package).is_none())
            .map(LockedPackage::label)
            .collect();
        assert!(
            missing.is_empty(),
            "Cargo.lock changed: regenerate the default allowlist; missing {missing:?}"
        );
        // The real locked graph passes the policy gate (ADR-0003).
        check_dependency_licences(&packages, &licences).unwrap();
        // The whole graph can be rendered as an SBOM.
        let sbom = generate_sbom(&packages, &licences).unwrap();
        assert_eq!(component_count(&sbom).unwrap(), packages.len());
    }

    #[test]
    fn each_reviewed_licence_passes_and_gpl_still_fails() {
        let lock = "[[package]]\nname = \"crate\"\nversion = \"1.0.0\"\n";
        let packages = parse_cargo_lock(lock).unwrap();
        for reviewed in ["Unicode-3.0", "Zlib", "CC0-1.0", "BSL-1.0", "MPL-2.0"] {
            let licences = DependencyLicences::parse(&format!("crate 1.0.0 {reviewed}\n")).unwrap();
            check_dependency_licences(&packages, &licences)
                .unwrap_or_else(|error| panic!("{reviewed} must pass: {error}"));
        }
        for copyleft in ["GPL-3.0-only", "AGPL-3.0-only", "SSPL-1.0"] {
            let licences = DependencyLicences::parse(&format!("crate 1.0.0 {copyleft}\n")).unwrap();
            let error = check_dependency_licences(&packages, &licences).unwrap_err();
            assert!(error.0.contains(copyleft), "{}", error.0);
        }
    }
}
