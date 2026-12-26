//! Tapeout package: deterministic manifest, SHA-256 content hashes, atomic
//! staging, and the signoff verification gates (M8 tapeout evidence).
//!
//! A package lives at `<project>/.icstudio/tapeout/<design>/` and contains
//!
//! - `manifest.json`: schema version, design name, and one entry per packaged
//!   file with its kind, byte size, and SHA-256 digest, sorted by file name;
//! - `README.txt`: a deterministic checklist of the signoff inputs;
//! - the stored layout GDSII, the schematic netlist, the latest DRC/LVS/PEX/EM/
//!   thermal/reliability reports, and `models.json` (the `Cargo.lock` model
//!   version digest).
//!
//! Packaging stages the whole package in a sibling directory and publishes it
//! with one directory rename, so a reader never observes a partial package.
//!
//! [`verify`] re-hashes every listed file, rejects unlisted files, requires
//! every required kind, requires the DRC report to have zero violations and
//! the LVS report to be matched, and requires the packaged GDSII to round-trip
//! through the layout reader. The returned [`TapeoutSummary`] is bounded: the
//! boolean gates plus at most [`MAX_REASONS`] short reason strings.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

use crate::{LayoutStore, LayoutStoreError, ProjectNames, content_hash, gds, read_gds, write_gds};

/// Directory under `.icstudio` holding tapeout packages.
pub const TAPEOUT_DIRECTORY: &str = "tapeout";
/// Manifest file name inside one package.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Checklist file name inside one package.
pub const README_FILE: &str = "README.txt";
/// Tapeout manifest schema version.
pub const PACKAGE_SCHEMA_VERSION: u32 = 1;
/// Maximum reason strings carried by one [`TapeoutSummary`].
pub const MAX_REASONS: usize = 16;
/// Kinds every verified package must contain, in checklist order.
pub const REQUIRED_KINDS: [&str; 9] = [
    "layout",
    "netlist",
    "drc",
    "lvs",
    "pex",
    "em",
    "thermal",
    "reliability",
    "models",
];

/// Tapeout packaging or verification error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeoutError(pub String);

impl TapeoutError {
    fn new(message: impl Into<String>) -> Self {
        TapeoutError(message.into())
    }
}

impl std::fmt::Display for TapeoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TapeoutError {}

impl From<std::io::Error> for TapeoutError {
    fn from(error: std::io::Error) -> Self {
        TapeoutError(error.to_string())
    }
}

impl From<crate::LayoutStoreError> for TapeoutError {
    fn from(error: crate::LayoutStoreError) -> Self {
        TapeoutError(error.to_string())
    }
}

impl From<crate::LayoutError> for TapeoutError {
    fn from(error: crate::LayoutError) -> Self {
        TapeoutError(error.to_string())
    }
}

impl From<gds::GdsError> for TapeoutError {
    fn from(error: gds::GdsError) -> Self {
        TapeoutError(error.to_string())
    }
}

/// One file to place in the package, before hashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeoutArtifact {
    /// Signoff kind (`layout`, `netlist`, `drc`, ...).
    pub kind: String,
    /// Package-relative file name (`layout.gds`, `reports/drc.json`, ...).
    pub file: String,
    /// Exact file content.
    pub bytes: Vec<u8>,
}

impl TapeoutArtifact {
    pub fn new(kind: impl Into<String>, file: impl Into<String>, bytes: Vec<u8>) -> Self {
        TapeoutArtifact {
            kind: kind.into(),
            file: file.into(),
            bytes,
        }
    }

    pub fn text(kind: impl Into<String>, file: impl Into<String>, text: &str) -> Self {
        TapeoutArtifact::new(kind, file, text.as_bytes().to_vec())
    }
}

/// One manifest entry: the file, its kind, size, and SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestEntry {
    pub file: String,
    pub kind: String,
    pub size: u64,
    pub sha256: String,
}

/// The deterministic package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeoutManifest {
    pub design: String,
    /// Entries sorted by file name.
    pub files: Vec<ManifestEntry>,
}

impl TapeoutManifest {
    /// Deterministic JSON rendering (2-space indent, stable key order).
    pub fn to_json(&self) -> String {
        let files = self
            .files
            .iter()
            .map(|entry| {
                format!(
                    "    {{\n      \"file\": \"{}\",\n      \"kind\": \"{}\",\n      \"sha256\": \"{}\",\n      \"size\": {}\n    }}",
                    escape(&entry.file),
                    escape(&entry.kind),
                    escape(&entry.sha256),
                    entry.size
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        format!(
            "{{\n  \"schemaVersion\": {PACKAGE_SCHEMA_VERSION},\n  \"design\": \"{}\",\n  \"hashAlgorithm\": \"SHA-256\",\n  \"files\": [\n{files}\n  ]\n}}",
            escape(&self.design)
        )
    }

    /// Parses a manifest written by [`TapeoutManifest::to_json`].
    pub fn from_json(text: &str) -> Result<Self, TapeoutError> {
        let root =
            parse(text).map_err(|error| TapeoutError(format!("invalid manifest JSON: {error}")))?;
        let object = match &root {
            JsonValue::Object(object) => object,
            _ => return Err(TapeoutError::new("manifest is not a JSON object")),
        };
        let version = object
            .get("schemaVersion")
            .and_then(JsonValue::as_i64)
            .ok_or_else(|| TapeoutError::new("manifest is missing 'schemaVersion'"))?;
        if version != i64::from(PACKAGE_SCHEMA_VERSION) {
            return Err(TapeoutError(format!(
                "unsupported manifest schema version {version}"
            )));
        }
        let design = object
            .get("design")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| TapeoutError::new("manifest is missing 'design'"))?
            .to_string();
        let files = object
            .get("files")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| TapeoutError::new("manifest is missing 'files'"))?
            .iter()
            .map(|value| {
                let object = match value {
                    JsonValue::Object(object) => object,
                    _ => return Err(TapeoutError::new("manifest file entry is not an object")),
                };
                let field = |key: &str| -> Result<String, TapeoutError> {
                    object
                        .get(key)
                        .and_then(JsonValue::as_str)
                        .map(str::to_string)
                        .ok_or_else(|| {
                            TapeoutError(format!("manifest file entry is missing '{key}'"))
                        })
                };
                let size = object
                    .get("size")
                    .and_then(JsonValue::as_i64)
                    .filter(|size| *size >= 0)
                    .ok_or_else(|| {
                        TapeoutError::new("manifest file entry is missing a non-negative 'size'")
                    })?;
                Ok(ManifestEntry {
                    file: field("file")?,
                    kind: field("kind")?,
                    sha256: field("sha256")?,
                    size: size as u64,
                })
            })
            .collect::<Result<Vec<_>, TapeoutError>>()?;
        Ok(TapeoutManifest { design, files })
    }

    /// Kind of every entry, one per file.
    pub fn kinds(&self) -> BTreeSet<&str> {
        self.files.iter().map(|entry| entry.kind.as_str()).collect()
    }
}

/// Bounded verification summary: the boolean signoff gates plus reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TapeoutSummary {
    pub design: String,
    pub files: usize,
    pub all_hashes_match: bool,
    pub drc_clean: bool,
    pub lvs_matched: bool,
    pub gds_round_trip: bool,
    pub ready: bool,
    /// Short failure reasons, in a fixed order, at most [`MAX_REASONS`].
    pub reasons: Vec<String>,
}

impl TapeoutSummary {
    /// Deterministic JSON rendering of the bounded summary.
    pub fn to_json(&self) -> String {
        let reasons = self
            .reasons
            .iter()
            .map(|reason| format!("\"{}\"", escape(reason)))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"design\":\"{}\",\"files\":{},\"allHashesMatch\":{},\"drcClean\":{},\
\"lvsMatched\":{},\"gdsRoundTrip\":{},\"ready\":{},\"reasons\":[{reasons}]}}",
            escape(&self.design),
            self.files,
            self.all_hashes_match,
            self.drc_clean,
            self.lvs_matched,
            self.gds_round_trip,
            self.ready
        )
    }
}

/// Package directory `.icstudio/tapeout/<design>` (validated, never `.`/`..`).
pub fn package_directory(project: &Path, design: &str) -> Result<PathBuf, TapeoutError> {
    let checked = ProjectNames::component("design", design.to_string())
        .map_err(|error| TapeoutError(error.to_string()))?;
    if checked == "." || checked == ".." {
        return Err(TapeoutError(format!(
            "design name '{checked}' is not a directory name"
        )));
    }
    Ok(project
        .join(crate::STATE_DIRECTORY)
        .join(TAPEOUT_DIRECTORY)
        .join(checked))
}

/// SHA-256 of `bytes` (FIPS 180-4), rendered as 64 lowercase hex characters.
pub fn sha256_hex(bytes: &[u8]) -> String {
    sha256(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// SHA-256 of `bytes` as 32 bytes.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_length = (bytes.len() as u64).wrapping_mul(8);
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());
    for block in message.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, word) in words.iter_mut().enumerate().take(16) {
            let chunk = &block[index * 4..index * 4 + 4];
            *word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choice = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(choice)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

/// `Cargo.lock` found at the project root or under `rust/`.
fn workspace_lock(project: &Path) -> Option<PathBuf> {
    [
        project.join("Cargo.lock"),
        project.join("rust").join("Cargo.lock"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// `models.json`: the locked dependency graph's model version digests.
fn models_artifact(project: &Path) -> Result<TapeoutArtifact, TapeoutError> {
    let text = match workspace_lock(project) {
        Some(lock) => {
            let bytes = std::fs::read(&lock)?;
            let relative = lock
                .strip_prefix(project)
                .unwrap_or(&lock)
                .to_string_lossy()
                .replace('\\', "/");
            format!(
                "{{\"cargoLock\":\"{}\",\"fnv1a64\":\"{}\",\"sha256\":\"{}\"}}\n",
                escape(&relative),
                content_hash(&bytes),
                sha256_hex(&bytes)
            )
        }
        None => "{\"cargoLock\":null,\"fnv1a64\":null,\"sha256\":null}\n".to_string(),
    };
    Ok(TapeoutArtifact::text("models", "models.json", &text))
}

/// Latest persisted report of one kind: the last run id (sorted) with a
/// `report.json` or `result.json`.
fn latest_report(project: &Path, directory: &str) -> Result<Option<Vec<u8>>, TapeoutError> {
    let root = project.join(crate::STATE_DIRECTORY).join(directory);
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let path = entry.path();
        if path.join("report.json").is_file() || path.join("result.json").is_file() {
            runs.push(path);
        }
    }
    runs.sort();
    let Some(run) = runs.pop() else {
        return Ok(None);
    };
    let file = if run.join("report.json").is_file() {
        run.join("report.json")
    } else {
        run.join("result.json")
    };
    Ok(Some(std::fs::read(file)?))
}

/// Collects the package inputs from a project: the stored layout, the latest
/// DRC/LVS/PEX/EM/thermal/reliability reports, and the model versions.
///
/// The EM report is the latest field-PEX result, falling back to the latest
/// 3D FDTD result. The schematic netlist is supplied by the caller as an extra
/// artifact because netlisting belongs to the schematic layer.
pub fn collect(project: &Path, design: &str) -> Result<Vec<TapeoutArtifact>, TapeoutError> {
    // Encoded from the decoded layout: an old snapshot's own bytes can mean
    // something else to a reader that does not know they are from the store.
    let (layout, _) = LayoutStore::read(project, design)?;
    let layout_bytes = write_gds(&layout).map_err(LayoutStoreError::from)?;
    let mut artifacts = vec![TapeoutArtifact::new("layout", "layout.gds", layout_bytes)];
    for (kind, directory) in [
        ("drc", "drc"),
        ("lvs", "lvs"),
        ("pex", "pex"),
        ("thermal", "thermal"),
        ("reliability", "reliability"),
    ] {
        if let Some(bytes) = latest_report(project, directory)? {
            artifacts.push(TapeoutArtifact::new(
                kind,
                format!("reports/{kind}.json"),
                bytes,
            ));
        }
    }
    let em = match latest_report(project, "fieldpex")? {
        Some(bytes) => Some(bytes),
        None => latest_report(project, "em3d")?,
    };
    if let Some(bytes) = em {
        artifacts.push(TapeoutArtifact::new("em", "reports/em.json", bytes));
    }
    artifacts.push(models_artifact(project)?);
    Ok(artifacts)
}

/// Deterministic `README.txt` checklist for the package.
fn render_readme(design: &str, entries: &[ManifestEntry]) -> String {
    let kinds = entries
        .iter()
        .map(|entry| entry.kind.clone())
        .collect::<BTreeSet<_>>();
    let mut out = format!(
        "ICStudio tapeout package: {design}\n\
         manifest schema: {PACKAGE_SCHEMA_VERSION}\n\
         hash algorithm: SHA-256\n\n\
         Files ({total}):\n",
        total = entries.len()
    );
    for entry in entries {
        out.push_str(&format!(
            "  {:<24} {:<12} {:>10} bytes  {}\n",
            entry.file, entry.kind, entry.size, entry.sha256
        ));
    }
    out.push_str("\nSignoff checklist:\n");
    for kind in REQUIRED_KINDS {
        out.push_str(&format!(
            "  [{}] {kind}\n",
            if kinds.contains(kind) { "x" } else { " " }
        ));
    }
    out.push_str(
        "\nVerification gates (tapeout.verify):\n\
         \x20 - every manifest file re-hashes to its recorded SHA-256;\n\
         \x20 - no unlisted file is present;\n\
         \x20 - every required kind above is packaged;\n\
         \x20 - the DRC report has zero violations;\n\
         \x20 - the LVS report is matched;\n\
         \x20 - the packaged GDSII round-trips through the layout reader.\n\n\
         The package is evidence, not a fabrication order: it records the\n\
         checks that ran, and a missing or failing report is a blocker.\n",
    );
    out
}

/// Packages `extras` (usually the schematic netlist) plus the collected
/// project artifacts into `.icstudio/tapeout/<design>/`.
///
/// The package is written to a staging directory and published by one rename;
/// an existing package is replaced. Entries are sorted by file name and the
/// manifest and checklist are pure functions of their content, so two runs
/// over the same inputs are byte-identical.
pub fn package(
    project: &Path,
    design: &str,
    extras: &[TapeoutArtifact],
) -> Result<TapeoutManifest, TapeoutError> {
    let destination = package_directory(project, design)?;
    let mut artifacts = collect(project, design)?;
    artifacts.extend_from_slice(extras);

    let mut seen_files = BTreeSet::new();
    let mut seen_kinds = BTreeSet::new();
    let mut file_entries = Vec::with_capacity(artifacts.len());
    let mut sorted = artifacts;
    sorted.sort_by(|a, b| a.file.cmp(&b.file));
    for artifact in &sorted {
        if !seen_files.insert(artifact.file.clone()) {
            return Err(TapeoutError(format!(
                "duplicate package file '{}'",
                artifact.file
            )));
        }
        if artifact.file == MANIFEST_FILE || artifact.file == README_FILE {
            return Err(TapeoutError(format!(
                "'{}' is reserved by the package",
                artifact.file
            )));
        }
        if !seen_kinds.insert(artifact.kind.clone()) {
            return Err(TapeoutError(format!(
                "duplicate package kind '{}'",
                artifact.kind
            )));
        }
        file_entries.push(ManifestEntry {
            file: artifact.file.clone(),
            kind: artifact.kind.clone(),
            size: artifact.bytes.len() as u64,
            sha256: sha256_hex(&artifact.bytes),
        });
    }
    let manifest = TapeoutManifest {
        design: design.to_string(),
        files: file_entries,
    };

    let parent = destination
        .parent()
        .ok_or_else(|| TapeoutError::new("package path has no parent"))?;
    let staging = parent.join(format!(".staging-{design}"));
    let previous = parent.join(format!(".previous-{design}"));
    std::fs::create_dir_all(parent)?;
    let _ = std::fs::remove_dir_all(&staging);
    let _ = std::fs::remove_dir_all(&previous);
    std::fs::create_dir_all(&staging)?;

    let staged = (|| -> Result<(), TapeoutError> {
        for artifact in &sorted {
            let path = staging.join(&artifact.file);
            if let Some(directory) = path.parent() {
                std::fs::create_dir_all(directory)?;
            }
            std::fs::write(&path, &artifact.bytes)?;
        }
        std::fs::write(
            staging.join(MANIFEST_FILE),
            format!("{}\n", manifest.to_json()),
        )?;
        std::fs::write(
            staging.join(README_FILE),
            render_readme(design, &manifest.files),
        )?;
        Ok(())
    })();
    if let Err(error) = staged {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(error);
    }

    if destination.exists() {
        std::fs::rename(&destination, &previous)?;
    }
    std::fs::rename(&staging, &destination)?;
    let _ = std::fs::remove_dir_all(&previous);
    Ok(manifest)
}

/// Every package-relative file under `root` (sorted).
fn package_files(root: &Path) -> Result<Vec<String>, TapeoutError> {
    fn walk(base: &Path, directory: &Path, files: &mut Vec<String>) -> Result<(), TapeoutError> {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(base, &path, files)?;
            } else {
                let relative = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push(relative);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

fn push_reason(reasons: &mut Vec<String>, reason: String) {
    if reasons.len() < MAX_REASONS {
        reasons.push(reason);
    }
}

/// Verifies a packaged design; see the module documentation for the gates.
pub fn verify(project: &Path, design: &str) -> Result<TapeoutSummary, TapeoutError> {
    let directory = package_directory(project, design)?;
    let manifest_text = std::fs::read_to_string(directory.join(MANIFEST_FILE))?;
    let manifest = TapeoutManifest::from_json(&manifest_text)?;
    if manifest.design != design {
        return Err(TapeoutError(format!(
            "manifest design '{}' does not match requested '{design}'",
            manifest.design
        )));
    }
    let mut reasons = Vec::new();

    let listing = package_files(&directory)?;
    let listed: BTreeSet<&str> = manifest
        .files
        .iter()
        .map(|entry| entry.file.as_str())
        .collect();
    for file in &listing {
        if file != MANIFEST_FILE && file != README_FILE && !listed.contains(file.as_str()) {
            push_reason(&mut reasons, format!("unlisted file: {file}"));
        }
    }
    let mut all_hashes_match = true;
    for entry in &manifest.files {
        let path = directory.join(&entry.file);
        match std::fs::read(&path) {
            Ok(bytes) => {
                if bytes.len() as u64 != entry.size {
                    all_hashes_match = false;
                    push_reason(&mut reasons, format!("size mismatch: {}", entry.file));
                } else if sha256_hex(&bytes) != entry.sha256 {
                    all_hashes_match = false;
                    push_reason(&mut reasons, format!("hash mismatch: {}", entry.file));
                }
            }
            Err(_) => {
                all_hashes_match = false;
                push_reason(&mut reasons, format!("missing file: {}", entry.file));
            }
        }
    }

    let kinds = manifest.kinds();
    for kind in REQUIRED_KINDS {
        if !kinds.contains(kind) {
            push_reason(&mut reasons, format!("missing required kind: {kind}"));
        }
    }

    let entry = |kind: &str| manifest.files.iter().find(|entry| entry.kind == kind);
    let drc_clean = match entry("drc") {
        Some(entry) => match std::fs::read_to_string(directory.join(&entry.file))
            .map_err(TapeoutError::from)
            .and_then(|text| {
                parse(&text).map_err(|error| TapeoutError(format!("invalid DRC report: {error}")))
            }) {
            Ok(report) => match report.get("violations").and_then(JsonValue::as_array) {
                Some([]) => true,
                Some(violations) => {
                    push_reason(
                        &mut reasons,
                        format!("DRC not clean: {} violations", violations.len()),
                    );
                    false
                }
                None => {
                    push_reason(
                        &mut reasons,
                        "DRC report is missing 'violations'".to_string(),
                    );
                    false
                }
            },
            Err(error) => {
                push_reason(&mut reasons, error.0);
                false
            }
        },
        None => false,
    };

    let lvs_matched = match entry("lvs") {
        Some(entry) => match std::fs::read_to_string(directory.join(&entry.file))
            .map_err(TapeoutError::from)
            .and_then(|text| {
                parse(&text).map_err(|error| TapeoutError(format!("invalid LVS report: {error}")))
            }) {
            Ok(report) => match report.get("matched") {
                Some(JsonValue::Bool(true)) => true,
                Some(JsonValue::Bool(false)) => {
                    push_reason(&mut reasons, "LVS not matched".to_string());
                    false
                }
                _ => {
                    push_reason(&mut reasons, "LVS report is missing 'matched'".to_string());
                    false
                }
            },
            Err(error) => {
                push_reason(&mut reasons, error.0);
                false
            }
        },
        None => false,
    };

    let gds_round_trip = match entry("layout") {
        Some(entry) => match std::fs::read(directory.join(&entry.file))
            .map_err(TapeoutError::from)
            .and_then(|bytes| read_gds(&bytes).map_err(TapeoutError::from))
            .and_then(|layout| {
                let rewritten = write_gds(&layout)?;
                Ok((layout, read_gds(&rewritten)?))
            }) {
            Ok((first, second)) if first == second => true,
            Ok(_) => {
                push_reason(
                    &mut reasons,
                    "GDSII round trip changed the layout".to_string(),
                );
                false
            }
            Err(error) => {
                push_reason(
                    &mut reasons,
                    format!("GDSII round trip failed: {}", error.0),
                );
                false
            }
        },
        None => false,
    };

    let ready = all_hashes_match
        && drc_clean
        && lvs_matched
        && gds_round_trip
        && REQUIRED_KINDS.iter().all(|kind| kinds.contains(kind));
    Ok(TapeoutSummary {
        design: design.to_string(),
        files: manifest.files.len(),
        all_hashes_match,
        drc_clean,
        lvs_matched,
        gds_round_trip,
        ready,
        reasons,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_published_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn manifest_round_trips_and_sorts_by_file() {
        let manifest = TapeoutManifest {
            design: "demo".to_string(),
            files: vec![
                ManifestEntry {
                    file: "a.gds".to_string(),
                    kind: "layout".to_string(),
                    size: 3,
                    sha256: sha256_hex(b"abc"),
                },
                ManifestEntry {
                    file: "b.json".to_string(),
                    kind: "drc".to_string(),
                    size: 0,
                    sha256: sha256_hex(b""),
                },
            ],
        };
        let text = manifest.to_json();
        assert_eq!(TapeoutManifest::from_json(&text).unwrap(), manifest);
        assert_eq!(text, manifest.to_json());
        let kinds: Vec<&str> = manifest.kinds().into_iter().collect();
        assert_eq!(kinds, ["drc", "layout"]);
    }

    #[test]
    fn package_directory_rejects_escaping_design_names() {
        let root = Path::new("/tmp/project");
        assert!(package_directory(root, "demo").is_ok());
        for name in ["../escape", "/absolute", "", ".", ".."] {
            assert!(package_directory(root, name).is_err(), "{name}");
        }
    }

    #[test]
    fn malformed_manifests_are_rejected() {
        assert!(TapeoutManifest::from_json("not json").is_err());
        assert!(TapeoutManifest::from_json("{}").is_err());
        assert!(
            TapeoutManifest::from_json("{\"schemaVersion\":9,\"design\":\"d\",\"files\":[]}")
                .is_err()
        );
        assert!(
            TapeoutManifest::from_json(
                "{\"schemaVersion\":1,\"design\":\"d\",\"files\":[{\"file\":\"a\"}]}"
            )
            .is_err()
        );
    }
}
