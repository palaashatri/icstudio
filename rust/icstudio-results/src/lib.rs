//! Immutable result manifest plus named signals, validated against the M1
//! limits, with a deterministic exact-bit codec and atomic file store.
//!
//! Samples are stored by exact IEEE-754 bit pattern, so round trips preserve
//! signed zeros, subnormals, and every finite value. Rust port of
//! `dev.icstudio.results` per ADR-0002, conformance-first against the recorded
//! `oracle/results` corpus. No `unsafe`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub mod export;
pub mod vcd;

pub use export::{
    DEFAULT_TRACE_COLORS, RASTER_BACKGROUND, RasterImage, rasterize_waveform, write_csv, write_png,
};
pub use vcd::{
    VCD_MAX_SAMPLES, VCD_MAX_SIGNALS, VcdScalar, VcdSignal, VcdTrace, float_signal_threshold,
    float_signals_to_vcd_trace, read_fst, read_vcd, write_fst, write_vcd,
};

/// Maximum samples per signal in the M1 implementation.
pub const MAX_SAMPLES_PER_SIGNAL: usize = 10_000_000;

/// Result-store error. Messages match the Java implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultError(pub String);

impl std::fmt::Display for ResultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ResultError {}

impl From<std::io::Error> for ResultError {
    fn from(error: std::io::Error) -> Self {
        ResultError(error.to_string())
    }
}

fn invalid(message: impl Into<String>) -> ResultError {
    ResultError(message.into())
}

/// Provenance for one analysis run: the project revision and solver identity that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunManifest {
    pub run_id: String,
    pub project_id: String,
    pub project_revision: u64,
    pub analysis: String,
    pub input_hash: String,
    pub solver: String,
    pub solver_version: String,
}

/// A sampled signal, stored by exact IEEE-754 bit pattern.
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub name: String,
    pub unit: String,
    pub axis: Vec<f64>,
    pub values: Vec<f64>,
}

/// A variable present in a source hierarchy but not carried as a [`Signal`]
/// because its values cannot be represented as `f64` samples (currently an
/// FST `GEN_STRING`, type 21, variable). A skipped entry carries no axis,
/// values, or unit: only the flattened name and the source variable-type
/// tag, persisted as provenance so the skip is never silent data loss.
///
/// `var_type` is the hierarchy type tag as written in the source. The FST
/// reader only emits 21 (`GEN_STRING`); sparse-array (19) variables decode
/// as kept vector signals and are never skipped. The validating setter
/// ([`ResultSet::set_skipped`]) accepts any `var_type` value, since the tag
/// is provenance metadata rather than a decoded value kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedSignal {
    pub name: String,
    pub var_type: u8,
}

/// Immutable result manifest plus named signals.
#[derive(Debug, Clone, PartialEq)]
pub struct ResultSet {
    manifest: RunManifest,
    signals: BTreeMap<String, Signal>,
    skipped: Vec<SkippedSignal>,
}

impl ResultSet {
    /// Construct and validate; duplicate signal names are rejected.
    pub fn new(
        manifest: RunManifest,
        values: impl IntoIterator<Item = Signal>,
    ) -> Result<Self, ResultError> {
        let mut signals = BTreeMap::new();
        for signal in values {
            if signals
                .insert(signal.name.clone(), signal.clone())
                .is_some()
            {
                return Err(invalid(format!("duplicate signal '{}'", signal.name)));
            }
        }
        let set = ResultSet {
            manifest,
            signals,
            skipped: Vec::new(),
        };
        set.validate()?;
        Ok(set)
    }

    pub fn manifest(&self) -> &RunManifest {
        &self.manifest
    }

    pub fn signals(&self) -> &BTreeMap<String, Signal> {
        &self.signals
    }

    /// Variables skipped on import (see [`SkippedSignal`]), in the order
    /// they were attached. Empty for sets built by [`Self::new`].
    pub fn skipped(&self) -> &[SkippedSignal] {
        &self.skipped
    }

    /// Attaches the skipped-variable list, validating it first.
    ///
    /// This is the validating setter used by the FST reader and by the
    /// result codec's deserializer. On validation failure the previous
    /// list is left unchanged. Validation (via [`Self::validate`]) requires
    /// each name to be a 1-to-256 printable token, unique among the skipped
    /// entries, and distinct from every kept signal name; `var_type` values
    /// are accepted as written (the reader only emits 21).
    pub fn set_skipped(&mut self, skipped: Vec<SkippedSignal>) -> Result<(), ResultError> {
        let previous = std::mem::replace(&mut self.skipped, skipped);
        if let Err(error) = self.validate() {
            self.skipped = previous;
            return Err(error);
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<(), ResultError> {
        validate_token("run_id", &self.manifest.run_id)?;
        validate_token("project_id", &self.manifest.project_id)?;
        validate_token("analysis", &self.manifest.analysis)?;
        validate_token("input_hash", &self.manifest.input_hash)?;
        validate_token("solver", &self.manifest.solver)?;
        validate_token("solver_version", &self.manifest.solver_version)?;
        for (key, signal) in &self.signals {
            if *key != signal.name {
                return Err(invalid(format!("signal map key '{key}' is inconsistent")));
            }
            validate_token("signal", &signal.name)?;
            validate_token("unit", &signal.unit)?;
            if signal.axis.len() != signal.values.len() {
                return Err(invalid(format!(
                    "signal '{}' axis/value length mismatch: {} versus {}",
                    signal.name,
                    signal.axis.len(),
                    signal.values.len()
                )));
            }
            for window in signal.axis.windows(2) {
                if window[0] > window[1] {
                    return Err(invalid(format!(
                        "signal '{}' axis is not monotonic",
                        signal.name
                    )));
                }
            }
            if signal.axis.len() > MAX_SAMPLES_PER_SIGNAL {
                return Err(invalid(format!(
                    "signal '{}' exceeds the M1 sample limit",
                    signal.name
                )));
            }
        }
        // Skipped entries carry no axis or values, so there is no length
        // or monotonicity check to apply: only the name token, uniqueness
        // among skipped entries, and disjointness from kept signals.
        // `var_type` is accepted as written (the FST reader only emits 21).
        let mut skipped_names: BTreeSet<&str> = BTreeSet::new();
        for skipped in &self.skipped {
            validate_token("skipped signal", &skipped.name)?;
            if self.signals.contains_key(&skipped.name) {
                return Err(invalid(format!(
                    "skipped signal '{}' duplicates a kept signal",
                    skipped.name
                )));
            }
            if !skipped_names.insert(skipped.name.as_str()) {
                return Err(invalid(format!(
                    "duplicate skipped signal '{}'",
                    skipped.name
                )));
            }
        }
        Ok(())
    }

    pub fn summary_json(&self) -> Result<String, ResultError> {
        self.validate()?;
        let samples: u64 = self
            .signals
            .values()
            .map(|signal| signal.values.len() as u64)
            .sum();
        Ok(format!(
            "{{\"runId\":\"{}\",\"projectId\":\"{}\",\"projectRevision\":{},\"analysis\":\"{}\",\"solver\":\"{}\",\"signalCount\":{},\"sampleCount\":{}}}",
            escape_json(&self.manifest.run_id),
            escape_json(&self.manifest.project_id),
            // Java prints the `long` revision signed in the summary.
            self.manifest.project_revision as i64,
            escape_json(&self.manifest.analysis),
            escape_json(&self.manifest.solver),
            self.signals.len(),
            samples
        ))
    }
}

fn validate_token(kind: &str, value: &str) -> Result<(), ResultError> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(invalid(format!(
            "{kind} must be 1 to 256 printable characters"
        )));
    }
    Ok(())
}

fn escape_json(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

/// Deterministic codec for result manifests and exact-bit sample vectors.
///
/// Format version 1 is emitted whenever the set has no skipped signals, so
/// all-numeric sets serialize byte-identically to the original version-1
/// format. Format version 2 is emitted if and only if the skipped list is
/// non-empty: its header is `ICSTUDIO_RESULTS\t2` and it carries one
/// `skipped\tNAME\tTYPE` record per skipped signal, in stored order,
/// immediately after the `run` record and before the `signal` records.
/// Both versions read back; version 1 yields an empty skipped list. A
/// version-2 header with no `skipped` records is refused as an unsupported
/// header, because the serializer never emits that shape (and the recorded
/// oracle `bad-header` case pins exactly that refusal).
pub struct ResultCodec;

impl ResultCodec {
    const MAGIC: &'static str = "ICSTUDIO_RESULTS";
    const VERSION: u32 = 1;
    const VERSION_2: u32 = 2;

    pub fn serialize(results: &ResultSet) -> Result<String, ResultError> {
        results.validate()?;
        let manifest = results.manifest();
        let version = if results.skipped().is_empty() {
            Self::VERSION
        } else {
            Self::VERSION_2
        };
        let mut output = String::new();
        output.push_str(&format!("{}\t{}\n", Self::MAGIC, version));
        output.push_str(&format!(
            "run\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            escape(&manifest.run_id),
            escape(&manifest.project_id),
            manifest.project_revision,
            escape(&manifest.analysis),
            escape(&manifest.input_hash),
            escape(&manifest.solver),
            escape(&manifest.solver_version)
        ));
        for skipped in results.skipped() {
            // `validate` above already rejects control characters in the
            // name token; this guard names the refusal at the point of
            // serialization for any name the field codec could not carry.
            if skipped.name.chars().any(char::is_control) {
                return Err(invalid(format!(
                    "cannot serialize skipped signal '{}': name contains control characters the result field codec cannot represent",
                    skipped.name
                )));
            }
            output.push_str(&format!(
                "skipped\t{}\t{}\n",
                escape(&skipped.name),
                skipped.var_type
            ));
        }
        for signal in results.signals().values() {
            output.push_str(&format!(
                "signal\t{}\t{}\t{}\n",
                escape(&signal.name),
                escape(&signal.unit),
                signal.values.len()
            ));
            for index in 0..signal.values.len() {
                output.push_str(&format!(
                    "sample\t{:016x}\t{:016x}\n",
                    signal.axis[index].to_bits(),
                    signal.values[index].to_bits()
                ));
            }
        }
        Ok(output)
    }

    pub fn deserialize(input: &str) -> Result<ResultSet, ResultError> {
        let lines: Vec<&str> = input.lines().collect();
        let Some(header) = lines.first() else {
            return Err(invalid("result database is empty"));
        };
        let version = if *header == format!("{}\t{}", Self::MAGIC, Self::VERSION) {
            Self::VERSION
        } else if *header == format!("{}\t{}", Self::MAGIC, Self::VERSION_2) {
            Self::VERSION_2
        } else {
            return Err(invalid(format!("unsupported result header '{header}'")));
        };
        if lines.len() < 2 {
            return Err(invalid("result run record is missing"));
        }
        let run: Vec<&str> = lines[1].split('\t').collect();
        if run.len() != 8 || run[0] != "run" {
            return Err(invalid("invalid result run record"));
        }
        let manifest = RunManifest {
            run_id: unescape(run[1])?,
            project_id: unescape(run[2])?,
            project_revision: parse_revision(run[3])?,
            analysis: unescape(run[4])?,
            input_hash: unescape(run[5])?,
            solver: unescape(run[6])?,
            solver_version: unescape(run[7])?,
        };

        let mut skipped = Vec::new();
        let mut cursor = 2usize;
        if version == Self::VERSION_2 {
            // `skipped` records sit between the run record and the first
            // signal record. The serializer emits version 2 only with at
            // least one such record, so a version-2 text with none is
            // refused below with the unsupported-header error the recorded
            // oracle `bad-header` case pins.
            while cursor < lines.len() {
                let fields: Vec<&str> = lines[cursor].split('\t').collect();
                if fields.first().copied() != Some("skipped") {
                    break;
                }
                if fields.len() != 3 {
                    return Err(invalid(format!(
                        "invalid skipped record at line {}",
                        cursor + 1
                    )));
                }
                skipped.push(SkippedSignal {
                    name: unescape(fields[1])?,
                    var_type: parse_skipped_var_type(fields[2])?,
                });
                cursor += 1;
            }
            if skipped.is_empty() {
                return Err(invalid(format!("unsupported result header '{header}'")));
            }
        }

        let mut signals = Vec::new();
        while cursor < lines.len() {
            let fields: Vec<&str> = lines[cursor].split('\t').collect();
            if fields.len() != 4 || fields[0] != "signal" {
                return Err(invalid(format!(
                    "invalid signal record at line {}",
                    cursor + 1
                )));
            }
            let name = unescape(fields[1])?;
            let unit = unescape(fields[2])?;
            let count = parse_count(fields[3])? as usize;
            cursor += 1;
            let mut axis = Vec::with_capacity(count.min(4096));
            let mut values = Vec::with_capacity(count.min(4096));
            for _ in 0..count {
                if cursor >= lines.len() {
                    return Err(invalid(format!("signal '{name}' is truncated")));
                }
                let sample_fields: Vec<&str> = lines[cursor].split('\t').collect();
                if sample_fields.len() != 3 || sample_fields[0] != "sample" {
                    return Err(invalid(format!(
                        "invalid sample record at line {}",
                        cursor + 1
                    )));
                }
                axis.push(f64::from_bits(parse_bits(sample_fields[1])?));
                values.push(f64::from_bits(parse_bits(sample_fields[2])?));
                cursor += 1;
            }
            signals.push(Signal {
                name,
                unit,
                axis,
                values,
            });
        }
        let mut set = ResultSet::new(manifest, signals)?;
        set.set_skipped(skipped)?;
        Ok(set)
    }
}

fn parse_revision(value: &str) -> Result<u64, ResultError> {
    value
        .parse::<u64>()
        .map_err(|_| invalid(format!("invalid project revision '{value}'")))
}

fn parse_skipped_var_type(value: &str) -> Result<u8, ResultError> {
    value
        .parse::<u8>()
        .map_err(|_| invalid(format!("invalid skipped signal type '{value}'")))
}

fn parse_count(value: &str) -> Result<u32, ResultError> {
    value
        .parse::<u32>()
        .map_err(|_| invalid(format!("invalid signal sample count '{value}'")))
}

fn parse_bits(value: &str) -> Result<u64, ResultError> {
    if value.len() != 16 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid(format!("invalid IEEE-754 bit pattern '{value}'")));
    }
    Ok(u64::from_str_radix(value, 16).expect("validated hex digits"))
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape(value: &str) -> Result<String, ResultError> {
    let mut output = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match chars.next() {
            Some('\\') => output.push('\\'),
            Some('t') => output.push('\t'),
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some(other) => {
                return Err(invalid(format!(
                    "unsupported result field escape '\\{other}'"
                )));
            }
            None => return Err(invalid("unterminated result field escape")),
        }
    }
    Ok(output)
}

/// Atomic file store for one run's result manifest.
pub struct ResultStore;

impl ResultStore {
    pub const MANIFEST: &'static str = "manifest.icres";

    pub fn save(root: &Path, results: &ResultSet) -> Result<PathBuf, ResultError> {
        let serialized = ResultCodec::serialize(results)?;
        std::fs::create_dir_all(root)?;
        let destination = root.join(Self::MANIFEST);
        let temporary = root.join(format!("{}.tmp", Self::MANIFEST));
        std::fs::write(&temporary, serialized)?;
        std::fs::rename(&temporary, &destination)?;
        Ok(destination)
    }

    pub fn open(root: &Path) -> Result<ResultSet, ResultError> {
        let text = std::fs::read_to_string(root.join(Self::MANIFEST))?;
        ResultCodec::deserialize(&text)
    }

    /// Lists the sorted run ids stored directly under a results `root`.
    ///
    /// A run is a subdirectory containing a [`Self::MANIFEST`] file; other
    /// entries are ignored. A missing root is an empty store, so a project
    /// that has never persisted a result lists nothing rather than failing.
    pub fn list(root: &Path) -> Result<Vec<String>, ResultError> {
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut runs = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() || !entry.path().join(Self::MANIFEST).is_file() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str() {
                runs.push(name.to_string());
            }
        }
        runs.sort();
        Ok(runs)
    }

    /// Bounded one-line summary text: run id, project revision, signal count,
    /// and total sample count.
    ///
    /// The run id is capped at 128 characters so the text stays bounded even
    /// for the longest provenance token the result model accepts.
    pub fn summary(results: &ResultSet) -> String {
        const MAX_RUN_ID: usize = 128;
        let manifest = results.manifest();
        let mut run_id: String = manifest.run_id.chars().take(MAX_RUN_ID).collect();
        if run_id.len() < manifest.run_id.len() {
            run_id.push_str("...");
        }
        let samples: usize = results
            .signals()
            .values()
            .map(|signal| signal.values.len())
            .sum();
        format!(
            "run {run_id} revision {}: {} signals, {samples} samples",
            manifest.project_revision,
            results.signals().len()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> ResultSet {
        let manifest = RunManifest {
            run_id: "run-1".into(),
            project_id: "0123456789abcdef0123456789abcdef".into(),
            project_revision: 3,
            analysis: "transient".into(),
            input_hash: "deadbeef".into(),
            solver: "reference".into(),
            solver_version: "0.1.0".into(),
        };
        ResultSet::new(
            manifest,
            [Signal {
                name: "v(out)".into(),
                unit: "V".into(),
                axis: vec![0.0, 1.0e-9, 2.0e-9],
                values: vec![0.0, 0.7, 1.2],
            }],
        )
        .unwrap()
    }

    #[test]
    fn exact_float_round_trip_is_deterministic() {
        let first = ResultCodec::serialize(&fixture()).unwrap();
        let decoded = ResultCodec::deserialize(&first).unwrap();
        assert_eq!(first, ResultCodec::serialize(&decoded).unwrap());
        assert_eq!(fixture().signals(), decoded.signals());
    }

    #[test]
    fn signed_zero_and_subnormals_survive_exactly() {
        let set = ResultSet::new(
            fixture().manifest().clone(),
            [Signal {
                name: "i(vdd)".into(),
                unit: "A".into(),
                axis: vec![-0.0, 5.0e-324],
                values: vec![f64::MIN_POSITIVE, -0.0],
            }],
        )
        .unwrap();
        let decoded = ResultCodec::deserialize(&ResultCodec::serialize(&set).unwrap()).unwrap();
        assert_eq!(
            (-0.0f64).to_bits(),
            decoded.signals()["i(vdd)"].axis[0].to_bits()
        );
    }

    #[test]
    fn codec_v2_round_trip_preserves_skipped_in_order() {
        let mut set = fixture();
        // Stored order is deliberately not name order: the codec preserves
        // attachment order verbatim.
        set.set_skipped(vec![
            SkippedSignal {
                name: "top.zeta".into(),
                var_type: 21,
            },
            SkippedSignal {
                name: "top.alpha".into(),
                var_type: 21,
            },
        ])
        .unwrap();
        let text = ResultCodec::serialize(&set).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("ICSTUDIO_RESULTS\t2"));
        assert!(lines.next().unwrap().starts_with("run\t"));
        assert_eq!(lines.next(), Some("skipped\ttop.zeta\t21"));
        assert_eq!(lines.next(), Some("skipped\ttop.alpha\t21"));
        assert!(lines.next().unwrap().starts_with("signal\t"));
        let decoded = ResultCodec::deserialize(&text).unwrap();
        assert_eq!(decoded.skipped(), set.skipped());
        assert_eq!(decoded.signals(), set.signals());
        assert_eq!(text, ResultCodec::serialize(&decoded).unwrap());
        // The oracle-frozen summary shape does not mention skipped entries.
        assert_eq!(
            set.summary_json().unwrap(),
            fixture().summary_json().unwrap()
        );
    }

    #[test]
    fn codec_v1_is_unchanged_for_all_numeric_sets() {
        let text = ResultCodec::serialize(&fixture()).unwrap();
        assert!(
            text.starts_with("ICSTUDIO_RESULTS\t1\n"),
            "header: {text:?}"
        );
        assert!(!text.contains("skipped\t"), "{text}");
        let decoded = ResultCodec::deserialize(&text).unwrap();
        assert!(decoded.skipped().is_empty());
        assert_eq!(text, ResultCodec::serialize(&decoded).unwrap());
        // A version-2 header with no skipped records is refused as an
        // unsupported header: the serializer never emits that shape, and
        // the recorded oracle `bad-header` case pins this refusal.
        let v2 = format!(
            "ICSTUDIO_RESULTS\t2{}",
            &text["ICSTUDIO_RESULTS\t1".len()..]
        );
        let error = ResultCodec::deserialize(&v2).unwrap_err();
        assert_eq!(error.0, "unsupported result header 'ICSTUDIO_RESULTS\t2'");
    }

    #[test]
    fn set_skipped_validates_and_leaves_previous_list_on_error() {
        let mut set = fixture();
        set.set_skipped(vec![SkippedSignal {
            name: "top.label".into(),
            var_type: 21,
        }])
        .unwrap();
        // Duplicate within the list.
        let error = set
            .set_skipped(vec![
                SkippedSignal {
                    name: "top.a".into(),
                    var_type: 21,
                },
                SkippedSignal {
                    name: "top.a".into(),
                    var_type: 21,
                },
            ])
            .unwrap_err();
        assert_eq!(error.0, "duplicate skipped signal 'top.a'");
        // Collision with a kept signal.
        let error = set
            .set_skipped(vec![SkippedSignal {
                name: "v(out)".into(),
                var_type: 21,
            }])
            .unwrap_err();
        assert_eq!(error.0, "skipped signal 'v(out)' duplicates a kept signal");
        // Empty name.
        let error = set
            .set_skipped(vec![SkippedSignal {
                name: String::new(),
                var_type: 21,
            }])
            .unwrap_err();
        assert_eq!(
            error.0,
            "skipped signal must be 1 to 256 printable characters"
        );
        assert_eq!(
            set.skipped(),
            [SkippedSignal {
                name: "top.label".into(),
                var_type: 21,
            }]
        );
    }

    #[test]
    fn save_and_open_preserve_skipped() {
        let mut set = fixture();
        set.set_skipped(vec![SkippedSignal {
            name: "top.label".into(),
            var_type: 21,
        }])
        .unwrap();
        let directory = temporary("save-skipped");
        ResultStore::save(&directory, &set).unwrap();
        let opened = ResultStore::open(&directory).unwrap();
        assert_eq!(opened.skipped(), set.skipped());
        assert_eq!(opened.signals(), set.signals());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn mismatched_vectors_are_rejected() {
        let error = ResultSet::new(
            fixture().manifest().clone(),
            [Signal {
                name: "v(out)".into(),
                unit: "V".into(),
                axis: vec![0.0, 1.0],
                values: vec![0.0],
            }],
        )
        .unwrap_err();
        assert_eq!(
            error.0,
            "signal 'v(out)' axis/value length mismatch: 2 versus 1"
        );
    }

    #[test]
    fn save_and_open_preserve_provenance_and_summary() {
        let directory = temporary("save");
        ResultStore::save(&directory, &fixture()).unwrap();
        let opened = ResultStore::open(&directory).unwrap();
        assert_eq!(
            fixture().summary_json().unwrap(),
            opened.summary_json().unwrap()
        );
        assert_eq!(
            opened.summary_json().unwrap(),
            "{\"runId\":\"run-1\",\"projectId\":\"0123456789abcdef0123456789abcdef\",\"projectRevision\":3,\"analysis\":\"transient\",\"solver\":\"reference\",\"signalCount\":1,\"sampleCount\":3}"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    fn temporary(label: &str) -> std::path::PathBuf {
        // Digits only: the debug format of SystemTime contains characters Windows
        // forbids in file names.
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "icstudio-results-{label}-{}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn list_returns_sorted_runs_and_ignores_other_entries() {
        let root = temporary("list");
        ResultStore::save(&root.join("run-b"), &fixture()).unwrap();
        ResultStore::save(&root.join("run-a"), &fixture()).unwrap();
        // A directory without a manifest and a plain file are not runs.
        std::fs::create_dir_all(root.join("not-a-run")).unwrap();
        std::fs::write(root.join("stray.txt"), "x").unwrap();
        assert_eq!(
            ResultStore::list(&root).unwrap(),
            ["run-a".to_string(), "run-b".to_string()]
        );
        // A missing root is an empty store.
        assert!(ResultStore::list(&root.join("missing")).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn summary_reports_counts_and_stays_bounded() {
        let fixture = fixture();
        assert_eq!(
            ResultStore::summary(&fixture),
            "run run-1 revision 3: 1 signals, 3 samples"
        );
        let long_manifest = RunManifest {
            run_id: "r".repeat(256),
            ..fixture.manifest().clone()
        };
        let long = ResultSet::new(long_manifest, fixture.signals().values().cloned()).unwrap();
        let summary = ResultStore::summary(&long);
        assert!(summary.len() <= 200, "summary is bounded: {summary}");
        assert!(summary.contains("..."), "a truncated run id is marked");
    }
}
