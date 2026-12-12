//! Deterministic on-disk PDK data packs.
//!
//! A [`PdkPack`] groups one [`Technology`] with primitive device definitions
//! and model-card references. Packs are plain directories so that open PDK
//! data (for example Sky130 or GF180 layer maps, device definitions, and model
//! cards) can be shipped as separately versioned external data with their own
//! notices, never vendored into this MIT repository.
//!
//! # Layout
//!
//! ```text
//! <root>/
//!   pdk.toml            manifest: name, version, qualified flag, file hashes
//!   technology.pdk      PdkCodec text (layers, GDS mapping, technology models)
//!   devices.pdk         line-oriented primitive device definitions
//!   models/<name>.spice model cards
//! ```
//!
//! The manifest is a strict TOML subset:
//!
//! ```toml
//! format = "icstudio-pdk-pack"
//! format_version = 2
//! name = "sky130_style"
//! version = "0.1.0"
//! qualified = false
//!
//! [[file]]
//! path = "technology.pdk"
//! fnv1a64 = "0123456789abcdef"
//! ```
//!
//! Every payload file is listed with its FNV-1a-64 hash; [`PdkPack::save`]
//! computes the hashes from the exact bytes it writes and [`PdkPack::load`]
//! re-verifies them, rejects unlisted/extra files, path traversal, symlinks,
//! and malformed records. Nothing embeds a timestamp, so identical packs
//! produce identical bytes.
//!
//! # Devices
//!
//! `devices.pdk` starts with a versioned header, followed by one record
//! per device (TAB-separated, fields escaped like [`PdkCodec`]).
//!
//! Pack format version 2 (written by [`PdkPack::save`]) pairs a manifest
//! `format_version = 2` with a `ICSTUDIO_PDK_DEVICES<TAB>2` header:
//!
//! ```text
//! device NAME KIND MODEL TERMINAL_COUNT (TERMINAL DIRECTION)...
//!        PARAMETER_COUNT (PARAMETER_NAME PARAMETER_VALUE)...
//!        PARAMETER_DEF_COUNT PARAMETER_DEF...
//! ```
//!
//! Each parameter definition mirrors the schematic codec's `paramdef`
//! fields, with an explicit value count so definitions can be packed
//! inline in one device record:
//!
//! ```text
//! NAME TYPE MIN|- MAX|- visible|hidden VALUE_COUNT VALUES...
//! ```
//!
//! `TYPE` is `token|integer|number|enum`, `-` spells an absent bound,
//! and `min`/`max` bounds are persisted as exact strings parsed only at
//! validation time (see `ParameterDef::validate` / `check_value` in
//! `crate::parameter` for the minima/maxima semantics).
//!
//! Pack format version 1 is read for compatibility, and only in the
//! matched pair (manifest 1, devices 1): its record is
//! `device NAME KIND MODEL TERMINAL_COUNT TERMINAL... PARAMETER_COUNT ...`
//! with no directions and no parameter definitions. On load, directions
//! are backfilled with [`crate::default_direction`] (MOSFET `d`/`s`
//! bidirectional, `g` input, other MOSFET terminals passive; two-terminal
//! devices passive) and `parameter_defs` is empty. Mixed pairs
//! (manifest 1 with devices 2, or manifest 2 with devices 1) are rejected
//! by name, as are unknown direction tokens and trailing fields. Saving
//! any pack always writes version 2 and recomputes the manifest hashes.
//! Resistor/capacitor scaffolds carry no parameter definitions pending a
//! value-semantics decision; see the `crate::device` module docs.
//!
//! # Model cards
//!
//! Model card files begin with two header lines that carry the reference
//! identity; any following SPICE text is ignored by the reader:
//!
//! ```text
//! * model: nmos
//! * kind: nmos
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::device::PrimitiveDeviceKind;
use crate::{
    DevicePackage, ModelReference, ParameterDef, ParameterType, PdkCodec, PdkError,
    PrimitiveDevice, PrimitiveTerminal, Technology, TerminalDirection, default_direction,
    escape_field, invalid, unescape_field, validate_identifier,
};

/// Manifest file name inside a pack root.
pub const MANIFEST_FILE_NAME: &str = "pdk.toml";
/// Technology metadata file name inside a pack root.
pub const TECHNOLOGY_FILE_NAME: &str = "technology.pdk";
/// Device definition file name inside a pack root.
pub const DEVICES_FILE_NAME: &str = "devices.pdk";

const PACK_FORMAT: &str = "icstudio-pdk-pack";
/// Written pack format version. Version 1 packs remain readable (paired
/// with a version-1 devices file; see module docs).
const PACK_FORMAT_VERSION: u64 = 2;
const DEVICES_MAGIC: &str = "ICSTUDIO_PDK_DEVICES";
const MODEL_NAME_HEADER: &str = "* model: ";
const MODEL_KIND_HEADER: &str = "* kind: ";
const MAX_RECORD_COUNT: usize = 1_000_000;

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// A versioned PDK data pack: one technology, its primitive devices, and the
/// model cards they reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdkPack {
    /// Unique pack name; also the registry key.
    pub name: String,
    /// Pack version string, for example `"0.1.0"`.
    pub version: String,
    /// Layer-purpose metadata, GDS mapping, and technology model references.
    pub technology: Technology,
    /// Devices sorted by name when read from or written to disk.
    pub devices: Vec<PrimitiveDevice>,
    /// Model-card references sorted by name when read from or written to disk.
    pub models: Vec<ModelReference>,
    /// Whether the pack has been qualified against a real PDK.
    pub qualified: bool,
}

impl PdkPack {
    /// Re-validates every invariant: non-empty name/version, technology
    /// consistency, unique device and model names, safe and non-overlapping
    /// model paths, and that every device model is declared by the pack or by
    /// the technology.
    pub fn validate(&self) -> Result<(), PdkError> {
        validate_pack_name(&self.name)?;
        validate_identifier("PDK pack version", &self.version)?;
        self.technology.validate()?;

        let mut device_names = BTreeSet::new();
        for device in &self.devices {
            device.validate()?;
            if !device_names.insert(device.name.as_str()) {
                return Err(invalid(format!("duplicate device name '{}'", device.name)));
            }
        }

        let mut model_names = BTreeSet::new();
        let mut model_paths = BTreeSet::new();
        for model in &self.models {
            validate_file_stem("model", &model.name)?;
            validate_identifier("model kind", &model.kind)?;
            validate_pack_path(&model.relative_path)?;
            if !model_names.insert(model.name.as_str()) {
                return Err(invalid(format!("duplicate model name '{}'", model.name)));
            }
            if !model_paths.insert(model.relative_path.as_str()) {
                return Err(invalid(format!(
                    "duplicate model file path '{}'",
                    model.relative_path
                )));
            }
            if is_reserved_path(&model.relative_path) {
                return Err(invalid(format!(
                    "model '{}' uses reserved pack path '{}'",
                    model.name, model.relative_path
                )));
            }
        }
        for path in &model_paths {
            for other in &model_paths {
                if path != other && other.starts_with(&format!("{path}/")) {
                    return Err(invalid(format!(
                        "model file path '{path}' conflicts with '{other}'"
                    )));
                }
            }
        }

        for device in &self.devices {
            if !model_names.contains(device.model.as_str())
                && !self.technology.models().contains_key(&device.model)
            {
                return Err(invalid(format!(
                    "device '{}' references unknown model '{}'",
                    device.name, device.model
                )));
            }
        }
        Ok(())
    }

    /// Writes the pack under `root` through a staging directory and an atomic
    /// rename. The root must not already exist. Manifest hashes are computed
    /// from the exact bytes written.
    pub fn save(root: &Path, pack: &PdkPack) -> Result<(), PdkError> {
        pack.validate()?;
        if std::fs::symlink_metadata(root).is_ok() {
            return Err(invalid(format!(
                "PDK pack root already exists: '{}'",
                root.display()
            )));
        }
        if let Some(parent) = root.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| io_error("create PDK pack parent directory", parent, error))?;
        }

        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        files.insert(
            TECHNOLOGY_FILE_NAME.to_string(),
            PdkCodec::serialize(&pack.technology)?.into_bytes(),
        );
        files.insert(
            DEVICES_FILE_NAME.to_string(),
            serialize_devices(&pack.devices).into_bytes(),
        );
        for model in &pack.models {
            files.insert(model.relative_path.clone(), model_card(model).into_bytes());
        }

        let manifest = Manifest {
            format_version: PACK_FORMAT_VERSION,
            name: pack.name.clone(),
            version: pack.version.clone(),
            qualified: pack.qualified,
            files: files
                .iter()
                .map(|(path, bytes)| ManifestFile {
                    path: path.clone(),
                    hash: fnv1a64(bytes),
                })
                .collect(),
        };
        let manifest_text = manifest.serialize();

        let staging = staging_path(root)?;
        std::fs::create_dir(&staging)
            .map_err(|error| io_error("create PDK pack staging directory", &staging, error))?;

        let outcome = write_staged(&staging, &files, &manifest_text).and_then(|()| {
            std::fs::rename(&staging, root)
                .map_err(|error| io_error("rename PDK pack into place", root, error))
        });
        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        outcome
    }

    /// Reads and fully verifies the pack under `root`.
    pub fn load(root: &Path) -> Result<Self, PdkError> {
        let manifest_path = root.join(MANIFEST_FILE_NAME);
        match std::fs::symlink_metadata(&manifest_path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(invalid(format!(
                    "PDK pack manifest '{}' must not be a symlink",
                    manifest_path.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error("inspect PDK pack manifest", &manifest_path, error));
            }
        }
        let manifest_text = std::fs::read_to_string(&manifest_path)
            .map_err(|error| io_error("read PDK pack manifest", &manifest_path, error))?;
        let manifest = Manifest::parse(&manifest_text)?;

        let mut listed: BTreeMap<String, u64> = BTreeMap::new();
        for file in &manifest.files {
            validate_pack_path(&file.path)?;
            if file.path == MANIFEST_FILE_NAME {
                return Err(invalid(
                    "PDK pack manifest must not list itself".to_string(),
                ));
            }
            if listed.insert(file.path.clone(), file.hash).is_some() {
                return Err(invalid(format!(
                    "duplicate PDK pack file '{}' in manifest",
                    file.path
                )));
            }
        }

        let on_disk = collect_files(root)?;
        let mut contents: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (path, expected) in &listed {
            if !on_disk.contains(path) {
                return Err(invalid(format!("PDK pack file '{path}' is missing")));
            }
            let full = root.join(path);
            let bytes = std::fs::read(&full)
                .map_err(|error| io_error("read PDK pack file", &full, error))?;
            let actual = fnv1a64(&bytes);
            if actual != *expected {
                return Err(invalid(format!(
                    "PDK pack file '{path}' hash mismatch: expected {expected:016x}, found {actual:016x}"
                )));
            }
            contents.insert(path.clone(), bytes);
        }
        for path in &on_disk {
            if path != MANIFEST_FILE_NAME && !listed.contains_key(path) {
                return Err(invalid(format!("PDK pack contains unlisted file '{path}'")));
            }
        }

        let technology_text = utf8(
            required_file(&contents, TECHNOLOGY_FILE_NAME)?,
            TECHNOLOGY_FILE_NAME,
        )?;
        let technology = PdkCodec::deserialize(technology_text)?;
        let devices_text = utf8(
            required_file(&contents, DEVICES_FILE_NAME)?,
            DEVICES_FILE_NAME,
        )?;
        let devices = parse_devices(devices_text, manifest.format_version)?;

        let mut models = Vec::new();
        for (path, bytes) in &contents {
            if path == TECHNOLOGY_FILE_NAME || path == DEVICES_FILE_NAME {
                continue;
            }
            models.push(parse_model_card(utf8(bytes, path)?, path)?);
        }
        models.sort_by(|left, right| left.name.cmp(&right.name));

        let mut expected: BTreeSet<String> = BTreeSet::from([
            TECHNOLOGY_FILE_NAME.to_string(),
            DEVICES_FILE_NAME.to_string(),
        ]);
        for model in &models {
            expected.insert(model.relative_path.clone());
        }
        for path in &expected {
            if !listed.contains_key(path) {
                return Err(invalid(format!(
                    "PDK pack manifest is missing file '{path}'"
                )));
            }
        }
        for path in listed.keys() {
            if !expected.contains(path) {
                return Err(invalid(format!(
                    "PDK pack manifest lists unexpected file '{path}'"
                )));
            }
        }

        let pack = PdkPack {
            name: manifest.name,
            version: manifest.version,
            technology,
            devices,
            models,
            qualified: manifest.qualified,
        };
        pack.validate()?;
        Ok(pack)
    }

    /// Exports an existing structural device package as a pack. Model cards
    /// are synthesized for device models that the technology does not already
    /// declare; the `qualified` flag is copied (both built-in scaffolds are
    /// unqualified).
    pub fn from_device_package(package: &DevicePackage) -> Result<Self, PdkError> {
        package.validate()?;
        let mut models: BTreeMap<String, ModelReference> = package.technology().models().clone();
        for device in package.devices().values() {
            if models.contains_key(&device.model) {
                continue;
            }
            validate_file_stem("model", &device.model)?;
            models.insert(
                device.model.clone(),
                ModelReference::new(
                    &device.model,
                    device.kind.canonical_name(),
                    format!("models/{}.spice", device.model),
                ),
            );
        }
        let pack = PdkPack {
            name: package.name().to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            technology: package.technology().clone(),
            devices: package.devices().values().cloned().collect(),
            models: models.into_values().collect(),
            qualified: package.qualified(),
        };
        pack.validate()?;
        Ok(pack)
    }

    /// Rebuilds the structural device package. Pack-level model cards outside
    /// the technology are not carried over (a [`DevicePackage`] has no slot
    /// for them), so this is exact for packs created by
    /// [`Self::from_device_package`].
    pub fn to_device_package(&self) -> Result<DevicePackage, PdkError> {
        self.validate()?;
        let mut package =
            DevicePackage::create(&self.name, self.technology.clone(), self.qualified)?;
        for device in &self.devices {
            package.add_device(device.clone())?;
        }
        package.validate()?;
        Ok(package)
    }
}

/// Sorted registry of packs discovered under one root directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdkPackRegistry {
    packs: BTreeMap<String, PathBuf>,
}

impl PdkPackRegistry {
    /// Loads every pack directory directly under `root`. Non-directory
    /// entries are ignored; an invalid pack or a duplicate pack name is an
    /// error.
    pub fn discover(root: &Path) -> Result<Self, PdkError> {
        let entries = std::fs::read_dir(root)
            .map_err(|error| io_error("read PDK pack registry directory", root, error))?;
        let mut directories = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|error| io_error("read PDK pack registry entry", root, error))?;
            let file_type = entry.file_type().map_err(|error| {
                io_error("inspect PDK pack registry entry", &entry.path(), error)
            })?;
            if file_type.is_dir() {
                directories.push(entry.path());
            }
        }
        directories.sort();

        let mut packs = BTreeMap::new();
        for directory in directories {
            let pack = PdkPack::load(&directory).map_err(|error| {
                invalid(format!(
                    "invalid PDK pack in '{}': {}",
                    directory.display(),
                    error.0
                ))
            })?;
            if let Some(existing) = packs.insert(pack.name.clone(), directory.clone()) {
                return Err(invalid(format!(
                    "duplicate PDK pack name '{}' in '{}' and '{}'",
                    pack.name,
                    existing.display(),
                    directory.display()
                )));
            }
        }
        Ok(PdkPackRegistry { packs })
    }

    /// Pack names in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.packs.keys().map(String::as_str)
    }

    /// Number of discovered packs.
    pub fn len(&self) -> usize {
        self.packs.len()
    }

    /// True when no packs were discovered.
    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    /// Root directory of a discovered pack.
    pub fn root_of(&self, name: &str) -> Option<&Path> {
        self.packs.get(name).map(PathBuf::as_path)
    }

    /// Loads one pack by name, re-verifying it from disk.
    pub fn open(&self, name: &str) -> Result<PdkPack, PdkError> {
        let root = self
            .packs
            .get(name)
            .ok_or_else(|| invalid(format!("PDK pack '{name}' is not registered")))?;
        let pack = PdkPack::load(root)?;
        if pack.name != name {
            return Err(invalid(format!(
                "PDK pack at '{}' is named '{}', expected '{name}'",
                root.display(),
                pack.name
            )));
        }
        Ok(pack)
    }
}

/// FNV-1a 64-bit hash used by the pack manifest.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn validate_pack_name(name: &str) -> Result<(), PdkError> {
    validate_identifier("PDK pack", name)?;
    if name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(invalid(format!(
            "PDK pack name '{name}' must not be a path"
        )));
    }
    Ok(())
}

fn validate_file_stem(kind: &str, value: &str) -> Result<(), PdkError> {
    validate_identifier(kind, value)?;
    if value == "." || value == ".." || value.contains('/') || value.contains('\\') {
        return Err(invalid(format!(
            "{kind} '{value}' must be a plain file name"
        )));
    }
    Ok(())
}

fn validate_pack_path(path: &str) -> Result<(), PdkError> {
    let unsafe_path = path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|component| component.is_empty() || component == "." || component == "..")
        || path.chars().any(char::is_control);
    if unsafe_path {
        return Err(invalid(format!(
            "PDK pack path '{path}' is not a safe relative path"
        )));
    }
    Ok(())
}

fn is_reserved_path(path: &str) -> bool {
    [MANIFEST_FILE_NAME, TECHNOLOGY_FILE_NAME, DEVICES_FILE_NAME]
        .iter()
        .any(|reserved| path == *reserved || path.starts_with(&format!("{reserved}/")))
}

fn staging_path(root: &Path) -> Result<PathBuf, PdkError> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let Some(name) = root.file_name() else {
        return Err(invalid(format!(
            "PDK pack root '{}' has no directory name",
            root.display()
        )));
    };
    let mut staging_name = name.to_os_string();
    staging_name.push(format!(
        ".staging-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    Ok(root.with_file_name(staging_name))
}

fn write_staged(
    staging: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    manifest_text: &str,
) -> Result<(), PdkError> {
    for (relative, bytes) in files {
        let destination = staging.join(relative);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| io_error("create PDK pack directory", parent, error))?;
        }
        std::fs::write(&destination, bytes)
            .map_err(|error| io_error("write PDK pack file", &destination, error))?;
    }
    let manifest = staging.join(MANIFEST_FILE_NAME);
    std::fs::write(&manifest, manifest_text.as_bytes())
        .map_err(|error| io_error("write PDK pack manifest", &manifest, error))
}

fn collect_files(root: &Path) -> Result<BTreeSet<String>, PdkError> {
    let mut files = BTreeSet::new();
    collect_files_into(root, root, &mut files)?;
    Ok(files)
}

fn collect_files_into(
    root: &Path,
    directory: &Path,
    files: &mut BTreeSet<String>,
) -> Result<(), PdkError> {
    let entries = std::fs::read_dir(directory)
        .map_err(|error| io_error("read PDK pack directory", directory, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error("read PDK pack entry", directory, error))?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        let file_type = entry
            .file_type()
            .map_err(|error| io_error("inspect PDK pack entry", &path, error))?;
        if file_type.is_symlink() {
            return Err(invalid(format!("PDK pack contains symlink '{relative}'")));
        }
        if file_type.is_dir() {
            collect_files_into(root, &path, files)?;
        } else if file_type.is_file() {
            let mut components = Vec::new();
            for component in path.strip_prefix(root).unwrap_or(&path).components() {
                match component {
                    Component::Normal(name) => {
                        let Some(name) = name.to_str() else {
                            return Err(invalid(format!(
                                "PDK pack file name is not valid UTF-8: '{relative}'"
                            )));
                        };
                        components.push(name.to_string());
                    }
                    _ => {
                        return Err(invalid(format!(
                            "PDK pack path '{relative}' is not a safe relative path"
                        )));
                    }
                }
            }
            files.insert(components.join("/"));
        } else {
            return Err(invalid(format!(
                "PDK pack contains unsupported entry '{relative}'"
            )));
        }
    }
    Ok(())
}

fn required_file<'a>(
    contents: &'a BTreeMap<String, Vec<u8>>,
    path: &str,
) -> Result<&'a [u8], PdkError> {
    contents
        .get(path)
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("PDK pack manifest is missing file '{path}'")))
}

fn utf8<'a>(bytes: &'a [u8], path: &str) -> Result<&'a str, PdkError> {
    std::str::from_utf8(bytes).map_err(|error| {
        invalid(format!(
            "PDK pack file '{path}' is not valid UTF-8: {error}"
        ))
    })
}

fn io_error(action: &str, path: &Path, error: std::io::Error) -> PdkError {
    invalid(format!("cannot {action} '{}': {error}", path.display()))
}

fn serialize_devices(devices: &[PrimitiveDevice]) -> String {
    let mut sorted: Vec<&PrimitiveDevice> = devices.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));

    // Always version 2 (see module docs); version 1 is read-only.
    let mut output = format!("{DEVICES_MAGIC}\t2\n");
    for device in sorted {
        let mut fields = vec![
            "device".to_string(),
            escape_field(&device.name),
            device.kind.canonical_name().to_string(),
            escape_field(&device.model),
            device.terminals.len().to_string(),
        ];
        for terminal in &device.terminals {
            fields.push(escape_field(&terminal.name));
            fields.push(terminal.direction.text().to_string());
        }
        fields.push(device.parameters.len().to_string());
        for (name, value) in &device.parameters {
            fields.push(escape_field(name));
            fields.push(escape_field(value));
        }
        fields.push(device.parameter_defs.len().to_string());
        for def in &device.parameter_defs {
            fields.push(escape_field(&def.name));
            fields.push(def.param_type.text().to_string());
            fields.push(
                def.min
                    .as_deref()
                    .map(escape_field)
                    .unwrap_or_else(|| "-".to_string()),
            );
            fields.push(
                def.max
                    .as_deref()
                    .map(escape_field)
                    .unwrap_or_else(|| "-".to_string()),
            );
            fields.push(if def.visible { "visible" } else { "hidden" }.to_string());
            fields.push(def.values.len().to_string());
            for value in &def.values {
                fields.push(escape_field(value));
            }
        }
        output.push_str(&fields.join("\t"));
        output.push('\n');
    }
    output
}

fn parse_devices(
    text: &str,
    manifest_format_version: u64,
) -> Result<Vec<PrimitiveDevice>, PdkError> {
    let mut lines = text.lines().enumerate();
    let Some((_, header)) = lines.next() else {
        return Err(invalid("PDK device file is empty"));
    };
    let devices_version = if header == format!("{DEVICES_MAGIC}\t1") {
        1
    } else if header == format!("{DEVICES_MAGIC}\t2") {
        2
    } else {
        return Err(invalid(format!("unsupported PDK device header '{header}'")));
    };
    if devices_version != manifest_format_version {
        return Err(invalid(format!(
            "mismatched PDK pack format versions: manifest format_version {manifest_format_version} \
             requires devices format version {manifest_format_version}, found devices format \
             version {devices_version}"
        )));
    }
    let structured = devices_version == 2;

    let mut devices = Vec::new();
    let mut names = BTreeSet::new();
    for (index, line) in lines {
        let line_number = index + 1;
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields[0] != "device" {
            return Err(invalid(format!(
                "invalid PDK device record at line {line_number}: '{line}'"
            )));
        }
        let mut cursor = 1;
        let name = next_field(&fields, &mut cursor, line_number)?;
        let kind = next_field(&fields, &mut cursor, line_number)?;
        let kind = PrimitiveDeviceKind::from_canonical_name(kind).ok_or_else(|| {
            invalid(format!(
                "unknown device kind '{kind}' at line {line_number}"
            ))
        })?;
        let model = next_field(&fields, &mut cursor, line_number)?;
        let terminal_count = parse_count(
            next_field(&fields, &mut cursor, line_number)?,
            "terminal",
            line_number,
        )?;
        let mut terminals = Vec::new();
        for terminal_index in 0..terminal_count {
            let terminal_name = unescape_field(next_field(&fields, &mut cursor, line_number)?)?;
            let direction = if structured {
                let token = next_field(&fields, &mut cursor, line_number)?;
                TerminalDirection::parse(token)
                    .map_err(|error| invalid(format!("{} at line {line_number}", error.0)))?
            } else {
                default_direction(kind, terminal_index, &terminal_name)
            };
            terminals.push(PrimitiveTerminal {
                name: terminal_name,
                direction,
            });
        }
        let parameter_count = parse_count(
            next_field(&fields, &mut cursor, line_number)?,
            "parameter",
            line_number,
        )?;
        let mut parameters = BTreeMap::new();
        for _ in 0..parameter_count {
            let key = unescape_field(next_field(&fields, &mut cursor, line_number)?)?;
            let value = unescape_field(next_field(&fields, &mut cursor, line_number)?)?;
            if parameters.insert(key.clone(), value).is_some() {
                return Err(invalid(format!(
                    "duplicate parameter '{key}' at line {line_number}"
                )));
            }
        }
        let mut parameter_defs = Vec::new();
        if structured {
            let def_count = parse_count(
                next_field(&fields, &mut cursor, line_number)?,
                "parameter definition",
                line_number,
            )?;
            let mut def_names = BTreeSet::new();
            for _ in 0..def_count {
                let def_name = unescape_field(next_field(&fields, &mut cursor, line_number)?)?;
                let type_token = next_field(&fields, &mut cursor, line_number)?;
                let param_type = ParameterType::parse(type_token)
                    .map_err(|error| invalid(format!("{} at line {line_number}", error.0)))?;
                let min = parse_optional_bound(
                    next_field(&fields, &mut cursor, line_number)?,
                    line_number,
                )?;
                let max = parse_optional_bound(
                    next_field(&fields, &mut cursor, line_number)?,
                    line_number,
                )?;
                let visibility = next_field(&fields, &mut cursor, line_number)?;
                let visible = match visibility {
                    "visible" => true,
                    "hidden" => false,
                    other => {
                        return Err(invalid(format!(
                            "invalid parameter definition visibility '{other}' at line \
                             {line_number}: expected 'visible' or 'hidden'"
                        )));
                    }
                };
                let value_count = parse_count(
                    next_field(&fields, &mut cursor, line_number)?,
                    "parameter definition value",
                    line_number,
                )?;
                let mut values = Vec::new();
                for _ in 0..value_count {
                    values.push(unescape_field(next_field(
                        &fields,
                        &mut cursor,
                        line_number,
                    )?)?);
                }
                if !def_names.insert(def_name.clone()) {
                    return Err(invalid(format!(
                        "duplicate parameter definition '{def_name}' at line {line_number}"
                    )));
                }
                parameter_defs.push(ParameterDef {
                    name: def_name,
                    param_type,
                    values,
                    min,
                    max,
                    visible,
                });
            }
        }
        if cursor != fields.len() {
            return Err(invalid(format!(
                "trailing fields in PDK device record at line {line_number}"
            )));
        }
        let device = PrimitiveDevice::new(
            unescape_field(name)?,
            kind,
            terminals,
            unescape_field(model)?,
            parameters,
            parameter_defs,
        )?;
        if !names.insert(device.name.clone()) {
            return Err(invalid(format!("duplicate device '{}'", device.name)));
        }
        devices.push(device);
    }
    devices.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(devices)
}

/// Parses an optional parameter-definition bound field: `-` is absent,
/// anything else is the escaped bound string as written (mirrors the
/// schematic codec).
fn parse_optional_bound(field: &str, line_number: usize) -> Result<Option<String>, PdkError> {
    if field == "-" {
        Ok(None)
    } else {
        unescape_field(field).map(Some).map_err(|error| {
            invalid(format!(
                "invalid parameter definition bound at line {line_number}: {}",
                error.0
            ))
        })
    }
}

fn next_field<'a>(
    fields: &[&'a str],
    cursor: &mut usize,
    line: usize,
) -> Result<&'a str, PdkError> {
    let value = fields
        .get(*cursor)
        .ok_or_else(|| invalid(format!("truncated PDK device record at line {line}")))?;
    *cursor += 1;
    Ok(value)
}

fn parse_count(value: &str, what: &str, line: usize) -> Result<usize, PdkError> {
    match value.parse::<usize>() {
        Ok(count) if count <= MAX_RECORD_COUNT => Ok(count),
        Ok(_) => Err(invalid(format!("{what} count out of range at line {line}"))),
        Err(_) => Err(invalid(format!(
            "invalid {what} count '{value}' at line {line}"
        ))),
    }
}

fn model_card(model: &ModelReference) -> String {
    format!(
        "* ICStudio PDK model card (deterministic; no timestamps)\n\
         {MODEL_NAME_HEADER}{}\n\
         {MODEL_KIND_HEADER}{}\n",
        model.name, model.kind
    )
}

fn parse_model_card(text: &str, path: &str) -> Result<ModelReference, PdkError> {
    let mut name: Option<String> = None;
    let mut kind: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(MODEL_NAME_HEADER) {
            if name.replace(rest.to_string()).is_some() {
                return Err(invalid(format!(
                    "model card '{path}' has more than one '{MODEL_NAME_HEADER}' header"
                )));
            }
        } else if let Some(rest) = line.strip_prefix(MODEL_KIND_HEADER)
            && kind.replace(rest.to_string()).is_some()
        {
            return Err(invalid(format!(
                "model card '{path}' has more than one '{MODEL_KIND_HEADER}' header"
            )));
        }
    }
    let name = name.ok_or_else(|| {
        invalid(format!(
            "model card '{path}' is missing the '{MODEL_NAME_HEADER}' header"
        ))
    })?;
    let kind = kind.ok_or_else(|| {
        invalid(format!(
            "model card '{path}' is missing the '{MODEL_KIND_HEADER}' header"
        ))
    })?;
    Ok(ModelReference::new(name, kind, path))
}

/// Deterministic manifest subset of TOML.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Manifest {
    format_version: u64,
    name: String,
    version: String,
    qualified: bool,
    files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestFile {
    path: String,
    hash: u64,
}

#[derive(Default)]
struct FileFields {
    start: usize,
    path: Option<String>,
    hash: Option<u64>,
}

impl FileFields {
    fn finish(self) -> Result<ManifestFile, PdkError> {
        let path = self
            .path
            .ok_or_else(|| manifest_error(self.start, "file entry is missing 'path'"))?;
        let hash = self
            .hash
            .ok_or_else(|| manifest_error(self.start, "file entry is missing 'fnv1a64'"))?;
        Ok(ManifestFile { path, hash })
    }
}

impl Manifest {
    fn serialize(&self) -> String {
        let mut output = String::new();
        output.push_str("# ICStudio PDK pack manifest (deterministic; no timestamps)\n");
        output.push_str(&format!("format = {}\n", toml_quote(PACK_FORMAT)));
        output.push_str(&format!("format_version = {}\n", self.format_version));
        output.push_str(&format!("name = {}\n", toml_quote(&self.name)));
        output.push_str(&format!("version = {}\n", toml_quote(&self.version)));
        output.push_str(&format!("qualified = {}\n", self.qualified));
        for file in &self.files {
            output.push_str("\n[[file]]\n");
            output.push_str(&format!("path = {}\n", toml_quote(&file.path)));
            output.push_str(&format!("fnv1a64 = \"{:016x}\"\n", file.hash));
        }
        output
    }

    fn parse(text: &str) -> Result<Self, PdkError> {
        let mut format: Option<String> = None;
        let mut format_version: Option<u64> = None;
        let mut name: Option<String> = None;
        let mut version: Option<String> = None;
        let mut qualified: Option<bool> = None;
        let mut files: Vec<ManifestFile> = Vec::new();
        let mut current: Option<FileFields> = None;

        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[file]]" {
                if let Some(fields) = current.take() {
                    files.push(fields.finish()?);
                }
                current = Some(FileFields {
                    start: line_number,
                    ..FileFields::default()
                });
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(manifest_error(
                    line_number,
                    format!("expected 'key = value', found '{line}'"),
                ));
            };
            let key = key.trim();
            let value = value.trim();
            if let Some(fields) = current.as_mut() {
                match key {
                    "path" => assign(
                        &mut fields.path,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "fnv1a64" => assign(
                        &mut fields.hash,
                        parse_hash(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    other => {
                        return Err(manifest_error(
                            line_number,
                            format!("unknown file key '{other}'"),
                        ));
                    }
                }
            } else {
                match key {
                    "format" => assign(
                        &mut format,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "format_version" => assign(
                        &mut format_version,
                        parse_u64(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "name" => assign(
                        &mut name,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "version" => assign(
                        &mut version,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "qualified" => assign(
                        &mut qualified,
                        parse_bool(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    other => {
                        return Err(manifest_error(
                            line_number,
                            format!("unknown manifest key '{other}'"),
                        ));
                    }
                }
            }
        }
        if let Some(fields) = current.take() {
            files.push(fields.finish()?);
        }

        let format = format.ok_or_else(|| manifest_error(0, "manifest is missing 'format'"))?;
        if format != PACK_FORMAT {
            return Err(manifest_error(
                0,
                format!("unsupported pack format '{format}'"),
            ));
        }
        let format_version = format_version
            .ok_or_else(|| manifest_error(0, "manifest is missing 'format_version'"))?;
        if format_version != 1 && format_version != PACK_FORMAT_VERSION {
            return Err(manifest_error(
                0,
                format!("unsupported pack format version {format_version}"),
            ));
        }
        let name = name.ok_or_else(|| manifest_error(0, "manifest is missing 'name'"))?;
        let version = version.ok_or_else(|| manifest_error(0, "manifest is missing 'version'"))?;
        let qualified =
            qualified.ok_or_else(|| manifest_error(0, "manifest is missing 'qualified'"))?;
        Ok(Manifest {
            format_version,
            name,
            version,
            qualified,
            files,
        })
    }
}

fn manifest_error(line: usize, message: impl Into<String>) -> PdkError {
    let message = message.into();
    if line == 0 {
        invalid(format!("invalid PDK pack manifest: {message}"))
    } else {
        invalid(format!(
            "invalid PDK pack manifest at line {line}: {message}"
        ))
    }
}

fn assign<T>(slot: &mut Option<T>, value: T, key: &str, line: usize) -> Result<(), PdkError> {
    if slot.replace(value).is_some() {
        return Err(manifest_error(line, format!("duplicate key '{key}'")));
    }
    Ok(())
}

fn toml_quote(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\\""),
            '\n' => output.push_str("\\n"),
            '\t' => output.push_str("\\t"),
            '\r' => output.push_str("\\r"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn parse_string(value: &str, line: usize) -> Result<String, PdkError> {
    let Some(rest) = value.strip_prefix('"') else {
        return Err(manifest_error(
            line,
            format!("expected a quoted string, found '{value}'"),
        ));
    };
    let mut output = String::new();
    let mut characters = rest.chars();
    loop {
        match characters.next() {
            None => {
                return Err(manifest_error(line, "unterminated string"));
            }
            Some('"') => {
                if !characters.as_str().trim().is_empty() {
                    return Err(manifest_error(line, "trailing characters after string"));
                }
                return Ok(output);
            }
            Some('\\') => match characters.next() {
                Some('\\') => output.push('\\'),
                Some('"') => output.push('"'),
                Some('n') => output.push('\n'),
                Some('t') => output.push('\t'),
                Some('r') => output.push('\r'),
                Some('u') => {
                    let digits: String = characters.by_ref().take(4).collect();
                    if digits.len() != 4 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        return Err(manifest_error(
                            line,
                            format!("invalid unicode escape '\\u{digits}'"),
                        ));
                    }
                    let code = u32::from_str_radix(&digits, 16)
                        .map_err(|_| manifest_error(line, "invalid unicode escape"))?;
                    let character = char::from_u32(code).ok_or_else(|| {
                        manifest_error(line, format!("invalid unicode escape '\\u{digits}'"))
                    })?;
                    output.push(character);
                }
                Some(other) => {
                    return Err(manifest_error(
                        line,
                        format!("unsupported string escape '\\{other}'"),
                    ));
                }
                None => {
                    return Err(manifest_error(line, "unterminated string escape"));
                }
            },
            Some(character) => output.push(character),
        }
    }
}

fn parse_u64(value: &str, line: usize) -> Result<u64, PdkError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(manifest_error(
            line,
            format!("expected an integer, found '{value}'"),
        ));
    }
    value
        .parse()
        .map_err(|_| manifest_error(line, format!("integer '{value}' is out of range")))
}

fn parse_bool(value: &str, line: usize) -> Result<bool, PdkError> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(manifest_error(
            line,
            format!("expected 'true' or 'false', found '{other}'"),
        )),
    }
}

fn parse_hash(value: &str, line: usize) -> Result<u64, PdkError> {
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    else {
        return Err(manifest_error(
            line,
            format!("invalid fnv1a64 value '{value}'"),
        ));
    };
    if inner.len() != 16 || !inner.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(manifest_error(
            line,
            format!("invalid FNV-1a-64 hash '{inner}'"),
        ));
    }
    u64::from_str_radix(inner, 16)
        .map_err(|_| manifest_error(line, format!("invalid FNV-1a-64 hash '{inner}'")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layer;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "icstudio-pdk-pack-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create test directory");
            TestDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_pack(name: &str) -> PdkPack {
        let mut technology = Technology::create("open_demo", 1000).unwrap();
        technology
            .add_layer(Layer::new("metal1", "drawing", 68, 20))
            .unwrap();
        technology
            .add_layer(Layer::new("metal1", "pin", 68, 16))
            .unwrap();
        technology
            .add_model(ModelReference::new(
                "tech_mos",
                "spice",
                "cards/tech_mos.spice",
            ))
            .unwrap();

        let mut mosfet_parameters = BTreeMap::new();
        mosfet_parameters.insert("w".to_string(), "1u".to_string());
        mosfet_parameters.insert("l".to_string(), "0.15u".to_string());
        mosfet_parameters.insert("mode".to_string(), "fast".to_string());
        let terminal = |name: &str, direction: TerminalDirection| PrimitiveTerminal {
            name: name.to_string(),
            direction,
        };
        let nmos = PrimitiveDevice::new(
            "nmos",
            PrimitiveDeviceKind::Nmos,
            vec![
                terminal("d", TerminalDirection::Bidirectional),
                terminal("g", TerminalDirection::Input),
                terminal("s", TerminalDirection::Bidirectional),
                // Power (not the v1 backfill Passive) proves v2 directions
                // survive a round trip verbatim.
                terminal("b", TerminalDirection::Power),
            ],
            "nmos",
            mosfet_parameters,
            vec![
                ParameterDef {
                    name: "w".to_string(),
                    param_type: ParameterType::Number,
                    values: Vec::new(),
                    min: Some("1n".to_string()),
                    max: Some("10u".to_string()),
                    visible: true,
                },
                ParameterDef {
                    name: "mode".to_string(),
                    param_type: ParameterType::Enum,
                    values: vec!["fast".to_string(), "slow".to_string()],
                    min: None,
                    max: None,
                    visible: false,
                },
            ],
        )
        .unwrap();
        let resistor = PrimitiveDevice::new(
            "res",
            PrimitiveDeviceKind::Resistor,
            vec![
                terminal("p", TerminalDirection::Passive),
                terminal("n", TerminalDirection::Passive),
            ],
            "res",
            BTreeMap::new(),
            Vec::new(),
        )
        .unwrap();

        PdkPack {
            name: name.to_string(),
            version: "1.2.3".to_string(),
            technology,
            devices: vec![nmos, resistor],
            models: vec![
                ModelReference::new("nmos", "nmos", "models/nmos.spice"),
                ModelReference::new("res", "resistor", "models/res.spice"),
            ],
            qualified: true,
        }
    }

    #[test]
    fn fnv1a64_matches_reference_vectors() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"hello"), 0xa430_d846_80aa_bd0b);
    }

    #[test]
    fn pack_round_trips_through_disk() {
        let dir = TestDir::new("round-trip");
        let root = dir.path().join("pack");
        let pack = sample_pack("demo");
        pack.validate().unwrap();

        PdkPack::save(&root, &pack).unwrap();
        let loaded = PdkPack::load(&root).unwrap();

        assert_eq!(loaded, pack);
        assert_eq!(loaded.technology, pack.technology);
        assert_eq!(loaded.devices, pack.devices);
        assert_eq!(loaded.models, pack.models);
        assert_eq!(loaded.name, "demo");
        assert_eq!(loaded.version, "1.2.3");
        assert!(loaded.qualified);
    }

    #[test]
    fn identical_packs_produce_identical_bytes() {
        let dir = TestDir::new("deterministic");
        let pack = sample_pack("demo");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        PdkPack::save(&first, &pack).unwrap();
        PdkPack::save(&second, &pack).unwrap();
        assert_eq!(
            std::fs::read(first.join(MANIFEST_FILE_NAME)).unwrap(),
            std::fs::read(second.join(MANIFEST_FILE_NAME)).unwrap()
        );
        assert_eq!(
            std::fs::read(first.join(TECHNOLOGY_FILE_NAME)).unwrap(),
            std::fs::read(second.join(TECHNOLOGY_FILE_NAME)).unwrap()
        );
        assert_eq!(
            std::fs::read(first.join(DEVICES_FILE_NAME)).unwrap(),
            std::fs::read(second.join(DEVICES_FILE_NAME)).unwrap()
        );
        for model in &pack.models {
            assert_eq!(
                std::fs::read(first.join(&model.relative_path)).unwrap(),
                std::fs::read(second.join(&model.relative_path)).unwrap()
            );
        }
    }

    #[test]
    fn tampered_pack_file_is_rejected() {
        let dir = TestDir::new("tamper");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &sample_pack("demo")).unwrap();

        let path = root.join(TECHNOLOGY_FILE_NAME);
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[0] ^= 0xff;
        std::fs::write(&path, bytes).unwrap();

        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains("hash mismatch"), "{}", error.0);
        assert!(error.0.contains(TECHNOLOGY_FILE_NAME), "{}", error.0);
    }

    #[test]
    fn unlisted_extra_file_is_rejected() {
        let dir = TestDir::new("extra");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &sample_pack("demo")).unwrap();
        std::fs::write(root.join("notes.txt"), b"not part of the pack").unwrap();

        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains("unlisted file 'notes.txt'"), "{}", error.0);
    }

    #[test]
    fn missing_listed_file_is_rejected() {
        let dir = TestDir::new("missing");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &sample_pack("demo")).unwrap();
        std::fs::remove_file(root.join(DEVICES_FILE_NAME)).unwrap();

        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains(DEVICES_FILE_NAME), "{}", error.0);
        assert!(error.0.contains("missing"), "{}", error.0);
    }

    #[test]
    fn registry_rejects_duplicate_pack_names() {
        let dir = TestDir::new("duplicate");
        let root = dir.path().join("registry");
        PdkPack::save(&root.join("first"), &sample_pack("dup")).unwrap();
        PdkPack::save(&root.join("second"), &sample_pack("dup")).unwrap();

        let error = PdkPackRegistry::discover(&root).unwrap_err();
        assert!(
            error.0.contains("duplicate PDK pack name 'dup'"),
            "{}",
            error.0
        );
    }

    #[test]
    fn registry_lists_packs_sorted_and_opens_by_name() {
        let dir = TestDir::new("registry");
        let root = dir.path().join("registry");
        for (directory, name) in [("p1", "zeta"), ("p2", "alpha"), ("p3", "mid")] {
            PdkPack::save(&root.join(directory), &sample_pack(name)).unwrap();
        }

        let registry = PdkPackRegistry::discover(&root).unwrap();
        assert_eq!(registry.len(), 3);
        assert!(!registry.is_empty());
        assert_eq!(
            registry.names().collect::<Vec<_>>(),
            ["alpha", "mid", "zeta"]
        );
        assert_eq!(registry.open("mid").unwrap().name, "mid");
        assert!(registry.open("nope").is_err());
        assert!(registry.root_of("alpha").is_some());
        assert!(registry.root_of("nope").is_none());
    }

    #[test]
    fn traversal_names_and_paths_are_rejected() {
        let mut pack = sample_pack("demo");
        pack.name = "../escape".to_string();
        assert!(pack.validate().is_err());

        let mut pack = sample_pack("demo");
        pack.models[0] = ModelReference::new("..", "spice", "models/dot.spice");
        assert!(pack.validate().is_err());

        let mut pack = sample_pack("demo");
        pack.models[0] = ModelReference::new("nmos", "spice", "../outside.spice");
        assert!(pack.validate().is_err());

        let mut pack = sample_pack("demo");
        pack.models[0] = ModelReference::new("nmos", "spice", TECHNOLOGY_FILE_NAME);
        assert!(pack.validate().is_err());

        // A manifest may not point outside the pack root.
        let dir = TestDir::new("traversal");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &sample_pack("demo")).unwrap();
        let manifest = root.join(MANIFEST_FILE_NAME);
        let mut text = std::fs::read_to_string(&manifest).unwrap();
        text.push_str("\n[[file]]\npath = \"../escape\"\nfnv1a64 = \"0000000000000000\"\n");
        std::fs::write(&manifest, text).unwrap();
        std::fs::write(dir.path().join("escape"), b"x").unwrap();

        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains("not a safe relative path"), "{}", error.0);
    }

    #[test]
    fn device_package_round_trips() {
        for package in [DevicePackage::sky130_style(), DevicePackage::gf180_style()] {
            let pack = PdkPack::from_device_package(&package).unwrap();
            pack.validate().unwrap();
            assert!(!pack.qualified);
            assert_eq!(pack.devices.len(), package.devices().len());

            let rebuilt = pack.to_device_package().unwrap();
            assert_eq!(rebuilt, package);

            let dir = TestDir::new("device-package");
            let root = dir.path().join(package.name());
            PdkPack::save(&root, &pack).unwrap();
            assert_eq!(PdkPack::load(&root).unwrap(), pack);
        }
    }

    #[test]
    fn malformed_manifest_is_rejected() {
        let dir = TestDir::new("manifest");
        let root = dir.path().join("bad");
        std::fs::create_dir_all(&root).unwrap();

        std::fs::write(
            root.join(MANIFEST_FILE_NAME),
            "format = \"icstudio-pdk-pack\"\nformat_version = 1\n",
        )
        .unwrap();
        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains("missing 'name'"), "{}", error.0);

        std::fs::write(root.join(MANIFEST_FILE_NAME), "not a key value line\n").unwrap();
        let error = PdkPack::load(&root).unwrap_err();
        assert!(error.0.contains("at line 1"), "{}", error.0);

        std::fs::write(
            root.join(MANIFEST_FILE_NAME),
            "format = \"icstudio-pdk-pack\"\nformat_version = 1\nname = \"x\"\n\
             version = \"1\"\nqualified = false\nextra = true\n",
        )
        .unwrap();
        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error.0.contains("unknown manifest key 'extra'"),
            "{}",
            error.0
        );
    }

    #[test]
    fn duplicate_device_and_model_names_are_rejected() {
        let mut pack = sample_pack("demo");
        let device = pack.devices[0].clone();
        pack.devices.push(device);
        let error = pack.validate().unwrap_err();
        assert!(error.0.contains("duplicate device name"), "{}", error.0);

        let mut pack = sample_pack("demo");
        let model = pack.models[0].clone();
        pack.models.push(model);
        let error = pack.validate().unwrap_err();
        assert!(error.0.contains("duplicate model name"), "{}", error.0);
    }

    #[test]
    fn unknown_model_reference_is_rejected() {
        let mut pack = sample_pack("demo");
        pack.devices[0].model = "ghost".to_string();
        let error = pack.validate().unwrap_err();
        assert!(error.0.contains("unknown model 'ghost'"), "{}", error.0);
    }

    #[test]
    fn empty_pack_name_and_version_are_rejected() {
        let mut pack = sample_pack("demo");
        pack.name = String::new();
        assert!(pack.validate().is_err());

        let mut pack = sample_pack("demo");
        pack.version = String::new();
        assert!(pack.validate().is_err());
    }

    #[test]
    fn save_refuses_an_existing_root() {
        let dir = TestDir::new("existing");
        let root = dir.path().join("pack");
        std::fs::create_dir_all(&root).unwrap();
        let error = PdkPack::save(&root, &sample_pack("demo")).unwrap_err();
        assert!(error.0.contains("already exists"), "{}", error.0);
    }

    #[test]
    fn empty_devices_and_models_round_trip() {
        let mut pack = sample_pack("demo");
        pack.devices.clear();
        pack.models.clear();
        let dir = TestDir::new("empty");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &pack).unwrap();
        assert_eq!(PdkPack::load(&root).unwrap(), pack);
    }

    #[test]
    fn malformed_device_record_is_rejected() {
        let dir = TestDir::new("device-record");
        let root = dir.path().join("pack");
        PdkPack::save(&root, &sample_pack("demo")).unwrap();

        let bad = format!("{DEVICES_MAGIC}\t2\nnot-a-device\n");
        std::fs::write(root.join(DEVICES_FILE_NAME), &bad).unwrap();
        // Keep the manifest hash valid so the record parser reports the error.
        let manifest_path = root.join(MANIFEST_FILE_NAME);
        let manifest = std::fs::read_to_string(&manifest_path).unwrap();
        let mut lines: Vec<String> = manifest.lines().map(str::to_string).collect();
        let index = lines
            .iter()
            .position(|line| line == "path = \"devices.pdk\"")
            .unwrap();
        lines[index + 1] = format!("fnv1a64 = \"{:016x}\"", fnv1a64(bad.as_bytes()));
        std::fs::write(&manifest_path, format!("{}\n", lines.join("\n"))).unwrap();

        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error.0.contains("invalid PDK device record at line 2"),
            "{}",
            error.0
        );
    }

    /// Writes a pack by hand with an explicit manifest version and devices
    /// text, with manifest hashes recomputed over the exact bytes -- the
    /// fixture path for version-1, mixed-pair, and malformed-record packs
    /// that [`PdkPack::save`] (always version 2) cannot produce.
    fn write_pack_with_devices(
        root: &Path,
        pack: &PdkPack,
        manifest_version: u64,
        devices_text: &str,
    ) {
        let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        files.insert(
            TECHNOLOGY_FILE_NAME.to_string(),
            PdkCodec::serialize(&pack.technology).unwrap().into_bytes(),
        );
        files.insert(
            DEVICES_FILE_NAME.to_string(),
            devices_text.as_bytes().to_vec(),
        );
        for model in &pack.models {
            files.insert(model.relative_path.clone(), model_card(model).into_bytes());
        }
        std::fs::create_dir_all(root).unwrap();
        for (relative, bytes) in &files {
            let destination = root.join(relative);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::write(&destination, bytes).unwrap();
        }
        let mut manifest_text = String::new();
        manifest_text.push_str("# ICStudio PDK pack manifest (deterministic; no timestamps)\n");
        manifest_text.push_str(&format!("format = {}\n", toml_quote(PACK_FORMAT)));
        manifest_text.push_str(&format!("format_version = {manifest_version}\n"));
        manifest_text.push_str(&format!("name = {}\n", toml_quote(&pack.name)));
        manifest_text.push_str(&format!("version = {}\n", toml_quote(&pack.version)));
        manifest_text.push_str(&format!("qualified = {}\n", pack.qualified));
        for path in files.keys() {
            manifest_text.push_str("\n[[file]]\n");
            manifest_text.push_str(&format!("path = {}\n", toml_quote(path)));
            manifest_text.push_str(&format!("fnv1a64 = \"{:016x}\"\n", fnv1a64(&files[path])));
        }
        std::fs::write(root.join(MANIFEST_FILE_NAME), manifest_text).unwrap();
    }

    fn v1_devices_text() -> String {
        format!(
            "{DEVICES_MAGIC}\t1\n\
             device\tnmos\tnmos\tnmos\t4\td\tg\ts\tb\t2\tw\t1u\tl\t0.15u\n\
             device\tres\tresistor\tres\t2\tp\tn\t1\tvalue\t1k\n"
        )
    }

    fn directions(device: &PrimitiveDevice) -> Vec<TerminalDirection> {
        device
            .terminals
            .iter()
            .map(|terminal| terminal.direction)
            .collect()
    }

    #[test]
    fn pack_v2_round_trip_preserves_directions_and_parameter_defs() {
        let dir = TestDir::new("v2-round-trip");
        let root = dir.path().join("pack");
        let pack = sample_pack("demo");
        PdkPack::save(&root, &pack).unwrap();

        let manifest = std::fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
        assert!(manifest.contains("format_version = 2"), "{manifest}");
        let devices = std::fs::read_to_string(root.join(DEVICES_FILE_NAME)).unwrap();
        assert!(
            devices.starts_with(&format!("{DEVICES_MAGIC}\t2\n")),
            "{devices}"
        );

        let loaded = PdkPack::load(&root).unwrap();
        assert_eq!(loaded, pack);
        let nmos = loaded.devices.iter().find(|d| d.name == "nmos").unwrap();
        assert_eq!(
            directions(nmos),
            [
                TerminalDirection::Bidirectional,
                TerminalDirection::Input,
                TerminalDirection::Bidirectional,
                TerminalDirection::Power,
            ]
        );
        assert_eq!(nmos.parameter_defs.len(), 2);
        let w = &nmos.parameter_defs[0];
        assert_eq!(w.name, "w");
        assert_eq!(w.param_type, ParameterType::Number);
        assert_eq!(w.min.as_deref(), Some("1n"));
        assert_eq!(w.max.as_deref(), Some("10u"));
        assert!(w.visible);
        let mode = &nmos.parameter_defs[1];
        assert_eq!(mode.name, "mode");
        assert_eq!(mode.param_type, ParameterType::Enum);
        assert_eq!(mode.min, None);
        assert_eq!(mode.max, None);
        assert!(!mode.visible);
        assert_eq!(mode.values, vec!["fast".to_string(), "slow".to_string()]);
    }

    #[test]
    fn v1_pack_loads_with_default_filled_directions_and_no_defs() {
        let dir = TestDir::new("v1-load");
        let root = dir.path().join("pack");
        write_pack_with_devices(&root, &sample_pack("v1demo"), 1, &v1_devices_text());

        let loaded = PdkPack::load(&root).unwrap();
        assert_eq!(loaded.name, "v1demo");
        let nmos = loaded.devices.iter().find(|d| d.name == "nmos").unwrap();
        assert_eq!(
            nmos.terminals
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["d", "g", "s", "b"]
        );
        assert_eq!(
            directions(nmos),
            [
                TerminalDirection::Bidirectional,
                TerminalDirection::Input,
                TerminalDirection::Bidirectional,
                TerminalDirection::Passive,
            ]
        );
        assert!(nmos.parameter_defs.is_empty());
        assert_eq!(nmos.parameters.get("w").map(String::as_str), Some("1u"));
        let res = loaded.devices.iter().find(|d| d.name == "res").unwrap();
        assert_eq!(
            directions(res),
            [TerminalDirection::Passive, TerminalDirection::Passive]
        );
        assert!(res.parameter_defs.is_empty());
        assert_eq!(res.parameters.get("value").map(String::as_str), Some("1k"));

        // Re-saving a loaded v1 pack writes v2 and preserves the backfill.
        let root2 = dir.path().join("resaved");
        PdkPack::save(&root2, &loaded).unwrap();
        let manifest = std::fs::read_to_string(root2.join(MANIFEST_FILE_NAME)).unwrap();
        assert!(manifest.contains("format_version = 2"), "{manifest}");
        assert_eq!(PdkPack::load(&root2).unwrap(), loaded);
    }

    #[test]
    fn mixed_manifest_and_devices_versions_are_rejected() {
        let dir = TestDir::new("mixed-versions");
        let pack = sample_pack("demo");

        // Manifest 2 with devices 1.
        let root = dir.path().join("m2d1");
        write_pack_with_devices(&root, &pack, 2, &v1_devices_text());
        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error.0.contains("mismatched PDK pack format versions"),
            "{}",
            error.0
        );
        assert!(error.0.contains("manifest format_version 2"), "{}", error.0);
        assert!(error.0.contains("devices format version 1"), "{}", error.0);

        // Manifest 1 with devices 2.
        let root = dir.path().join("m1d2");
        let v2_text = serialize_devices(&pack.devices);
        write_pack_with_devices(&root, &pack, 1, &v2_text);
        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error.0.contains("mismatched PDK pack format versions"),
            "{}",
            error.0
        );
        assert!(error.0.contains("manifest format_version 1"), "{}", error.0);
        assert!(error.0.contains("devices format version 2"), "{}", error.0);
    }

    #[test]
    fn unknown_direction_token_and_trailing_fields_are_rejected() {
        let dir = TestDir::new("bad-direction");
        let pack = sample_pack("demo");

        let root = dir.path().join("unknown");
        let bad = format!(
            "{DEVICES_MAGIC}\t2\n\
             device\tnmos\tnmos\tnmos\t4\td\tsideways\tg\tinput\ts\tbidirectional\tb\tpassive\t0\t0\n"
        );
        write_pack_with_devices(&root, &pack, 2, &bad);
        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error
                .0
                .contains("unknown terminal direction 'sideways' at line 2"),
            "{}",
            error.0
        );

        let root = dir.path().join("trailing");
        let bad = format!(
            "{DEVICES_MAGIC}\t2\n\
             device\tres\tresistor\tres\t2\tp\tpassive\tn\tpassive\t0\t0\textra\n"
        );
        write_pack_with_devices(&root, &pack, 2, &bad);
        let error = PdkPack::load(&root).unwrap_err();
        assert!(
            error
                .0
                .contains("trailing fields in PDK device record at line 2"),
            "{}",
            error.0
        );
    }

    #[test]
    fn registry_discovers_mixed_v1_and_v2_packs() {
        let dir = TestDir::new("registry-mixed");
        let root = dir.path().join("registry");
        PdkPack::save(&root.join("v2dir"), &sample_pack("vtwo")).unwrap();
        write_pack_with_devices(
            &root.join("v1dir"),
            &sample_pack("vone"),
            1,
            &v1_devices_text(),
        );

        let registry = PdkPackRegistry::discover(&root).unwrap();
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.names().collect::<Vec<_>>(), ["vone", "vtwo"]);

        let vone = registry.open("vone").unwrap();
        let nmos = vone.devices.iter().find(|d| d.name == "nmos").unwrap();
        assert_eq!(
            directions(nmos),
            [
                TerminalDirection::Bidirectional,
                TerminalDirection::Input,
                TerminalDirection::Bidirectional,
                TerminalDirection::Passive,
            ]
        );
        assert!(nmos.parameter_defs.is_empty());

        let vtwo = registry.open("vtwo").unwrap();
        let nmos = vtwo.devices.iter().find(|d| d.name == "nmos").unwrap();
        assert_eq!(nmos.terminals[3].direction, TerminalDirection::Power);
        assert_eq!(nmos.parameter_defs.len(), 2);
    }
}
