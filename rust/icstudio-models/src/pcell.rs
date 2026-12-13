//! Deterministic PCell cache and device-model package installation.
//!
//! # PCell cache
//!
//! A [`PcellKey`] names a PCell and its parameters. Its content hash is
//! FNV-1a-64 over a canonical, unambiguous text serialization (sorted
//! parameters, escaped separators), so equal keys hash equally regardless of
//! parameter insertion order and different parameters almost always differ.
//!
//! [`PcellCache`] stores generated layouts as `root/<name>/<hash>.gds` with a
//! timestamp-free `<hash>.meta` JSON record (`hash`, `name`, `parameters`).
//! Entries are written atomically (temporary file plus rename) and memoized in
//! memory. A corrupt or mismatched cache entry is **treated as a miss and
//! regenerated**; if the generator then fails, its error is returned. An
//! invalid generated layout is an error and is never cached.
//!
//! # PCell ABI
//!
//! [`PcellAbi`] is the deterministic parametric-cell interface: a stable name
//! and an evaluation from a string parameter map to a validated [`Layout`].
//! Implementations must produce integer-database-unit geometry and identical
//! output for identical parameters. [`PcellCache::evaluate`] runs a cell
//! through the content-addressed cache and reports whether the layout was a
//! cache hit, so a repeated evaluation never re-runs the generator.
//!
//! # Package manager
//!
//! [`PackageManager`] installs a [`DeviceModelPackage`] as a deterministic
//! directory tree under a root: one text file per model card (sorted by model
//! name), a `package.info` record, and a `manifest.json` listing every file
//! with its FNV-1a-64 hash and byte length. Installation stages the whole tree
//! in a temporary directory and renames it into place. Nothing in the content
//! depends on time, the root path, or directory iteration order, so two roots
//! hold byte-identical installs.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use icstudio_platform::evidence::fnv1a64;
use icstudio_platform::json::{self, JsonValue};
use icstudio_project::{Layout, read_gds, write_gds};

use crate::{DeviceModel, DeviceModelPackage};

/// Manifest file name inside an installed package directory.
const MANIFEST_FILE: &str = "manifest.json";
/// Package metadata file name.
const PACKAGE_INFO_FILE: &str = "package.info";

// ---------------------------------------------------------------------------
// PCell keys
// ---------------------------------------------------------------------------

/// Identity of one PCell instance: a name and a parameter map.
///
/// Parameters are a [`BTreeMap`], so two keys with the same entries are equal
/// and serialize identically no matter how they were built.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PcellKey {
    pub name: String,
    pub parameters: BTreeMap<String, String>,
}

impl PcellKey {
    /// A key with a name and no parameters.
    pub fn new(name: impl Into<String>) -> Self {
        PcellKey {
            name: name.into(),
            parameters: BTreeMap::new(),
        }
    }

    /// A key with the given parameters.
    pub fn with_parameters(
        name: impl Into<String>,
        parameters: impl IntoIterator<Item = (String, String)>,
    ) -> Self {
        PcellKey {
            name: name.into(),
            parameters: parameters.into_iter().collect(),
        }
    }

    /// Canonical text used for hashing: the escaped name, then one
    /// `escaped-key <TAB> escaped-value` line per parameter in sorted order.
    ///
    /// Backslashes, tabs, and line breaks are escaped, so the encoding is
    /// unambiguous.
    pub fn canonical_text(&self) -> String {
        let mut text = String::new();
        text.push_str("pcell\t");
        text.push_str(&escape_field(&self.name));
        text.push('\n');
        for (name, value) in &self.parameters {
            text.push_str(&escape_field(name));
            text.push('\t');
            text.push_str(&escape_field(value));
            text.push('\n');
        }
        text
    }

    /// FNV-1a-64 of [`Self::canonical_text`], as 16 lowercase hex digits.
    pub fn content_hash(&self) -> String {
        fnv1a64(self.canonical_text().as_bytes())
    }
}

/// Escapes a field so tabs, line breaks, and backslashes cannot collide with
/// the record separators of the canonical serialization.
fn escape_field(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '\t' => output.push_str("\\t"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            other => output.push(other),
        }
    }
    output
}

// ---------------------------------------------------------------------------
// PCell ABI
// ---------------------------------------------------------------------------

/// Error raised by a PCell evaluation or by the PCell cache.
///
/// `pcell` names the cell that rejected the request and `parameter` names the
/// offending parameter when the failure is parameter-specific, so callers can
/// report exactly which input was wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcellError {
    /// Name of the PCell (or of the requested entry) that failed.
    pub pcell: String,
    /// Offending parameter, when the failure concerns one.
    pub parameter: Option<String>,
    /// Human-readable description.
    pub message: String,
}

impl PcellError {
    /// A non-parameter-specific error.
    pub fn new(pcell: impl Into<String>, message: impl Into<String>) -> Self {
        PcellError {
            pcell: pcell.into(),
            parameter: None,
            message: message.into(),
        }
    }

    /// A required parameter was not supplied.
    pub fn missing(pcell: impl Into<String>, parameter: impl Into<String>) -> Self {
        let parameter = parameter.into();
        PcellError {
            pcell: pcell.into(),
            message: format!("required parameter '{parameter}' is missing"),
            parameter: Some(parameter),
        }
    }

    /// A parameter was supplied but is unknown or has an unusable value.
    pub fn invalid(
        pcell: impl Into<String>,
        parameter: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        PcellError {
            pcell: pcell.into(),
            parameter: Some(parameter.into()),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for PcellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.parameter {
            Some(parameter) => write!(
                f,
                "PCell '{}', parameter '{parameter}': {}",
                self.pcell, self.message
            ),
            None => write!(f, "PCell '{}': {}", self.pcell, self.message),
        }
    }
}

impl std::error::Error for PcellError {}

/// Deterministic parametric cell.
///
/// Implementations generate layout geometry in integer database units and
/// must be pure: the same parameter map always yields an equal [`Layout`].
/// Parameter names and values are strings so a cell can be keyed, cached, and
/// serialized without a shared parameter schema; each cell documents the
/// parameters it accepts and rejects unknown or malformed ones by name.
pub trait PcellAbi {
    /// Stable cell name, used for registry lookup and as the cache name.
    fn name(&self) -> &str;

    /// Evaluates the cell for `parameters`.
    ///
    /// Returns a validated layout on success and a [`PcellError`] naming the
    /// offending parameter on failure.
    fn evaluate(&self, parameters: &BTreeMap<String, String>) -> Result<Layout, PcellError>;
}

/// A name usable as one directory component: non-empty, not `.`/`..`, no
/// separators or control characters.
fn validate_component(kind: &str, name: &str) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name
            .chars()
            .any(|character| matches!(character, '/' | '\\') || character.is_control())
    {
        return Err(format!("{kind} '{name}' is not a safe path component"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// PCell cache
// ---------------------------------------------------------------------------

/// Content-addressed cache of generated PCell layouts with in-memory
/// memoization.
#[derive(Debug)]
pub struct PcellCache {
    root: PathBuf,
    entries: HashMap<String, Layout>,
}

impl PcellCache {
    /// A cache rooted at `root`; directories are created on first write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        PcellCache {
            root: root.into(),
            entries: HashMap::new(),
        }
    }

    /// Cache root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Number of layouts memoized in memory.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when nothing is memoized in memory.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the cached layout for `key`, or runs `generator` and stores its
    /// result.
    ///
    /// The boolean is `true` when the layout came from the cache (memory or
    /// disk) and `false` when it was generated by this call.
    pub fn get_or_generate(
        &mut self,
        key: &PcellKey,
        generator: impl FnOnce(&PcellKey) -> Result<Layout, String>,
    ) -> Result<(Layout, bool), String> {
        self.get_or_generate_with(key, generator, |message| message)
    }

    /// Evaluates `cell` for `parameters` through the cache.
    ///
    /// The cache key is the cell name plus the parameter map, so a changed
    /// parameter always misses and a repeated evaluation hits. The boolean is
    /// `true` when the layout came from the cache; on a hit the cell's
    /// [`PcellAbi::evaluate`] is not called at all.
    pub fn evaluate(
        &mut self,
        cell: &dyn PcellAbi,
        parameters: &BTreeMap<String, String>,
    ) -> Result<(Layout, bool), PcellError> {
        let key = PcellKey {
            name: cell.name().to_string(),
            parameters: parameters.clone(),
        };
        let name = cell.name().to_string();
        self.get_or_generate_with(
            &key,
            |_| cell.evaluate(parameters),
            move |message| PcellError::new(name.clone(), message),
        )
    }

    /// Shared cache path, generic over the error type: the generator's error
    /// is returned unchanged and cache I/O errors are converted with `wrap`.
    fn get_or_generate_with<E>(
        &mut self,
        key: &PcellKey,
        generator: impl FnOnce(&PcellKey) -> Result<Layout, E>,
        wrap: impl Fn(String) -> E,
    ) -> Result<(Layout, bool), E> {
        validate_component("PCell name", &key.name).map_err(&wrap)?;
        let hash = key.content_hash();
        if let Some(layout) = self.entries.get(&hash) {
            return Ok((layout.clone(), true));
        }
        let directory = self.root.join(&key.name);
        let gds_path = directory.join(format!("{hash}.gds"));
        let meta_path = directory.join(format!("{hash}.meta"));
        if let Some(layout) = read_cached(&gds_path, &meta_path, key, &hash).map_err(&wrap)? {
            self.entries.insert(hash, layout.clone());
            return Ok((layout, true));
        }

        let layout = generator(key)?;
        layout
            .validate()
            .map_err(|error| wrap(format!("generated PCell layout is invalid: {error}")))?;
        fs::create_dir_all(&directory)
            .map_err(|error| wrap(format!("cannot create cache directory: {error}")))?;
        let gds = write_gds(&layout).map_err(|error| wrap(error.to_string()))?;
        write_atomic(&gds_path, &gds).map_err(&wrap)?;
        write_atomic(&meta_path, meta_json(key, &hash).as_bytes()).map_err(&wrap)?;
        self.entries.insert(hash, layout.clone());
        Ok((layout, false))
    }
}

/// Reads a cache entry, returning `None` when it is absent or unusable.
///
/// A metadata record that does not describe `key`, or GDS bytes that do not
/// decode, are treated exactly like a miss so the caller regenerates them.
fn read_cached(
    gds_path: &Path,
    meta_path: &Path,
    key: &PcellKey,
    hash: &str,
) -> Result<Option<Layout>, String> {
    if !gds_path.is_file() || !meta_path.is_file() {
        return Ok(None);
    }
    let meta = match fs::read_to_string(meta_path) {
        Ok(meta) => meta,
        Err(_) => return Ok(None),
    };
    if !meta_matches(&meta, key, hash) {
        return Ok(None);
    }
    let bytes = match fs::read(gds_path) {
        Ok(bytes) => bytes,
        Err(_) => return Ok(None),
    };
    match read_gds(&bytes) {
        Ok(layout) => Ok(Some(layout)),
        Err(_) => Ok(None),
    }
}

/// The timestamp-free metadata record of one cache entry.
fn meta_json(key: &PcellKey, hash: &str) -> String {
    let parameters = key
        .parameters
        .iter()
        .map(|(name, value)| format!("\"{}\":\"{}\"", json::escape(name), json::escape(value)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"hash\":\"{hash}\",\"name\":\"{}\",\"parameters\":{{{parameters}}}}}",
        json::escape(&key.name)
    )
}

/// Whether a metadata record describes exactly `key` at `hash`.
fn meta_matches(meta: &str, key: &PcellKey, hash: &str) -> bool {
    let Ok(value) = json::parse(meta) else {
        return false;
    };
    if value.get("hash").and_then(JsonValue::as_str) != Some(hash) {
        return false;
    }
    if value.get("name").and_then(JsonValue::as_str) != Some(key.name.as_str()) {
        return false;
    }
    let Some(JsonValue::Object(object)) = value.get("parameters") else {
        return false;
    };
    let mut parameters = BTreeMap::new();
    for (name, value) in object.iter() {
        let Some(text) = value.as_str() else {
            return false;
        };
        parameters.insert(name.to_string(), text.to_string());
    }
    parameters == key.parameters
}

/// Writes `bytes` to a process-unique temporary sibling and renames it over
/// `path`, so readers never observe a partially written file.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&temporary, bytes)
        .map_err(|error| format!("cannot write '{}': {error}", temporary.display()))?;
    fs::rename(&temporary, path).map_err(|error| {
        let _ = fs::remove_file(&temporary);
        format!("cannot replace '{}': {error}", path.display())
    })
}

// ---------------------------------------------------------------------------
// Package manager
// ---------------------------------------------------------------------------

/// One file of an installed package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageFile {
    /// Path relative to the package directory, with `/` separators.
    pub path: String,
    /// FNV-1a-64 of the file bytes, 16 lowercase hex digits.
    pub hash: String,
    /// File length in bytes.
    pub length: u64,
}

/// Deterministic manifest of one installed device-model package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageManifest {
    /// Package name, as declared by the [`DeviceModelPackage`].
    pub package: String,
    /// Installed files sorted by path.
    pub files: Vec<PackageFile>,
}

/// Installs device-model packages as deterministic directory trees.
#[derive(Debug)]
pub struct PackageManager {
    root: PathBuf,
}

impl PackageManager {
    /// A manager rooted at `root`; directories are created on first install.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        PackageManager { root: root.into() }
    }

    /// Installation root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Installs `package` and returns its manifest.
    ///
    /// # Panics
    ///
    /// Panics when the filesystem cannot be written. [`Self::try_install`] is
    /// the same operation with an error return.
    pub fn install(&self, package: &DeviceModelPackage) -> PackageManifest {
        self.try_install(package)
            .unwrap_or_else(|error| panic!("package install failed: {error}"))
    }

    /// Installs `package`, reporting filesystem failures.
    ///
    /// The package directory is replaced when it already exists: the new tree
    /// is staged completely, the old directory is renamed aside, the staged
    /// tree is renamed into place, and only then is the old one deleted.
    pub fn try_install(&self, package: &DeviceModelPackage) -> Result<PackageManifest, String> {
        let files = package_files(package);
        let manifest = PackageManifest {
            package: package.name.clone(),
            files: files
                .iter()
                .map(|(path, bytes)| PackageFile {
                    path: path.clone(),
                    hash: fnv1a64(bytes),
                    length: bytes.len() as u64,
                })
                .collect(),
        };
        let manifest_text = manifest_json(&manifest);

        let staging = self.root.join(format!(".staging-{}", std::process::id()));
        if staging.exists() {
            fs::remove_dir_all(&staging)
                .map_err(|error| format!("cannot clear staging directory: {error}"))?;
        }
        fs::create_dir_all(&staging)
            .map_err(|error| format!("cannot create staging directory: {error}"))?;
        let write_all = || -> Result<(), String> {
            for (path, bytes) in &files {
                let target = staging.join(path);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|error| {
                        format!("cannot create '{}': {error}", parent.display())
                    })?;
                }
                fs::write(&target, bytes)
                    .map_err(|error| format!("cannot write '{}': {error}", target.display()))?;
            }
            fs::write(staging.join(MANIFEST_FILE), manifest_text.as_bytes())
                .map_err(|error| format!("cannot write package manifest: {error}"))
        };
        if let Err(error) = write_all() {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }

        let destination = self.root.join(sanitize_component(&manifest.package));
        place(&staging, &destination)?;
        Ok(manifest)
    }

    /// Re-checks an installed package against `manifest`: the stored manifest
    /// must equal it, the file set must match exactly, and every file's length
    /// and hash must match.
    pub fn verify(&self, manifest: &PackageManifest) -> Result<(), String> {
        let directory = self.root.join(sanitize_component(&manifest.package));
        let stored_text = fs::read_to_string(directory.join(MANIFEST_FILE))
            .map_err(|error| format!("cannot read installed manifest: {error}"))?;
        let stored = parse_manifest(&stored_text)?;
        if &stored != manifest {
            return Err(format!(
                "installed manifest of '{}' differs from the given one",
                manifest.package
            ));
        }

        let mut on_disk = Vec::new();
        collect_files(&directory, &directory, &mut on_disk)?;
        on_disk.retain(|path| path != MANIFEST_FILE);
        on_disk.sort();
        let listed: Vec<String> = manifest
            .files
            .iter()
            .map(|file| file.path.clone())
            .collect();
        if on_disk != listed {
            return Err(format!(
                "installed files of '{}' differ from the manifest",
                manifest.package
            ));
        }

        for file in &manifest.files {
            let bytes = fs::read(directory.join(&file.path))
                .map_err(|error| format!("cannot read '{}': {error}", file.path))?;
            if bytes.len() as u64 != file.length {
                return Err(format!(
                    "'{}' has length {}, expected {}",
                    file.path,
                    bytes.len(),
                    file.length
                ));
            }
            let hash = fnv1a64(&bytes);
            if hash != file.hash {
                return Err(format!(
                    "'{}' has hash {hash}, expected {}",
                    file.path, file.hash
                ));
            }
        }
        Ok(())
    }

    /// Every installed manifest, sorted by package name.
    ///
    /// Directories without a readable, parseable manifest are skipped.
    pub fn list(&self) -> Vec<PackageManifest> {
        let mut manifests = Vec::new();
        let Ok(entries) = fs::read_dir(&self.root) else {
            return manifests;
        };
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path().join(MANIFEST_FILE)) else {
                continue;
            };
            if let Ok(manifest) = parse_manifest(&text) {
                manifests.push(manifest);
            }
        }
        manifests.sort_by(|left, right| left.package.cmp(&right.package));
        manifests
    }
}

/// The deterministic file set of a package: one model file per card plus the
/// package info record, keyed by relative path in sorted order.
fn package_files(package: &DeviceModelPackage) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for (index, (name, model)) in package.models.iter().enumerate() {
        let path = format!("models/{:03}-{}.model", index + 1, sanitize_component(name));
        files.insert(path, model_text(name, model).into_bytes());
    }
    let info = format!(
        "name\t{}\nqualified\t{}\nmodels\t{}\n",
        escape_field(&package.name),
        package.qualified,
        package.models.len()
    );
    files.insert(PACKAGE_INFO_FILE.to_string(), info.into_bytes());
    files
}

/// Canonical text of one model card: every field on its own
/// `name <TAB> value` line, in struct-declaration order, with
/// shortest-round-trip float formatting. Scalar fields are emitted
/// unconditionally, including at their defaults, so two cards that
/// differ in any scalar field never share an installed text or hash.
/// The `Option` flicker overrides are presence-keyed: `None` emits no
/// line (mirroring the fall back to the analysis-global value) and
/// `Some(v)` emits its line, including `Some(0.0)`. Keys are this
/// file's existing lower-case install tokens: the parser/SPICE
/// spellings `KT1`/`UTE`/`KF`/`AF`/`COX`/`CGSO`/`CGDO`/`CJ`/`PB` appear
/// as `kt1`/`ute`/`kf`/`af`/`cox`/`cgso`/`cgdo`/`cj`/`pb`, matching the
/// existing `vto`/`kp`/`temperature_k` tokens, and `junction_length`
/// (which has no parser token) uses its field name, as in the
/// `JUNCTION_LENGTH` label in `Bsim4Subset::validate`, lower-cased.
/// There is no decoder for this text -- installation is write-only --
/// so these tokens need not be accepted by the strict Level-1
/// `.model` parser.
fn model_text(name: &str, model: &DeviceModel) -> String {
    let mut text = format!("name\t{}\nfamily\t{}\n", escape_field(name), model.family());
    match model {
        DeviceModel::Level1(card) => {
            let kind = match card.kind {
                crate::MosfetKind::Nmos => "nmos",
                crate::MosfetKind::Pmos => "pmos",
            };
            text.push_str(&format!("kind\t{kind}\n"));
            text.push_str(&format!("vto\t{}\n", card.vto));
            text.push_str(&format!("kp\t{}\n", card.kp));
            text.push_str(&format!("lambda\t{}\n", card.lambda));
            text.push_str(&format!("gamma\t{}\n", card.gamma));
            text.push_str(&format!("phi\t{}\n", card.phi));
            text.push_str(&format!("cox\t{}\n", card.cox));
            text.push_str(&format!("cgso\t{}\n", card.cgso));
            text.push_str(&format!("cgdo\t{}\n", card.cgdo));
            text.push_str(&format!("cj\t{}\n", card.cj));
            text.push_str(&format!("pb\t{}\n", card.pb));
            text.push_str(&format!("junction_length\t{}\n", card.junction_length));
            text.push_str(&format!("kt1\t{}\n", card.kt1));
            text.push_str(&format!("ute\t{}\n", card.ute));
            if let Some(kf) = card.flicker_kf {
                text.push_str(&format!("kf\t{kf}\n"));
            }
            if let Some(af) = card.flicker_af {
                text.push_str(&format!("af\t{af}\n"));
            }
        }
        DeviceModel::Bsim4(card) => {
            text.push_str(&format!("vth0\t{}\n", card.vth0));
            text.push_str(&format!("k1\t{}\n", card.k1));
            text.push_str(&format!("eta0\t{}\n", card.eta0));
            text.push_str(&format!("nfactor\t{}\n", card.nfactor));
            text.push_str(&format!("u0\t{}\n", card.u0));
            text.push_str(&format!("vsat\t{}\n", card.vsat));
            text.push_str(&format!("lambda\t{}\n", card.lambda));
            text.push_str(&format!("width\t{}\n", card.width));
            text.push_str(&format!("length\t{}\n", card.length));
            text.push_str(&format!("toxe\t{}\n", card.toxe));
            text.push_str(&format!("phi\t{}\n", card.phi));
            text.push_str(&format!("temperature_k\t{}\n", card.temperature_k));
            text.push_str(&format!("kt1\t{}\n", card.kt1));
            text.push_str(&format!("ute\t{}\n", card.ute));
            text.push_str(&format!("ua\t{}\n", card.ua));
            text.push_str(&format!("rds\t{}\n", card.rds));
            text.push_str(&format!("cgso\t{}\n", card.cgso));
            text.push_str(&format!("cgdo\t{}\n", card.cgdo));
            text.push_str(&format!("cj\t{}\n", card.cj));
            text.push_str(&format!("pb\t{}\n", card.pb));
            text.push_str(&format!("junction_length\t{}\n", card.junction_length));
            if let Some(kf) = card.flicker_kf {
                text.push_str(&format!("kf\t{kf}\n"));
            }
            if let Some(af) = card.flicker_af {
                text.push_str(&format!("af\t{af}\n"));
            }
        }
        DeviceModel::Diode(card) => {
            text.push_str(&format!(
                "saturation_current\t{}\n",
                card.saturation_current
            ));
            text.push_str(&format!("emission\t{}\n", card.emission));
            text.push_str(&format!("thermal_voltage\t{}\n", card.thermal_voltage));
            text.push_str(&format!("xti\t{}\n", card.xti));
            // Completeness fields are presence-keyed: emitted only
            // when non-default, so historical default cards keep
            // byte-identical install text.
            for (key, value) in [
                ("rs", card.rs),
                ("cjo", card.cjo),
                ("m", card.m),
                ("pb", card.pb),
                ("tt", card.tt),
                ("bv", card.bv),
                ("ibv", card.ibv),
            ] {
                if value != 0.0 {
                    text.push_str(&format!("{key}\t{value}\n"));
                }
            }
        }
    }
    text
}

/// A filesystem-safe component: ASCII alphanumerics, `-`, `_`, and `.` are
/// kept; everything else becomes `_`.
fn sanitize_component(name: &str) -> String {
    let mut output = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.') {
            output.push(character);
        } else {
            output.push('_');
        }
    }
    if output.is_empty() || output == "." || output == ".." {
        output.insert(0, '_');
    }
    output
}

/// Canonical manifest JSON with alphabetically ordered members.
fn manifest_json(manifest: &PackageManifest) -> String {
    let files = manifest
        .files
        .iter()
        .map(|file| {
            format!(
                "{{\"hash\":\"{}\",\"length\":{},\"path\":\"{}\"}}",
                file.hash,
                file.length,
                json::escape(&file.path)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"files\":[{files}],\"package\":\"{}\"}}",
        json::escape(&manifest.package)
    )
}

/// Parses a manifest, rejecting unsafe relative paths.
fn parse_manifest(text: &str) -> Result<PackageManifest, String> {
    let value = json::parse(text).map_err(|error| error.0)?;
    let package = value
        .get("package")
        .and_then(JsonValue::as_str)
        .ok_or("manifest has no package name")?
        .to_string();
    let files = value
        .get("files")
        .and_then(JsonValue::as_array)
        .ok_or("manifest has no file list")?;
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        let path = file
            .get("path")
            .and_then(JsonValue::as_str)
            .ok_or("manifest file has no path")?
            .to_string();
        if path.is_empty()
            || path.starts_with('/')
            || path
                .split('/')
                .any(|component| component == ".." || component == ".")
        {
            return Err(format!(
                "manifest path '{path}' is not a safe relative path"
            ));
        }
        let hash = file
            .get("hash")
            .and_then(JsonValue::as_str)
            .ok_or("manifest file has no hash")?
            .to_string();
        let length = file
            .get("length")
            .and_then(JsonValue::as_i64)
            .filter(|length| *length >= 0)
            .ok_or("manifest file has no valid length")? as u64;
        entries.push(PackageFile { path, hash, length });
    }
    Ok(PackageManifest {
        package,
        files: entries,
    })
}

/// Moves a staged tree into place, keeping the old tree until the new one is
/// installed.
fn place(staging: &Path, destination: &Path) -> Result<(), String> {
    let backup = destination.with_extension(format!("old-{}", std::process::id()));
    if backup.exists() {
        let _ = fs::remove_dir_all(&backup);
    }
    let had_previous = destination.exists();
    if had_previous {
        fs::rename(destination, &backup)
            .map_err(|error| format!("cannot move old package aside: {error}"))?;
    }
    match fs::rename(staging, destination) {
        Ok(()) => {
            if had_previous {
                let _ = fs::remove_dir_all(&backup);
            }
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_dir_all(staging);
            if had_previous {
                let _ = fs::rename(&backup, destination);
            }
            Err(format!("cannot move package into place: {error}"))
        }
    }
}

/// Collects every file below `directory` as a `/`-separated relative path.
fn collect_files(root: &Path, directory: &Path, files: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(directory)
        .map_err(|error| format!("cannot list '{}': {error}", directory.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("cannot list directory: {error}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, files)?;
        } else {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| format!("path outside package: {error}"))?;
            let mut text = String::new();
            for component in relative.components() {
                if !text.is_empty() {
                    text.push('/');
                }
                text.push_str(&component.as_os_str().to_string_lossy());
            }
            files.push(text);
        }
    }
    Ok(())
}
