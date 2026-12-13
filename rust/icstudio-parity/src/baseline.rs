//! Signed benchmark baseline for the parity harness.
//!
//! A baseline records every parity measurement (`engine`, `check`, `value`,
//! `tolerance`) of one deterministic harness run together with the harness
//! version. It carries no timestamp and no git metadata, so it is stable
//! across clones and machines. Verification recomputes the harness and fails
//! when a recorded check is missing, a new check is unrecorded, or a
//! measurement drifts outside its tolerance.
//!
//! Integrity is two-layered and dependency-free:
//!
//! - `manifest_sha256` is the SHA-256 of the canonical baseline payload
//!   (everything except the signature and the manifest itself), so any edit
//!   is detectable;
//! - `signature` is `"unsigned"`, or `"hmac-sha256:<hex>"` when a key was
//!   supplied through `ICSTUDIO_BASELINE_KEY` at record time. Verifying a
//!   signed baseline requires the same key; the real signing key is
//!   user-provided and is never stored in this repository.
//!
//! SHA-256 and HMAC-SHA256 are implemented here (FIPS 180-4 and RFC 2104)
//! because the workspace has no cryptographic dependency.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::{Audit, Check, TOOL, TOOL_VERSION, audit::toml_string};

/// Repository-relative location of the recorded baseline.
pub const BASELINE_RELATIVE_PATH: &str = ".project/benchmarks/baseline.toml";
/// Environment variable holding the user-provided signing key.
pub const KEY_ENV: &str = "ICSTUDIO_BASELINE_KEY";
/// Prefix of an HMAC-SHA256 signature.
const HMAC_PREFIX: &str = "hmac-sha256:";
/// Marker of an unsigned baseline.
const UNSIGNED: &str = "unsigned";

/// Absolute path of the recorded baseline in this source tree.
pub fn default_baseline_path() -> PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(BASELINE_RELATIVE_PATH)
}

/// How a baseline was authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signature {
    /// No key was available (or the baseline carries no signature).
    Unsigned,
    /// The HMAC-SHA256 signature verified with the supplied key.
    HmacSha256,
}

impl Signature {
    pub fn as_str(self) -> &'static str {
        match self {
            Signature::Unsigned => "unsigned",
            Signature::HmacSha256 => "hmac-sha256",
        }
    }
}

/// One recorded parity measurement.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineEntry {
    pub engine: String,
    pub name: String,
    pub value: f64,
    pub tolerance: f64,
}

/// A complete recorded baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct Baseline {
    pub schema_version: u64,
    pub tool: String,
    pub tool_version: String,
    pub harness: String,
    pub signature: String,
    pub manifest_sha256: String,
    pub checks: Vec<BaselineEntry>,
}

impl Baseline {
    /// Records a baseline from a fully passing harness run.
    ///
    /// A failing run is refused: a baseline of failed checks would freeze a
    /// broken measurement as the reference.
    pub fn from_audit(audit: &Audit) -> Result<Baseline, String> {
        if !audit.all_passed() {
            let failures: Vec<String> = audit
                .checks
                .iter()
                .filter(|check| !check.passed)
                .map(|check| format!("{}/{}", check.engine, check.name))
                .collect();
            return Err(format!(
                "refusing to record a baseline from a failing harness run: {failures:?}"
            ));
        }
        let mut checks = Vec::with_capacity(audit.checks.len());
        for check in &audit.checks {
            if !check.measured.is_finite() || !check.tolerance.is_finite() {
                return Err(format!(
                    "{}/{}: non-finite measurement or tolerance",
                    check.engine, check.name
                ));
            }
            checks.push(BaselineEntry {
                engine: check.engine.clone(),
                name: check.name.clone(),
                value: check.measured,
                tolerance: check.tolerance,
            });
        }
        let mut baseline = Baseline {
            schema_version: 1,
            tool: TOOL.to_string(),
            tool_version: TOOL_VERSION.to_string(),
            harness:
                "icstudio-parity registry: one deterministic run, no timestamps, no git metadata"
                    .to_string(),
            signature: UNSIGNED.to_string(),
            manifest_sha256: String::new(),
            checks,
        };
        baseline.refresh_manifest();
        Ok(baseline)
    }

    /// The canonical bytes covered by the manifest and the signature.
    ///
    /// It is exactly the metadata that describes the harness plus one block
    /// per check, in the audit's deterministic (engine, name) order.
    pub fn payload(&self) -> String {
        let mut out = self.metadata();
        for entry in &self.checks {
            out.push_str("\n[[check]]\n");
            out.push_str(&format!("engine = {}\n", toml_string(&entry.engine)));
            out.push_str(&format!("name = {}\n", toml_string(&entry.name)));
            out.push_str(&format!("value = {}\n", number(entry.value)));
            out.push_str(&format!("tolerance = {}\n", number(entry.tolerance)));
        }
        out
    }

    /// The header keys shared by the payload and the rendered file.
    fn metadata(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("schema_version = {}\n", self.schema_version));
        out.push_str(&format!("tool = {}\n", toml_string(&self.tool)));
        out.push_str(&format!(
            "tool_version = {}\n",
            toml_string(&self.tool_version)
        ));
        out.push_str(&format!("harness = {}\n", toml_string(&self.harness)));
        out
    }

    /// Recomputes `manifest_sha256` from the current payload.
    pub fn refresh_manifest(&mut self) {
        self.manifest_sha256 = hex(&sha256(self.payload().as_bytes()));
    }

    /// Signs the baseline with a user-provided key.
    pub fn sign(&mut self, key: &[u8]) {
        let mac = hmac_sha256(key, self.payload().as_bytes());
        self.signature = format!("{HMAC_PREFIX}{}", hex(&mac));
    }

    /// Verifies that the recorded manifest matches the current payload.
    pub fn verify_manifest(&self) -> Result<(), String> {
        let computed = hex(&sha256(self.payload().as_bytes()));
        if constant_time_eq(computed.as_bytes(), self.manifest_sha256.as_bytes()) {
            Ok(())
        } else {
            Err(format!(
                "baseline manifest mismatch: recorded {}, computed {computed}; the file was edited",
                self.manifest_sha256
            ))
        }
    }

    /// Verifies the manifest and then the signature (if any).
    ///
    /// An unsigned baseline verifies as [`Signature::Unsigned`]. A signed
    /// baseline fails without the key and fails with a different key.
    pub fn verify_signature(&self, key: Option<&[u8]>) -> Result<Signature, String> {
        self.verify_manifest()?;
        if self.signature == UNSIGNED {
            return Ok(Signature::Unsigned);
        }
        let expected = self
            .signature
            .strip_prefix(HMAC_PREFIX)
            .ok_or_else(|| format!("invalid baseline signature: {}", self.signature))?;
        let Some(key) = key else {
            return Err(format!(
                "baseline is signed but {KEY_ENV} is not set; verification requires the key that signed it"
            ));
        };
        let actual = hex(&hmac_sha256(key, self.payload().as_bytes()));
        if constant_time_eq(actual.as_bytes(), expected.as_bytes()) {
            Ok(Signature::HmacSha256)
        } else {
            Err("baseline signature mismatch: wrong key or tampered baseline".to_string())
        }
    }

    /// Compares the baseline with a fresh harness run.
    ///
    /// Drift is `|fresh - recorded| > tolerance * max(|recorded|, 1)` for a
    /// non-zero tolerance (exact equality at tolerance 0), or a fresh check
    /// that fails its own analytic criterion. A changed check set also counts
    /// as drift: the baseline must be re-recorded when the registry changes.
    /// An empty result means the run matches the baseline.
    pub fn drift(&self, audit: &Audit) -> Vec<String> {
        let mut problems = Vec::new();
        if self.tool_version != TOOL_VERSION {
            problems.push(format!(
                "harness version changed: baseline {}, current {TOOL_VERSION}",
                self.tool_version
            ));
        }
        let mut fresh: BTreeMap<(&str, &str), &Check> = audit
            .checks
            .iter()
            .map(|check| ((check.engine.as_str(), check.name.as_str()), check))
            .collect();
        for entry in &self.checks {
            let Some(check) = fresh.remove(&(entry.engine.as_str(), entry.name.as_str())) else {
                problems.push(format!(
                    "{}/{}: recorded in the baseline but not produced by the harness (re-record)",
                    entry.engine, entry.name
                ));
                continue;
            };
            if !check.passed {
                problems.push(format!(
                    "{}/{}: the harness check fails: {}",
                    entry.engine, entry.name, check.detail
                ));
                continue;
            }
            let allowed = if entry.tolerance == 0.0 {
                0.0
            } else {
                entry.tolerance * entry.value.abs().max(1.0)
            };
            let difference = (check.measured - entry.value).abs();
            if difference > allowed {
                problems.push(format!(
                    "{}/{}: recorded {} measured {} (allowed drift {}, difference {difference})",
                    entry.engine, entry.name, entry.value, check.measured, allowed
                ));
            }
        }
        for ((engine, name), _) in fresh {
            problems.push(format!(
                "{engine}/{name}: produced by the harness but not recorded in the baseline (re-record)"
            ));
        }
        problems
    }

    /// Deterministic TOML rendering (fixed key order, no timestamps).
    pub fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("# ICStudio signed benchmark baseline (M7).\n");
        out.push_str("# Generated deterministically by icstudio-parity; do not edit by hand.\n");
        out.push_str(
            "# Record: cargo run -p icstudio-parity -- --record-baseline .project/benchmarks/baseline.toml\n",
        );
        out.push_str(
            "# Sign:   ICSTUDIO_BASELINE_KEY=<key> cargo run -p icstudio-parity -- --record-baseline .project/benchmarks/baseline.toml\n",
        );
        out.push_str(
            "# The real signing key is user-provided; it is never stored in this repository.\n",
        );
        out.push_str(&format!(
            "# Harness {}. Drift: |fresh - recorded| > tolerance * max(|recorded|, 1); exact at tolerance 0.\n",
            self.tool_version
        ));
        out.push_str(&self.metadata());
        out.push_str(&format!("signature = {}\n", toml_string(&self.signature)));
        out.push_str(&format!(
            "manifest_sha256 = {}\n",
            toml_string(&self.manifest_sha256)
        ));
        for entry in &self.checks {
            out.push_str("\n[[check]]\n");
            out.push_str(&format!("engine = {}\n", toml_string(&entry.engine)));
            out.push_str(&format!("name = {}\n", toml_string(&entry.name)));
            out.push_str(&format!("value = {}\n", number(entry.value)));
            out.push_str(&format!("tolerance = {}\n", number(entry.tolerance)));
        }
        out
    }

    /// Parses the baseline format rendered by [`Baseline::render`].
    ///
    /// The parser is strict: unknown keys, duplicate keys, missing fields,
    /// malformed numbers, and invalid signatures are rejected.
    pub fn parse(text: &str) -> Result<Baseline, String> {
        let mut schema_version: Option<u64> = None;
        let mut tool: Option<String> = None;
        let mut tool_version: Option<String> = None;
        let mut harness: Option<String> = None;
        let mut signature: Option<String> = None;
        let mut manifest_sha256: Option<String> = None;
        let mut checks: Vec<BaselineEntry> = Vec::new();
        let mut current: Option<PartialEntry> = None;
        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[check]]" {
                if let Some(partial) = current.take() {
                    checks.push(partial.finish(line_number)?);
                }
                current = Some(PartialEntry::default());
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!(
                    "line {line_number}: expected 'key = value': {line}"
                ));
            };
            let key = key.trim();
            let value = value.trim();
            match &mut current {
                Some(partial) => partial.set(key, value, line_number)?,
                None => match key {
                    "schema_version" => set_once(
                        &mut schema_version,
                        value.parse::<u64>().map_err(|error| {
                            format!("line {line_number}: invalid schema_version: {error}")
                        })?,
                        key,
                        line_number,
                    )?,
                    "tool" => set_once(
                        &mut tool,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "tool_version" => set_once(
                        &mut tool_version,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "harness" => set_once(
                        &mut harness,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "signature" => set_once(
                        &mut signature,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    "manifest_sha256" => set_once(
                        &mut manifest_sha256,
                        parse_string(value, line_number)?,
                        key,
                        line_number,
                    )?,
                    other => {
                        return Err(format!(
                            "line {line_number}: unknown baseline key '{other}'"
                        ));
                    }
                },
            }
        }
        if let Some(partial) = current.take() {
            checks.push(partial.finish(text.lines().count().max(1))?);
        }
        let baseline = Baseline {
            schema_version: schema_version.ok_or("missing schema_version")?,
            tool: tool.ok_or("missing tool")?,
            tool_version: tool_version.ok_or("missing tool_version")?,
            harness: harness.ok_or("missing harness")?,
            signature: signature.ok_or("missing signature")?,
            manifest_sha256: manifest_sha256.ok_or("missing manifest_sha256")?,
            checks,
        };
        baseline.validate()?;
        Ok(baseline)
    }

    fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err(format!(
                "unsupported baseline schema version {}",
                self.schema_version
            ));
        }
        if self.tool != TOOL {
            return Err(format!(
                "baseline tool is '{}', expected '{TOOL}'",
                self.tool
            ));
        }
        if self.tool_version.is_empty() {
            return Err("baseline tool_version is empty".to_string());
        }
        if self.manifest_sha256.len() != 64
            || !self
                .manifest_sha256
                .chars()
                .all(|character| character.is_ascii_hexdigit() && !character.is_ascii_uppercase())
        {
            return Err(format!(
                "manifest_sha256 is not 64 lowercase hex characters: {}",
                self.manifest_sha256
            ));
        }
        if self.signature != UNSIGNED {
            let hex = self
                .signature
                .strip_prefix(HMAC_PREFIX)
                .ok_or_else(|| format!("invalid signature: {}", self.signature))?;
            if hex.len() != 64
                || !hex.chars().all(|character| {
                    character.is_ascii_hexdigit() && !character.is_ascii_uppercase()
                })
            {
                return Err(format!(
                    "signature is not '{HMAC_PREFIX}<64 lowercase hex>': {}",
                    self.signature
                ));
            }
        }
        if self.checks.is_empty() {
            return Err("baseline records no checks".to_string());
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.checks {
            if entry.engine.is_empty() || entry.name.is_empty() {
                return Err("baseline entry has an empty engine or name".to_string());
            }
            if !entry.value.is_finite() || !entry.tolerance.is_finite() {
                return Err(format!(
                    "{}/{}: non-finite value or tolerance",
                    entry.engine, entry.name
                ));
            }
            if !seen.insert((entry.engine.as_str(), entry.name.as_str())) {
                return Err(format!(
                    "duplicate baseline entry {}/{}",
                    entry.engine, entry.name
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct PartialEntry {
    engine: Option<String>,
    name: Option<String>,
    value: Option<f64>,
    tolerance: Option<f64>,
}

impl PartialEntry {
    fn set(&mut self, key: &str, value: &str, line_number: usize) -> Result<(), String> {
        match key {
            "engine" => set_once(
                &mut self.engine,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "name" => set_once(
                &mut self.name,
                parse_string(value, line_number)?,
                key,
                line_number,
            ),
            "value" => set_once(
                &mut self.value,
                parse_number(value, line_number)?,
                key,
                line_number,
            ),
            "tolerance" => set_once(
                &mut self.tolerance,
                parse_number(value, line_number)?,
                key,
                line_number,
            ),
            other => Err(format!("line {line_number}: unknown check key '{other}'")),
        }
    }

    fn finish(self, line_number: usize) -> Result<BaselineEntry, String> {
        Ok(BaselineEntry {
            engine: self
                .engine
                .ok_or_else(|| format!("check ending at line {line_number} is missing engine"))?,
            name: self
                .name
                .ok_or_else(|| format!("check ending at line {line_number} is missing name"))?,
            value: self
                .value
                .ok_or_else(|| format!("check ending at line {line_number} is missing value"))?,
            tolerance: self.tolerance.ok_or_else(|| {
                format!("check ending at line {line_number} is missing tolerance")
            })?,
        })
    }
}

fn set_once<T>(
    slot: &mut Option<T>,
    value: T,
    key: &str,
    line_number: usize,
) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("line {line_number}: duplicate key '{key}'"));
    }
    Ok(())
}

fn parse_string(value: &str, line_number: usize) -> Result<String, String> {
    let inner = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or_else(|| format!("line {line_number}: expected a TOML basic string, got {value}"))?;
    let mut out = String::with_capacity(inner.len());
    let mut characters = inner.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let digits: String = characters.by_ref().take(4).collect();
                let code = u32::from_str_radix(&digits, 16).map_err(|error| {
                    format!("line {line_number}: invalid \\u escape '{digits}': {error}")
                })?;
                let character = char::from_u32(code)
                    .ok_or_else(|| format!("line {line_number}: invalid \\u escape '{digits}'"))?;
                out.push(character);
            }
            other => {
                return Err(format!(
                    "line {line_number}: unsupported string escape \\{}",
                    other.map_or_else(|| "<end>".to_string(), |c| c.to_string())
                ));
            }
        }
    }
    Ok(out)
}

fn parse_number(value: &str, line_number: usize) -> Result<f64, String> {
    let number: f64 = value
        .parse()
        .map_err(|error| format!("line {line_number}: invalid number '{value}': {error}"))?;
    if !number.is_finite() {
        return Err(format!("line {line_number}: non-finite number '{value}'"));
    }
    Ok(number)
}

/// Renders a finite f64 exactly as the parity audit does (shortest round trip).
fn number(value: f64) -> String {
    debug_assert!(value.is_finite());
    format!("{value}")
}

/// Reads and fully verifies a baseline file against a fresh harness run.
pub fn verify_file(path: &std::path::Path, key: Option<&[u8]>) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let baseline = Baseline::parse(&text)
        .map_err(|error| format!("invalid baseline {}: {error}", path.display()))?;
    let signature = baseline.verify_signature(key)?;
    let audit = crate::run_audit();
    let drift = baseline.drift(&audit);
    if !drift.is_empty() {
        return Err(format!(
            "baseline drift in {}:\n{}",
            path.display(),
            drift.join("\n")
        ));
    }
    Ok(format!(
        "baseline verified: {} checks within tolerance, signature {}, harness {}",
        baseline.checks.len(),
        signature.as_str(),
        baseline.tool_version
    ))
}

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4) and HMAC-SHA256 (RFC 2104), dependency-free.
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_INITIAL: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state = SHA256_INITIAL;
    let (blocks, remainder) = data.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut tail = [0u8; 128];
    tail[..remainder.len()].copy_from_slice(remainder);
    tail[remainder.len()] = 0x80;
    let tail_length = if remainder.len() < 56 { 64 } else { 128 };
    let bit_length = (data.len() as u64).wrapping_mul(8);
    tail[tail_length - 8..tail_length].copy_from_slice(&bit_length.to_be_bytes());
    for block in tail[..tail_length].as_chunks::<64>().0 {
        compress(&mut state, block);
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn compress(state: &mut [u32; 8], block: &[u8]) {
    debug_assert_eq!(block.len(), 64);
    let mut schedule = [0u32; 64];
    for (index, word) in schedule.iter_mut().take(16).enumerate() {
        let offset = index * 4;
        *word = u32::from_be_bytes([
            block[offset],
            block[offset + 1],
            block[offset + 2],
            block[offset + 3],
        ]);
    }
    for index in 16..64 {
        let s0 = schedule[index - 15].rotate_right(7)
            ^ schedule[index - 15].rotate_right(18)
            ^ (schedule[index - 15] >> 3);
        let s1 = schedule[index - 2].rotate_right(17)
            ^ schedule[index - 2].rotate_right(19)
            ^ (schedule[index - 2] >> 10);
        schedule[index] = schedule[index - 16]
            .wrapping_add(s0)
            .wrapping_add(schedule[index - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for index in 0..64 {
        let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choice = (e & f) ^ (!e & g);
        let temp1 = h
            .wrapping_add(sum1)
            .wrapping_add(choice)
            .wrapping_add(SHA256_K[index])
            .wrapping_add(schedule[index]);
        let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = sum0.wrapping_add(majority);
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

/// HMAC-SHA256 of `message` under `key` (RFC 2104).
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut key_block = [0u8; BLOCK];
    if key.len() > BLOCK {
        key_block[..32].copy_from_slice(&sha256(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + message.len());
    inner.extend(key_block.iter().map(|byte| byte ^ 0x36));
    inner.extend_from_slice(message);
    let inner_digest = sha256(&inner);
    let mut outer = Vec::with_capacity(BLOCK + 32);
    outer.extend(key_block.iter().map(|byte| byte ^ 0x5c));
    outer.extend_from_slice(&inner_digest);
    sha256(&outer)
}

/// Lowercase hex encoding.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}
