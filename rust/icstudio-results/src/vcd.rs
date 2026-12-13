//! VCD (Value Change Dump) waveform import and export.
//!
//! # Split with `icstudio-spice`
//!
//! `DigitalTrace` lives in `icstudio-spice`, which depends on this crate, so
//! this crate cannot reference it without a dependency cycle. The format
//! therefore lives here over the neutral four-state [`VcdTrace`]: [`write_vcd`]
//! serializes it and [`read_vcd`] imports any VCD into a [`ResultSet`].
//! `icstudio-spice` adds the small `DigitalTrace::to_vcd` adapter that maps its
//! `Logic` values onto [`VcdScalar`] and calls [`write_vcd`].
//!
//! # Bounded subset
//!
//! The reader accepts the standard header sections (`$timescale`, `$date`,
//! `$version`, `$comment`), nested `$scope`/`$upscope`, `$var` declarations of
//! any width, `$enddefinitions`, `#timestamp` markers, scalar changes (`0 1 x
//! z`), binary vector changes (`b1010`), and the `$dumpvars`/`$dumpall`/
//! `$dumpon`/`$dumpoff` change sections. Real-valued changes (`r1.5`) are
//! rejected. It enforces at most [`VCD_MAX_SIGNALS`] declared nets, at most
//! [`VCD_MAX_SAMPLES`] stored changes and signal-by-timestamp samples, and
//! non-decreasing timestamps.
//!
//! Imported signals use the flattened hierarchical name (`top.u1.net`), keep
//! timestamp numbers exactly as written (in the file's `$timescale` units;
//! they are not converted to seconds), and map `0` to `0.0`, `1` to `1.0`, and
//! `x`/`z` to NaN. A binary vector becomes its unsigned integer value, or NaN
//! when any bit is `x`/`z`. Every declared net is sampled over the union of all
//! timestamps in the file, holding its last value; a net with no changes is
//! NaN (unknown) everywhere. Signal names are assigned the unit `logic`.
//!
//! The writer emits a `top` scope with 1-bit `wire` nets, a `1ns` timescale,
//! an initial unknown value for every net, and one change per recorded
//! transition. Only nets present in the trace are written.
//!
//! [`float_signals_to_vcd_trace`] adapts an analog [`ResultSet`] to that
//! writer: each sample becomes `1` at or above its threshold, `0` below it,
//! and `x` when NaN. The threshold is the caller's when given, otherwise the
//! midpoint of each signal's finite min/max (0.0 when a signal has no finite
//! samples). Sample times are the signal axis values verbatim, so they are
//! VCD timescale units of the written file (declared `1ns`), not converted
//! to seconds.
//!
//! FST (Fast Signal Trace) import is a bounded subset, documented on
//! [`read_fst`]: big-endian TLV blocks, a gzip-or-zlib hierarchy stream
//! (gzip when the payload starts `1f 8b`, as libfst writes it; zlib
//! otherwise, as this crate's earlier synthetic fixtures do),
//! zlib/raw geometry/bits/waves/time tables, and `FST_BL_VCDATA` /
//! `FST_BL_VCDATA_DYN_ALIAS` / `FST_BL_VCDATA_DYN_ALIAS2` value-change
//! blocks. Unsupported block and pack types fail the whole read with a
//! named error; string (`GEN_STRING`, 21) variables are the one documented
//! exception to "no dropped signal": they are skipped with their name and
//! type tag persisted in [`ResultSet::skipped`], never silently dropped.
//!
//! FST export ([`write_fst`]) emits the scalar, integer-vector, and real
//! subset that reader accepts: at most [`VCD_MAX_SIGNALS`] signals whose
//! samples lie on one shared, strictly increasing, finite, non-negative,
//! integer-valued axis. Per signal, classification runs in order: a signal
//! whose finite values are all at most 1 — including all-zero and all-NaN
//! signals — is a scalar; a signal whose values are all NaN or
//! non-negative integers exactly representable in `f64` (at most 2^53) with
//! some finite value above 1 is a vector whose width is the number of bits
//! needed for its maximum finite value; anything else (negative,
//! fractional, infinite, or above-2^53 values) is a real, emitted as raw
//! native-order `f64` bits, so every `f64` value — infinities and NaN
//! bit patterns included — is representable and round-trips bitwise.
//! On import, sparse-array (`VCD_SPARRAY`, 19) variables decode with vector
//! wire semantics matching GTKWave `fst2vcd`; type tag not preserved (unit
//! is `logic`) -- NOT sparse-array semantics. String (`GEN_STRING`, 21)
//! variables cannot be held by an `f64`-only signal without loss, so they
//! are skipped on import and recorded in [`ResultSet::skipped`] (flattened
//! name and type tag only, in hierarchy encounter order); the writer never
//! emits either type. The writer
//! declares timescale exponent 0 (1s units), so axis numbers are written
//! verbatim as timescale units and are not converted. The writer emits the
//! hierarchy as a gzip stream (libfst reads the hierarchy via `gzread`;
//! see [`write_fst`]), while the reader accepts both gzip and zlib
//! hierarchy streams. Both directions are checked against real GTKWave
//! files (`tests/fixtures/fst/`): the reader against `vcd2fst`-generated
//! fixtures, and the writer by feeding `write_fst` output to the real
//! `fst2vcd` (named-skip test when no such binary is available).

use std::collections::{BTreeMap, BTreeSet};

use crate::{ResultError, ResultSet, RunManifest, Signal, SkippedSignal};

/// Maximum number of nets a VCD file may declare.
pub const VCD_MAX_SIGNALS: usize = 256;
/// Maximum number of stored changes, and of signal-by-timestamp samples, in
/// one imported VCD.
pub const VCD_MAX_SAMPLES: usize = 1_000_000;

fn invalid(message: impl Into<String>) -> ResultError {
    ResultError(message.into())
}

fn line_error(line: usize, message: impl Into<String>) -> ResultError {
    invalid(format!("VCD line {line}: {}", message.into()))
}

/// One four-state scalar value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VcdScalar {
    /// Logic low.
    Zero,
    /// Logic high.
    One,
    /// Unknown.
    X,
    /// High impedance.
    Z,
}

impl VcdScalar {
    /// The lowercase VCD spelling (`"0"`, `"1"`, `"x"`, `"z"`).
    pub fn name(self) -> &'static str {
        match self {
            VcdScalar::Zero => "0",
            VcdScalar::One => "1",
            VcdScalar::X => "x",
            VcdScalar::Z => "z",
        }
    }

    /// Parses a VCD scalar character (case-insensitive).
    pub fn parse(text: char) -> Option<VcdScalar> {
        match text.to_ascii_lowercase() {
            '0' => Some(VcdScalar::Zero),
            '1' => Some(VcdScalar::One),
            'x' => Some(VcdScalar::X),
            'z' => Some(VcdScalar::Z),
            _ => None,
        }
    }

    /// Numeric value used by the imported result set: 0 or 1, NaN for `x`/`z`.
    pub fn to_f64(self) -> f64 {
        match self {
            VcdScalar::Zero => 0.0,
            VcdScalar::One => 1.0,
            VcdScalar::X | VcdScalar::Z => f64::NAN,
        }
    }
}

/// One scalar net and its transitions.
#[derive(Debug, Clone, PartialEq)]
pub struct VcdSignal {
    /// Net name written into the VCD file.
    pub name: String,
    /// `(time, value)` changes in time order.
    pub changes: Vec<(f64, VcdScalar)>,
}

/// A neutral four-state trace: the `DigitalTrace`-like input of [`write_vcd`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VcdTrace {
    /// Nets in declaration order.
    pub signals: Vec<VcdSignal>,
}

impl VcdTrace {
    /// An empty trace.
    pub fn new() -> VcdTrace {
        VcdTrace::default()
    }

    /// Appends one scalar net.
    pub fn signal(&mut self, name: &str, changes: Vec<(f64, VcdScalar)>) -> &mut VcdTrace {
        self.signals.push(VcdSignal {
            name: name.to_string(),
            changes,
        });
        self
    }
}

/// The VCD identifier for signal `index`: a base-94 number over the printable
/// ASCII range `!`..`~` (least significant character first).
fn identifier(index: usize) -> String {
    const FIRST: u8 = b'!';
    const COUNT: usize = 94;
    let mut index = index;
    let mut text = String::new();
    loop {
        text.push((FIRST + (index % COUNT) as u8) as char);
        index /= COUNT;
        if index == 0 {
            return text;
        }
    }
}

fn format_time(time: f64) -> String {
    if time == 0.0 {
        // Normalize negative zero; VCD times are non-negative anyway.
        "0".to_string()
    } else {
        format!("{time}")
    }
}

/// Serializes a four-state scalar trace as VCD text.
///
/// Times are written with their shortest decimal representation and are
/// expected to be finite and non-negative (the digital simulator guarantees
/// that). Every net starts as `x` at time zero, then each recorded change is
/// emitted at its timestamp. Signal names are written verbatim, so they should
/// not contain whitespace (the digital net names never do).
pub fn write_vcd(trace: &VcdTrace) -> String {
    let mut text = String::new();
    text.push_str("$timescale 1ns $end\n");
    text.push_str("$scope module top $end\n");
    for (index, signal) in trace.signals.iter().enumerate() {
        text.push_str(&format!(
            "$var wire 1 {} {} $end\n",
            identifier(index),
            signal.name
        ));
    }
    text.push_str("$upscope $end\n");
    text.push_str("$enddefinitions $end\n");
    text.push_str("#0\n");
    text.push_str("$dumpvars\n");
    for index in 0..trace.signals.len() {
        text.push_str(&format!("x{}\n", identifier(index)));
    }
    text.push_str("$end\n");

    let mut times: Vec<f64> = trace
        .signals
        .iter()
        .flat_map(|signal| signal.changes.iter().map(|(time, _)| *time))
        .collect();
    times.sort_by(f64::total_cmp);
    times.dedup();
    for time in times {
        // The dumpvars section already sits at time zero.
        if time != 0.0 {
            text.push_str(&format!("#{}\n", format_time(time)));
        }
        for (index, signal) in trace.signals.iter().enumerate() {
            for (change_time, value) in &signal.changes {
                if change_time.total_cmp(&time).is_eq() {
                    text.push_str(&format!("{}{}\n", value.name(), identifier(index)));
                }
            }
        }
    }
    text
}

/// The threshold one signal is digitized at by
/// [`float_signals_to_vcd_trace`]: the caller's `threshold` when given,
/// otherwise the midpoint of the signal's finite samples (`0.0` when it has
/// none). Non-finite samples never move the midpoint; a `+inf` sample still
/// digitizes high and a `-inf` sample low against any finite threshold.
pub fn float_signal_threshold(signal: &Signal, threshold: Option<f64>) -> f64 {
    if let Some(threshold) = threshold {
        return threshold;
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for value in &signal.values {
        if value.is_finite() {
            min = min.min(*value);
            max = max.max(*value);
        }
    }
    if min.is_finite() && max.is_finite() {
        // Halving each endpoint first avoids overflow at extreme spans.
        min / 2.0 + max / 2.0
    } else {
        0.0
    }
}

/// Converts every signal of a float result set to a one-bit VCD trace.
///
/// One change is recorded per stored sample, in signal-axis order: `1` when
/// the sample is at or above its threshold (see [`float_signal_threshold`]),
/// `0` below it, and `x` when the sample is NaN. Times are the axis values
/// verbatim — VCD timescale units of the written file (declared `1ns` by
/// [`write_vcd`]), not converted to seconds — so a re-import with
/// [`read_vcd`] samples each net at exactly the original axis times. Signals
/// appear in sorted-name order (the result map order). Skipped entries
/// ([`ResultSet::skipped`]) carry no samples and are not emitted: the
/// conversion proceeds over the kept signals only, exactly as
/// [`write_fst`] does.
pub fn float_signals_to_vcd_trace(results: &ResultSet, threshold: Option<f64>) -> VcdTrace {
    let mut trace = VcdTrace::new();
    for signal in results.signals().values() {
        let level = float_signal_threshold(signal, threshold);
        let changes = signal
            .axis
            .iter()
            .zip(signal.values.iter())
            .map(|(time, value)| {
                let scalar = if value.is_nan() {
                    VcdScalar::X
                } else if *value >= level {
                    VcdScalar::One
                } else {
                    VcdScalar::Zero
                };
                (*time, scalar)
            })
            .collect();
        trace.signal(&signal.name, changes);
    }
    trace
}

/// One parsed `$var` declaration.
#[derive(Debug, Clone)]
struct Declaration {
    code: String,
    width: usize,
    name: String,
}

/// One parsed change value.
#[derive(Debug, Clone, Copy)]
enum Change {
    Scalar(VcdScalar),
    /// Already converted to its unsigned numeric value (NaN when any bit is
    /// `x`/`z`).
    Vector(f64),
}

impl Change {
    fn value(self) -> f64 {
        match self {
            Change::Scalar(value) => value.to_f64(),
            Change::Vector(value) => value,
        }
    }
}

/// Incremental VCD reader state.
struct Reader {
    declarations: Vec<Declaration>,
    by_code: BTreeMap<String, usize>,
    names: BTreeSet<String>,
    scopes: Vec<String>,
    times: Vec<f64>,
    changes: BTreeMap<String, Vec<(usize, Change)>>,
    current_time: Option<usize>,
    in_body: bool,
    skip_section: Option<String>,
    in_dump: Option<String>,
    change_count: usize,
}

impl Reader {
    fn new() -> Reader {
        Reader {
            declarations: Vec::new(),
            by_code: BTreeMap::new(),
            names: BTreeSet::new(),
            scopes: Vec::new(),
            times: Vec::new(),
            changes: BTreeMap::new(),
            current_time: None,
            in_body: false,
            skip_section: None,
            in_dump: None,
            change_count: 0,
        }
    }

    /// The time index a change belongs to; a change before any timestamp is
    /// stamped at time zero.
    fn time_index(&mut self) -> usize {
        match self.current_time {
            Some(index) => index,
            None => {
                if self.times.is_empty() {
                    self.times.push(0.0);
                }
                let index = self.times.len() - 1;
                self.current_time = Some(index);
                index
            }
        }
    }

    fn timestamp(&mut self, tokens: &[&str], line: usize) -> Result<(), ResultError> {
        if tokens.len() != 1 {
            return Err(line_error(
                line,
                "a timestamp line must be '#<number>' alone",
            ));
        }
        let digits = &tokens[0][1..];
        let time: f64 = digits
            .parse()
            .map_err(|_| line_error(line, format!("invalid timestamp '{}'", tokens[0])))?;
        if !time.is_finite() || time < 0.0 {
            return Err(line_error(
                line,
                format!("timestamp '{}' must be finite and non-negative", tokens[0]),
            ));
        }
        if let Some(&last) = self.times.last() {
            if time < last {
                return Err(line_error(
                    line,
                    format!("timestamp #{time} is before the previous timestamp #{last}"),
                ));
            }
            if time == last {
                self.current_time = Some(self.times.len() - 1);
                return Ok(());
            }
        }
        self.times.push(time);
        self.current_time = Some(self.times.len() - 1);
        Ok(())
    }

    fn record(
        &mut self,
        code: &str,
        change: Change,
        bits: usize,
        line: usize,
    ) -> Result<(), ResultError> {
        let index = *self.by_code.get(code).ok_or_else(|| {
            line_error(line, format!("change for undeclared identifier '{code}'"))
        })?;
        let declaration = &self.declarations[index];
        if bits > declaration.width {
            return Err(line_error(
                line,
                format!(
                    "{bits}-bit value is wider than the declared {}-bit net '{}'",
                    declaration.width, declaration.name
                ),
            ));
        }
        let time = self.time_index();
        self.changes
            .entry(code.to_string())
            .or_default()
            .push((time, change));
        self.change_count += 1;
        if self.change_count > VCD_MAX_SAMPLES {
            return Err(invalid(format!(
                "VCD exceeds the change limit of {VCD_MAX_SAMPLES}"
            )));
        }
        Ok(())
    }

    /// Reads change tokens from `tokens[cursor..]`; stops before `$end`.
    fn change_tokens(
        &mut self,
        tokens: &[&str],
        line: usize,
        mut cursor: usize,
    ) -> Result<usize, ResultError> {
        while cursor < tokens.len() {
            let token = tokens[cursor];
            if token == "$end" {
                return Ok(cursor);
            }
            match token.chars().next() {
                Some('b' | 'B') => {
                    let digits = &token[1..];
                    if digits.is_empty() {
                        return Err(line_error(line, "empty vector change 'b'"));
                    }
                    let code = tokens.get(cursor + 1).ok_or_else(|| {
                        line_error(line, format!("vector change '{token}' has no identifier"))
                    })?;
                    let value =
                        parse_vector(digits).map_err(|message| line_error(line, message))?;
                    self.record(code, Change::Vector(value), digits.len(), line)?;
                    cursor += 2;
                }
                Some('r' | 'R') => {
                    return Err(line_error(
                        line,
                        "real-valued VCD changes ('r...') are not supported",
                    ));
                }
                Some(first) if VcdScalar::parse(first).is_some() => {
                    let code = &token[1..];
                    if code.is_empty() {
                        return Err(line_error(
                            line,
                            format!("scalar change '{token}' has no identifier"),
                        ));
                    }
                    let value = VcdScalar::parse(first).expect("checked above");
                    self.record(code, Change::Scalar(value), 1, line)?;
                    cursor += 1;
                }
                _ => {
                    return Err(line_error(line, format!("invalid VCD change '{token}'")));
                }
            }
        }
        Ok(cursor)
    }

    fn declaration(&mut self, tokens: &[&str], line: usize) -> Result<(), ResultError> {
        let end = tokens
            .iter()
            .position(|token| *token == "$end")
            .ok_or_else(|| line_error(line, "$var section is not terminated by $end"))?;
        if end < 5 {
            return Err(line_error(
                line,
                "$var needs '$var <type> <width> <identifier> <reference> $end'",
            ));
        }
        if self.declarations.len() >= VCD_MAX_SIGNALS {
            return Err(invalid(format!(
                "VCD declares more than {VCD_MAX_SIGNALS} signals"
            )));
        }
        let width: usize = tokens[2]
            .parse()
            .map_err(|_| line_error(line, format!("invalid $var width '{}'", tokens[2])))?;
        if width == 0 {
            return Err(line_error(line, "$var width must be positive"));
        }
        let code = tokens[3].to_string();
        if self.by_code.contains_key(&code) {
            return Err(line_error(
                line,
                format!("duplicate VCD identifier '{code}'"),
            ));
        }
        let reference = tokens[4..end].concat();
        if reference.is_empty() {
            return Err(line_error(line, "$var reference name is empty"));
        }
        let mut name = String::new();
        for scope in &self.scopes {
            name.push_str(scope);
            name.push('.');
        }
        name.push_str(&reference);
        if !self.names.insert(name.clone()) {
            return Err(line_error(line, format!("duplicate VCD net name '{name}'")));
        }
        self.by_code.insert(code.clone(), self.declarations.len());
        self.declarations.push(Declaration { code, width, name });
        Ok(())
    }

    fn line(&mut self, line: usize, text: &str) -> Result<(), ResultError> {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        if tokens.is_empty() {
            return Ok(());
        }
        if self.skip_section.is_some() {
            if tokens.contains(&"$end") {
                self.skip_section = None;
            }
            return Ok(());
        }
        if self.in_dump.is_some() {
            let cursor = self.change_tokens(&tokens, line, 0)?;
            if cursor < tokens.len() && tokens[cursor] == "$end" {
                self.in_dump = None;
            }
            return Ok(());
        }
        let head = tokens[0];
        match head {
            "$comment" | "$date" | "$version" | "$timescale" => {
                if !tokens.contains(&"$end") {
                    self.skip_section = Some(head.to_string());
                }
            }
            "$scope" => {
                let end = tokens
                    .iter()
                    .position(|token| *token == "$end")
                    .ok_or_else(|| line_error(line, "$scope section is not terminated by $end"))?;
                if end < 3 {
                    return Err(line_error(line, "$scope needs '$scope <type> <name> $end'"));
                }
                self.scopes.push(tokens[2..end].join("."));
            }
            "$upscope" => {
                if self.scopes.pop().is_none() {
                    return Err(line_error(line, "$upscope without a matching $scope"));
                }
            }
            "$var" => self.declaration(&tokens, line)?,
            "$enddefinitions" => self.in_body = true,
            "$dumpvars" | "$dumpall" | "$dumpon" | "$dumpoff" => {
                if !self.in_body {
                    return Err(line_error(
                        line,
                        format!("'{head}' section before $enddefinitions"),
                    ));
                }
                self.in_dump = Some(head.to_string());
                let cursor = self.change_tokens(&tokens, line, 1)?;
                if cursor < tokens.len() && tokens[cursor] == "$end" {
                    self.in_dump = None;
                }
            }
            "$end" => {
                return Err(line_error(line, "unexpected $end"));
            }
            _ if head.starts_with('#') => self.timestamp(&tokens, line)?,
            _ if head.starts_with('$') => {
                return Err(line_error(line, format!("unknown VCD section '{head}'")));
            }
            _ => {
                if !self.in_body {
                    return Err(line_error(
                        line,
                        format!("change '{head}' before $enddefinitions"),
                    ));
                }
                self.change_tokens(&tokens, line, 0)?;
            }
        }
        Ok(())
    }

    fn into_results(self, source: &str) -> Result<ResultSet, ResultError> {
        if !self.in_body {
            return Err(invalid("VCD is missing '$enddefinitions'"));
        }
        if let Some(section) = &self.in_dump {
            return Err(invalid(format!(
                "VCD section '{section}' is not terminated by $end"
            )));
        }
        if let Some(scope) = self.scopes.last() {
            return Err(invalid(format!(
                "VCD scope '{scope}' is not closed by $upscope"
            )));
        }
        let signal_count = self.declarations.len();
        if signal_count.saturating_mul(self.times.len()) > VCD_MAX_SAMPLES {
            return Err(invalid(format!(
                "VCD has {signal_count} signals over {} time points ({} samples), exceeding the {VCD_MAX_SAMPLES}-sample limit",
                self.times.len(),
                signal_count.saturating_mul(self.times.len())
            )));
        }
        let axis = self.times;
        let mut signals = Vec::with_capacity(signal_count);
        for declaration in &self.declarations {
            let changes = self
                .changes
                .get(&declaration.code)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut values = Vec::with_capacity(axis.len());
            let mut cursor = 0usize;
            let mut last = f64::NAN;
            for time_index in 0..axis.len() {
                while cursor < changes.len() && changes[cursor].0 <= time_index {
                    last = changes[cursor].1.value();
                    cursor += 1;
                }
                values.push(last);
            }
            signals.push(Signal {
                name: declaration.name.clone(),
                unit: "logic".to_string(),
                axis: axis.clone(),
                values,
            });
        }
        ResultSet::new(manifest(source), signals)
    }
}

/// Parses a binary vector change into its unsigned numeric value; any `x`/`z`
/// bit makes the whole value NaN.
fn parse_vector(digits: &str) -> Result<f64, String> {
    let mut value = 0.0f64;
    for digit in digits.chars() {
        match digit.to_ascii_lowercase() {
            '0' => value *= 2.0,
            '1' => value = value * 2.0 + 1.0,
            'x' | 'z' => value = f64::NAN,
            other => return Err(format!("invalid vector digit '{other}'")),
        }
    }
    Ok(value)
}

/// FNV-1a over bytes, used as the imports' deterministic input hash.
fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// FNV-1a over the source text, used as the import's deterministic input hash.
fn fnv1a(text: &str) -> u64 {
    fnv1a_bytes(text.as_bytes())
}

fn manifest(source: &str) -> RunManifest {
    RunManifest {
        run_id: "vcd-import".to_string(),
        project_id: "vcd-import".to_string(),
        project_revision: 0,
        analysis: "digital".to_string(),
        input_hash: format!("{:016x}", fnv1a(source)),
        solver: "vcd".to_string(),
        solver_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Reads VCD text into one [`Signal`] per declared net.
///
/// See the module docs for the accepted subset, name flattening, value
/// mapping, and bounds. Errors name the offending line.
pub fn read_vcd(text: &str) -> Result<ResultSet, ResultError> {
    if text.trim().is_empty() {
        return Err(invalid("empty VCD input"));
    }
    let mut reader = Reader::new();
    for (index, line) in text.lines().enumerate() {
        reader.line(index + 1, line)?;
    }
    reader.into_results(text)
}

/// Reads FST (Fast Signal Trace) bytes into one [`Signal`] per kept
/// hierarchy variable; `GEN_STRING` variables are skipped with persisted
/// metadata (see below).
///
/// # Bounded subset and spec sources
///
/// Only facts about the wire format are implemented here, written from
/// public format documentation — the GTKWave `block_format.txt` layout note
/// and the public `fstapi.h` enum definitions, Tim Hutt's independent "FST
/// Format Specification" draft (its geometry, bits-array, and waves
/// sections pin the real encodings below), and the public Cisco Talos
/// GTKWave FST advisories describing reader parsing. No implementation
/// code was copied.
///
/// Supported framing, after a mandatory header block: each block is a `u8`
/// type plus a big-endian `u64` section length (counting the length field
/// itself, not the type byte). The header carries a native-endian `f64`
/// value *e* as its real-endianness test (the file's only magic), a
/// timescale exponent (`i8`, 0 = 1s, -9 = 1ns, …), and variable counts. A
/// zlib geometry block gives per-variable bit lengths (`0xFFFFFFFF` means
/// zero length). A hierarchy block holds scope/upscope/var/attribute
/// entries: scope name and component are null-terminated, a variable entry
/// is direction, null-terminated name, bit-length varint, and an alias
/// varint (0 = next distinct handle, otherwise alias to handle `alias - 1`).
/// Its stream is gzip when the payload starts with the `1f 8b` magic —
/// libfst writes it that way with `gzwrite` (`gzdopen(..., "wb4")`) in
/// non-fourpack mode, and real GTKWave files carry that form — and zlib
/// otherwise, the form this crate's earlier synthetic fixtures use; the
/// magic alone selects the decoder, so both decode to the same entries
/// and pre-existing zlib-hierarchy files keep reading byte-identically.
/// Hierarchy decode failures name the attempted form ("gzip-or-zlib stream
/// (gzip decoding)" / "(zlib decoding)"); every other stream here is zlib
/// and keeps its zlib wording. Blackout blocks are framed and skipped.
///
/// Value-change blocks come in three supported layouts, `FST_BL_VCDATA`
/// (1), `FST_BL_VCDATA_DYN_ALIAS` (5), and `FST_BL_VCDATA_DYN_ALIAS2` (8):
/// a begin/end time header, a bits array (the value of every variable at
/// the block begin time, one ASCII byte per bit), a waves table of
/// per-variable change streams, a position table of chain offsets/lengths
/// into the waves table, and a trailing time table of unsigned time
/// deltas whose cumulative sums are the absolute change times. The plain
/// and block-5 position tables use unsigned varints (odd cumulative
/// chain-offset deltas, even zero-runs); block 5 additionally encodes a
/// dynamic alias as a zero entry followed by one unsigned varint holding
/// the target handle, where handles are the 1-based on-disk numbering
/// (handle 1 is the first distinct variable, as in the hierarchy alias
/// varint), so the target index is handle − 1 and handle 0 is malformed.
/// The dynamic-alias2 position table instead uses signed varint entries
/// (positive cumulative deltas, negative aliases negated-and-minus-one,
/// zero meaning the previous alias). `block_format.txt` describes the
/// block-5 target as the previous chain; this reader decodes the whole
/// position table first and resolves aliases exactly as for block 8, so
/// an in-range target defined later in the table resolves the same way,
/// while handle 0, out-of-range handles, alias cycles, and targets with
/// no chain in the block fail with named errors. Each change stream is
/// prefixed by a varint uncompressed length (0 = stored raw); otherwise
/// it is a zlib stream (`'Z'`/`'!'` pack type). One-bit changes pack the
/// time-table index delta and the value into one varint; wider changes
/// carry `(index delta << 1) | ascii_flag`, followed by either the ASCII
/// bit string or packed big-endian bits. The header timescale exponent
/// defines the unit of every time but is not applied: times are kept
/// exactly as written, in the file's timescale units, mirroring
/// [`read_vcd`].
///
/// Real-valued variables (types 3 `VCD_REAL`, 4 `VCD_REAL_PARAMETER`, 20
/// `VCD_REALTIME`, and 29 `SV_SHORTREAL` — the last emitted as a double
/// rather than a float, per the `fstapi.h` comment) carry fixed 8-byte
/// native-endian `f64` payloads. Tim Hutt's draft describes the bits
/// snapshot as native-endian `f64` bytes for reals, the geometry block as
/// recording length 0 for them, and real wave changes as
/// `(index delta << 1) | 1` followed by the native-endian `f64`, or
/// `(index delta << 1)` followed by 64 ASCII bit characters (most
/// significant bit first) in the flag-0 ASCII form; there is no separate
/// pack type for reals (the pack
/// type byte still governs chain compression). Native byte order is the
/// one the header real-endianness test value declares. The reader ignores
/// the geometry and hierarchy length fields for real handles and always
/// takes the 8-byte payload, so both length conventions writers use
/// (8 bytes, or a bit count) read the same stream. Real values are the
/// `f64` bit patterns verbatim — negative, fractional, infinite, and NaN
/// values decode exactly as written — and are sampled over the union axis
/// identically to every other signal.
///
/// Unsupported inputs fail the whole read with a named error (never a
/// silently dropped signal): the LZ4 hierarchy blocks (6, 7), the
/// whole-file wrapper (254), unknown block types, and fastlz/lz4 wave pack
/// types.
///
/// Sparse-array (`VCD_SPARRAY`, 19) variables decode with vector wire
/// semantics matching GTKWave `fst2vcd`; type tag not preserved (unit is
/// `logic`) -- NOT sparse-array semantics. Their geometry length is used
/// exactly like a wider vector's, and their bits/wave changes flow through
/// the generic wider-vector decoder, which is how the committed
/// `sparray.fst` fixture (plain vector-style changes) reads. True
/// sparse-array element/index semantics are not claimed and not decoded.
///
/// String (`GEN_STRING`, 21) variables are skipped with persisted
/// metadata, the one deliberate exception to "no dropped signal": the
/// Waveform model (`Signal.values` is `Vec<f64>`, with no string value kind
/// anywhere in this crate) cannot hold arbitrary-length strings without
/// silent loss. The hierarchy allocates a placeholder handle for a string
/// variable (its geometry length, 0 in the committed `string.fst` fixture,
/// is the dummy bits-array length), declares no signal for it, and records
/// its flattened name and type tag 21 in [`ResultSet::skipped`], in
/// hierarchy encounter order. The bits-array loop discards the dummy bytes
/// for a skipped handle and the wave loop ignores its chains, so kept
/// signals sharing the block decode at the correct offsets and times. A
/// structural alias to or from a skipped string variable, and a dynamic
/// alias from a kept signal to a skipped handle, are malformed inputs and
/// fail the whole read with named errors. The writer never emits types 19
/// or 21, and both writers proceed over the kept signals of a set that
/// carries skipped entries. The same bounds as VCD apply
/// ([`VCD_MAX_SIGNALS`] kept-plus-skipped flattened names,
/// [`VCD_MAX_SAMPLES`] changes and samples). Non-real values map
/// like VCD: `0`→0, `1`→1, `x`/`z` (and the other IEEE-1164 letters)→NaN;
/// a vector is its unsigned value, or NaN when any bit is not `0`/`1`.
/// Every kept variable is sampled over the union of the bits-array begin
/// times and all change times, holding its last value; at a given time a
/// wave change overrides the bits-array snapshot. Structural aliases become
/// separate signals sharing one handle's changes. The manifest mirrors the
/// VCD import (`run_id`/`project_id` `fst-import`, `analysis` `digital`,
/// `solver` `fst`, FNV-1a input hash over the file bytes).
pub fn read_fst(bytes: &[u8]) -> Result<ResultSet, ResultError> {
    if bytes.is_empty() {
        return Err(invalid("empty FST input at byte offset 0"));
    }
    // The first block must be the header; its type byte is the only magic.
    if bytes[0] != FST_BL_HDR {
        return Err(fst_err(
            0,
            format!(
                "bad FST header: first block type {} is not FST_BL_HDR (0); this is not an FST file",
                bytes[0]
            ),
        ));
    }
    let blocks = fst_blocks(bytes)?;
    // The timescale exponent defines the time unit (0 = 1s, -9 = 1ns) but,
    // like VCD $timescale, is documented rather than applied: axis values
    // stay in the file's own timescale units.
    let (_timescale_exponent, real_big_endian) = fst_header(bytes, &blocks[0])?;
    let hier = fst_hierarchy(bytes, &blocks)?;
    let geom = fst_geometry(bytes, &blocks)?;
    let distinct = hier.handle_count;
    // Effective bit length per distinct handle: geometry wins when present.
    // Real handles carry fixed 8-byte payloads (geometry records 0 for
    // them), so their entry is 0 and sizing branches on `handle_real` in
    // the value-change decoder instead. Skipped string handles keep their
    // geometry length as the dummy bits-array length (0 for the committed
    // fixture) and are exempt from the zero-length refusal below.
    let mut lengths: Vec<u64> = Vec::with_capacity(distinct);
    for handle in 0..distinct {
        if hier.handle_real[handle] {
            lengths.push(0);
            continue;
        }
        let length = match &geom {
            Some(geom) => {
                if handle >= geom.len() {
                    return Err(fst_err(
                        blocks[0].offset,
                        format!(
                            "FST geometry block has {} lengths for {distinct} hierarchy variables",
                            geom.len()
                        ),
                    ));
                }
                geom[handle]
            }
            None => hier.handle_lengths[handle].unwrap_or(0),
        };
        if hier.handle_skipped[handle] {
            lengths.push(length);
            continue;
        }
        if length == 0 {
            let name = &hier.handle_names[handle];
            return Err(fst_err(
                hier.offset,
                format!(
                    "unsupported zero-length FST variable '{name}' (handle {handle}): length-0 variables are not in the supported subset"
                ),
            ));
        }
        lengths.push(length);
    }
    let mut changes: Vec<Vec<(u64, f64)>> = vec![Vec::new(); distinct];
    let mut times: BTreeSet<u64> = BTreeSet::new();
    let mut change_count = 0usize;
    for block in &blocks {
        if block.typ == FST_BL_VCDATA
            || block.typ == FST_BL_VCDATA_DYN_ALIAS
            || block.typ == FST_BL_VCDATA_DYN_ALIAS2
        {
            fst_vc_block(
                bytes,
                block,
                &FstVcParams {
                    lengths: &lengths,
                    handle_real: &hier.handle_real,
                    handle_skipped: &hier.handle_skipped,
                    real_big_endian,
                    handle_names: &hier.handle_names,
                },
                &mut changes,
                &mut times,
                &mut change_count,
            )?;
        }
    }
    let signal_count = hier.decls.len();
    let sample_total = signal_count.saturating_mul(times.len());
    if sample_total > VCD_MAX_SAMPLES {
        return Err(invalid(format!(
            "FST has {signal_count} signals over {} time points ({sample_total} samples), exceeding the {VCD_MAX_SAMPLES}-sample limit",
            times.len()
        )));
    }
    let axis: Vec<f64> = times.iter().map(|time| *time as f64).collect();
    let mut signals = Vec::with_capacity(signal_count);
    for decl in &hier.decls {
        let handle_changes = &changes[decl.handle];
        let mut values = Vec::with_capacity(axis.len());
        let mut cursor = 0usize;
        let mut last = f64::NAN;
        for time in times.iter() {
            while cursor < handle_changes.len() && handle_changes[cursor].0 <= *time {
                last = handle_changes[cursor].1;
                cursor += 1;
            }
            values.push(last);
        }
        signals.push(Signal {
            name: decl.name.clone(),
            unit: "logic".to_string(),
            axis: axis.clone(),
            values,
        });
    }
    // Skipped string variables attach in hierarchy encounter order. An
    // all-string file therefore yields an empty signal map with a
    // non-empty skipped list; `ResultSet` validation accepts empty signal
    // maps, so that shape is the documented read result (the writers still
    // refuse to emit an empty signal set).
    let mut set = ResultSet::new(fst_manifest(bytes), signals)?;
    set.set_skipped(hier.skipped)?;
    Ok(set)
}

/// How [`write_fst`] classifies one signal for emission: a 1-bit scalar
/// using the reader's packed one-bit wave codes, an integer vector of
/// `width` bits using ASCII wave codes, or a real carrying raw `f64` bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FstWriteKind {
    /// Every finite value is 0 or 1 (all-zero and all-NaN signals included).
    Scalar,
    /// Some finite value exceeds 1; `width` is the bit count of the maximum.
    Vector { width: usize },
    /// Some value is negative, fractional, infinite, or above 2^53: the
    /// signal is emitted as a real (`f64` bit patterns verbatim).
    Real,
}

impl FstWriteKind {
    /// Bit length for logic kinds (hierarchy length and snapshot ASCII
    /// bytes); for a real, the snapshot/wave payload size in bytes (8).
    fn width(self) -> usize {
        match self {
            FstWriteKind::Scalar => 1,
            FstWriteKind::Vector { width } => width,
            FstWriteKind::Real => 8,
        }
    }

    /// Hierarchy length varint: the logic width, or 8 (the byte count of
    /// the double) for a real.
    fn hierarchy_length(self) -> u64 {
        match self {
            FstWriteKind::Scalar => 1,
            FstWriteKind::Vector { width } => width as u64,
            FstWriteKind::Real => 8,
        }
    }

    /// Geometry length varint: the logic width, or 0 for a real (the
    /// spec's geometry marker for doubles).
    fn geometry_length(self) -> u64 {
        match self {
            FstWriteKind::Scalar => 1,
            FstWriteKind::Vector { width } => width as u64,
            FstWriteKind::Real => 0,
        }
    }
}

/// One signal's classified samples for [`write_fst`]: logic values
/// (`None` is NaN/`x`) for scalar/vector kinds, or the `f64` values
/// verbatim for a real.
#[derive(Debug, Clone, PartialEq)]
enum FstWriteValues {
    Logic(Vec<Option<u64>>),
    Real(Vec<f64>),
}

impl FstWriteValues {
    /// Whether sample `index` (which is at least 1) differs from its
    /// predecessor: by logic value, or by exact bit pattern for a real
    /// (so `-0.0` after `0.0`, and distinct NaN payloads, are changes).
    fn changed_at(&self, index: usize) -> bool {
        match self {
            FstWriteValues::Logic(values) => values[index] != values[index - 1],
            FstWriteValues::Real(values) => values[index].to_bits() != values[index - 1].to_bits(),
        }
    }

    fn at(&self, index: usize) -> FstWriteValue {
        match self {
            FstWriteValues::Logic(values) => FstWriteValue::Logic(values[index]),
            FstWriteValues::Real(values) => FstWriteValue::Real(values[index]),
        }
    }
}

/// One classified sample awaiting wave emission.
#[derive(Debug, Clone, Copy)]
enum FstWriteValue {
    Logic(Option<u64>),
    Real(f64),
}

/// Largest finite value that still classifies as a vector sample: 2^53,
/// the largest integer up to which every integer is exactly representable
/// in `f64`. Larger (or negative, fractional, infinite) values fall
/// through to the real kind instead of failing.
const FST_WRITE_MAX_VECTOR_VALUE: f64 = 9_007_199_254_740_992.0;

/// Classifies one signal's samples for [`write_fst`], in order:
///
/// * Scalar — every value is NaN or a finite integer in `[0, 1]` (`-0.0`
///   counts as logic 0 and reads back as `0.0`). This covers `{0, 1, NaN}`,
///   all-zero, and all-NaN signals.
/// * Vector — every value is NaN or a finite, non-negative,
///   integer-valued `f64` at most 2^53, and some value exceeds 1; the
///   width is the bit count of the maximum (at least 2 by this rule).
/// * Real — anything else. No value is rejected: real payloads are raw
///   `f64` bits, so negative, fractional, infinite, above-2^53, and NaN
///   values (payloads included) are all representable verbatim.
fn fst_classify_write_signal(signal: &Signal) -> (FstWriteKind, FstWriteValues) {
    let mut logic: Vec<Option<u64>> = Vec::with_capacity(signal.values.len());
    let mut scalar = true;
    let mut vector = true;
    let mut maximum: u64 = 0;
    for value in &signal.values {
        if value.is_nan() {
            logic.push(None);
            continue;
        }
        let integer_ok = value.is_finite()
            && *value >= 0.0
            && value.fract() == 0.0
            && *value <= FST_WRITE_MAX_VECTOR_VALUE;
        if integer_ok {
            let integer = *value as u64;
            maximum = maximum.max(integer);
            if integer > 1 {
                scalar = false;
            }
            logic.push(Some(integer));
        } else {
            scalar = false;
            vector = false;
            // Placeholder, unused once the signal classifies as real.
            logic.push(None);
        }
    }
    if scalar {
        (FstWriteKind::Scalar, FstWriteValues::Logic(logic))
    } else if vector && maximum > 1 {
        let width = 64 - maximum.leading_zeros() as usize;
        (FstWriteKind::Vector { width }, FstWriteValues::Logic(logic))
    } else {
        (
            FstWriteKind::Real,
            FstWriteValues::Real(signal.values.clone()),
        )
    }
}

/// Appends one value's ASCII bits, most significant bit first, padded to
/// `width`: NaN (`None`) is all `x`, otherwise the binary digits of the
/// integer. This is the spelling both the bits-array snapshot and the
/// reader's ASCII vector waves accept (any `x` bit reads back as NaN).
fn fst_write_ascii_value(out: &mut Vec<u8>, width: usize, value: Option<u64>) {
    match value {
        None => out.extend(std::iter::repeat_n(b'x', width)),
        Some(integer) => {
            for shift in (0..width).rev() {
                let bit = (integer >> shift) & 1;
                out.push(if bit == 1 { b'1' } else { b'0' });
            }
        }
    }
}

fn fst_write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn fst_write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            return;
        }
    }
}

fn fst_write_block(typ: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![typ];
    fst_write_u64(&mut out, payload.len() as u64 + 8);
    out.extend_from_slice(payload);
    out
}

/// Compresses the hierarchy stream as gzip, matching libfst's writer
/// framing in non-fourpack mode: `gzdopen(..., "wb4")` in `fstapi.c` is
/// compression level 4, and the committed GTKWave fixtures carry a 10-byte
/// header `1f 8b 08 00 00000000 00 13` — FLG 0 (no filename, comment, or
/// extra field), mtime 0, XFL 0 (the level-4 value), OS 19 (the Darwin
/// byte zlib stamps on macOS). `gzread` ignores mtime, XFL, and OS on
/// read, but matching the observable framing keeps the stream identical in
/// kind to a libfst-written one, and the zero mtime keeps `write_fst`
/// output deterministic. The reader accepts this gzip form and the older
/// zlib hierarchy form.
fn fst_write_hierarchy_gzip(data: &[u8]) -> Result<Vec<u8>, ResultError> {
    use std::io::Write as _;
    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .operating_system(19)
        .write(Vec::new(), flate2::Compression::new(4));
    encoder.write_all(data).map_err(|error| {
        invalid(format!(
            "cannot write FST: hierarchy gzip compression failed: {error}"
        ))
    })?;
    encoder.finish().map_err(|error| {
        invalid(format!(
            "cannot write FST: hierarchy gzip compression failed: {error}"
        ))
    })
}

/// Writes a [`ResultSet`] as FST bytes in the scalar, integer-vector, and
/// real subset [`read_fst`] accepts.
///
/// # Validation and per-signal classification (errors name the signal)
///
/// At most [`VCD_MAX_SIGNALS`] signals (the reader's bound); every signal
/// name must be non-empty dot components (empty components, including
/// leading/trailing or repeated dots, are rejected); every signal must
/// share one identical axis; and that axis must be strictly increasing,
/// finite, non-negative, and integer-valued (axis values are timescale
/// units, so fractional times have no FST representation here). An empty
/// signal set and an empty axis are also rejected with named errors, rather
/// than emitting a stream the reader would sample over no times. Skipped
/// entries ([`ResultSet::skipped`]) are not emitted: export proceeds over
/// the kept signals only, so a set whose signals are all skipped hits the
/// empty-set refusal above.
///
/// Classification is deterministic per signal, in this order (no sample
/// value is ever rejected):
///
/// * Scalar — every value is NaN (written `x`) or a finite integer in
///   `[0, 1]`; `-0.0` is logic 0 here and reads back as `0.0`. This covers
///   `{0.0, 1.0, NaN}` signals, all-zero signals, and all-NaN signals; all
///   are emitted with bit length 1 and the scalar wave codes.
/// * Vector — every value is NaN or a non-negative integer-valued `f64`
///   exactly representable, i.e. at most 2^53, and some finite value
///   exceeds 1. The width is the number of bits needed for the maximum
///   finite value (2 for 2..=3, 4 for 15, 9 for 256, 54 for 2^53; the
///   general minimum of 1 never applies here because a vector's maximum
///   is at least 2).
/// * Real — anything else (a negative, fractional, infinite, or
///   above-2^53 value). Real payloads are raw `f64` bits, so infinities
///   and NaN bit patterns are representable and round-trip bitwise
///   exactly like finite values; a real signal's `-0.0` samples keep
///   their sign bit, unlike a scalar's.
///
/// # Emitted layout
///
/// Blocks are emitted in header, geometry, hierarchy, value-change order,
/// each framed as a type byte plus a big-endian `u64` section length that
/// counts the length field itself:
///
/// * Header (321 data bytes): start/end are the first/last axis times, the
///   real-endianness test value is written big-endian (the reader accepts
///   either byte order), and the timescale exponent is 0, documented here
///   as 1s units. Axis numbers are written verbatim; no unit conversion is
///   applied in either direction, exactly as [`read_vcd`] mirrors
///   `$timescale`.
/// * Geometry: stored raw (the declared uncompressed length equals the
///   stored length, which the reader takes as the raw path), one varint
///   bit length per handle: 1 for a scalar, the vector width for a vector,
///   and 0 for a real (the spec's geometry marker for doubles). For logic
///   handles the reader lets geometry win over the hierarchy length, and
///   both are written with the same width here.
/// * Hierarchy: gzip-compressed scope/var entries, matching libfst's
///   writer framing in non-fourpack mode (`gzdopen(..., "wb4")` in
///   `fstapi.c`: compression level 4; the fixture files carry FLG 0 — no
///   filename, comment, or extra field — mtime 0, XFL 0, and OS byte 19,
///   the byte zlib stamps on macOS, all of which `gzread` ignores on read
///   except the deflate payload and trailer). This crate's reader accepts
///   both this gzip form and the earlier zlib hierarchy form. The scope
///   tree comes from the dotted signal names: all but the last component
///   are scopes,
///   the last is the variable name (a single-component name has no scope).
///   Signals are visited in [`ResultSet`] BTreeMap (sorted-name) order and
///   handles are assigned `0..count` in that order, each with alias 0 (one
///   distinct handle per signal, no structural aliases). Logic variables
///   use type 16 (`VCD_WIRE`) — the code the reader expects and accepts
///   for both widths — direction 0, and bit length 1 or the vector width;
///   a real uses type 3 (`VCD_REAL`), direction 0, and hierarchy length 8,
///   the byte count of its double payload.
/// * One plain `FST_BL_VCDATA` (type 1) block, chosen over
///   `FST_BL_VCDATA_DYN_ALIAS2` because the reader's plain position table
///   is unsigned varints (odd cumulative chain-offset deltas, even
///   zero-runs) and this writer never needs dynamic aliases. Its bits
///   array snapshot carries every signal's value at `axis[0]`: one ASCII
///   byte for a scalar, `width` ASCII bytes (most significant bit first,
///   NaN as all `x`) for a vector, and the 8 native-order `f64` bytes for
///   a real (big-endian here, matching the header endianness test written
///   above). The reader's bits snapshot already handles vectors that way
///   (it takes `lengths[handle]` ASCII bytes per handle and maps any
///   non-binary bit to NaN). Every handle also carries a wave at index 0
///   with that same initial value, as libfst's own writer does (its
///   snapshot placeholders are unknowns and its initial values ride in
///   first-frame waves; for a first block `fst2vcd` only prints the
///   snapshot when the block begin differs from the first time-table
///   entry, so snapshot-only initial values would be lost in its VCD
///   output). Later changes are
///   per-handle wave chains against a raw time table of unsigned deltas of
///   the absolute axis times: scalars use the reader's one-bit packed
///   codes — `(index_delta << 2)` for 0, `(index_delta << 2) | 2` for 1,
///   and `(index_delta << 4) | 1` (extended code 0, `X`) for NaN — while
///   vectors use `(index_delta << 1) | 1` followed by `width` ASCII bytes,
///   the reader's ASCII path for wider-than-one-bit changes (packed bits
///   would also be accepted for finite vector values, but they cannot
///   express NaN, so ASCII is used for every vector change), and reals
///   use `(index_delta << 1) | 1` followed by the 8 native-order `f64`
///   bytes. A time at which no signal changes emits no changed-signal
///   entries, except one redundant wave for handle 0 (scalar code, vector
///   ASCII, or real bytes, matching handle 0's kind): the reader builds
///   its union axis from change times, so without it a no-change axis time
///   (for example a constant signal's later samples) would vanish on
///   re-import. The block's traversal-memory field is the sum of the
///   uncompressed chain lengths (each raw segment excluding its zero-length
///   prefix varint), exactly libfst's `unc_memreq` accounting, which its
///   reader uses as its traversal allocation size.
///
/// Output bytes are deterministic for equal inputs: signal order is the
/// sorted result-map order, all ordering is insertion-ordered `Vec`s, and
/// the only compression is the hierarchy gzip stream (level 4, zero mtime,
/// no filename — see `fst_write_hierarchy_gzip`).
///
/// Interop evidence: this crate's reader now reads real `vcd2fst`-generated
/// fixtures (see `tests/fixtures/fst/`), and `write_fst` output is verified
/// against the real libfst `fst2vcd` by the named-skip external test
/// `fst_write_output_accepted_by_real_fst2vcd` (skipped by name when no
/// GTKWave binary is available, as in CI). The earlier zlib-hierarchy
/// writer output was rejected by that binary (TALOS-2023-1791 abort on a
/// three-signal set; no `$var` lines on a single-signal set); with the gzip
/// hierarchy, the index-0 waves, and the exact traversal-memory field,
/// `fst2vcd` accepts the output and reproduces every input value.
pub fn write_fst(set: &ResultSet) -> Result<Vec<u8>, ResultError> {
    let signals: Vec<&Signal> = set.signals().values().collect();
    if signals.is_empty() {
        return Err(invalid("cannot write FST: result set has no signals"));
    }
    if signals.len() > VCD_MAX_SIGNALS {
        return Err(invalid(format!(
            "cannot write FST: {} signals exceed the {VCD_MAX_SIGNALS}-signal limit",
            signals.len()
        )));
    }
    for signal in &signals {
        if signal.name.is_empty() {
            return Err(invalid(
                "cannot write FST: signal name is empty; signal names must be non-empty dot components",
            ));
        }
        if signal.name.split('.').any(|component| component.is_empty()) {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' has an empty dot component; signal names must be non-empty dot components without leading, trailing, or repeated '.'",
                signal.name
            )));
        }
        if signal.name.contains('\0') {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' contains a NUL byte, which an FST hierarchy name cannot hold",
                signal.name
            )));
        }
    }
    let first = signals[0];
    if first.axis.is_empty() {
        return Err(invalid(format!(
            "cannot write FST: signal '{}' has an empty axis; FST export requires at least one time point",
            first.name
        )));
    }
    for signal in &signals[1..] {
        let identical = signal.axis.len() == first.axis.len()
            && signal
                .axis
                .iter()
                .zip(&first.axis)
                .all(|(time, first_time)| time.to_bits() == first_time.to_bits());
        if !identical {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis differs from signal '{}' axis; all signals must share one identical axis for FST export",
                signal.name, first.name
            )));
        }
    }
    // The shared axis, converted to FST u64 times.
    let mut axis_u64: Vec<u64> = Vec::with_capacity(first.axis.len());
    let mut previous: Option<u64> = None;
    for (index, time) in first.axis.iter().enumerate() {
        if !time.is_finite() {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis time {time} at index {index} is not finite; FST axis times must be finite",
                first.name
            )));
        }
        if *time < 0.0 {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis time {time} at index {index} is negative; FST axis times must be non-negative",
                first.name
            )));
        }
        if time.fract() != 0.0 {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis time {time} at index {index} is fractional (not integer-valued); FST axis times are integer timescale units",
                first.name
            )));
        }
        if *time >= 18_446_744_073_709_551_616.0 {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis time {time} at index {index} exceeds the FST u64 time range",
                first.name
            )));
        }
        let converted = *time as u64;
        if let Some(previous_time) = previous
            && converted <= previous_time
        {
            return Err(invalid(format!(
                "cannot write FST: signal '{}' axis is not strictly increasing: time {time} at index {index} does not follow {previous_time}",
                first.name
            )));
        }
        previous = Some(converted);
        axis_u64.push(converted);
    }
    // Per-signal classification (scalar, then vector, then real).
    let mut kinds: Vec<FstWriteKind> = Vec::with_capacity(signals.len());
    let mut classified: Vec<FstWriteValues> = Vec::with_capacity(signals.len());
    for signal in &signals {
        let (kind, values) = fst_classify_write_signal(signal);
        kinds.push(kind);
        classified.push(values);
    }

    let axis_len = first.axis.len();
    // Whether any signal changes at each axis index after the first.
    let mut any_changed = vec![false; axis_len];
    for (index, changed) in any_changed.iter_mut().enumerate().skip(1) {
        *changed = classified.iter().any(|values| values.changed_at(index));
    }
    // Per-handle wave changes. Every handle also carries a wave at index 0
    // (axis[0]): libfst's own writer emits its initial values as waves at
    // the first time-table index (see the `supported.fst` fixture census in
    // PROVENANCE.md) and, for a first block, its `fst2vcd` iteration only
    // prints the bits-array snapshot when the block begin differs from the
    // first time-table entry, so initial values carried only in the
    // snapshot would be lost in `fst2vcd` output. Handle 0 additionally
    // carries one redundant wave
    // at each later no-change time so that timestamp survives the reader's
    // union axis.
    let mut waves_per_handle: Vec<Vec<(usize, FstWriteValue)>> =
        Vec::with_capacity(classified.len());
    for (handle, values) in classified.iter().enumerate() {
        let mut waves = vec![(0, values.at(0))];
        for (index, &any_change) in any_changed.iter().enumerate().skip(1) {
            if values.changed_at(index) || (handle == 0 && !any_change) {
                waves.push((index, values.at(index)));
            }
        }
        waves_per_handle.push(waves);
    }

    // Hierarchy: scope stack driven by the dotted components, in the
    // result map's sorted-name order; handles are 0..count in that order.
    let mut hier_raw: Vec<u8> = Vec::new();
    let mut scopes: Vec<&str> = Vec::new();
    let mut scope_count: u64 = 0;
    for (signal, kind) in signals.iter().zip(&kinds) {
        let components: Vec<&str> = signal.name.split('.').collect();
        let wanted = &components[..components.len() - 1];
        let mut common = 0usize;
        while common < scopes.len() && common < wanted.len() && scopes[common] == wanted[common] {
            common += 1;
        }
        while scopes.len() > common {
            hier_raw.push(FST_HT_UPSCOPE);
            scopes.pop();
        }
        for scope in &wanted[common..] {
            hier_raw.push(FST_HT_SCOPE);
            hier_raw.push(0);
            hier_raw.extend_from_slice(scope.as_bytes());
            hier_raw.push(0);
            hier_raw.push(0);
            scopes.push(scope);
            scope_count += 1;
        }
        // Logic kinds are type 16 (`VCD_WIRE`); a real is type 3
        // (`VCD_REAL`) with hierarchy length 8, its double's byte count.
        hier_raw.push(if *kind == FstWriteKind::Real { 3 } else { 16 });
        hier_raw.push(0);
        hier_raw.extend_from_slice(components[components.len() - 1].as_bytes());
        hier_raw.push(0);
        fst_write_varint(&mut hier_raw, kind.hierarchy_length());
        fst_write_varint(&mut hier_raw, 0);
    }
    while scopes.pop().is_some() {
        hier_raw.push(FST_HT_UPSCOPE);
    }

    // Header block payload (321 bytes; the reader validates its length,
    // the endianness test value, and reads the timescale exponent at 64).
    let mut header_data = vec![0u8; 321];
    header_data[0..8].copy_from_slice(&axis_u64[0].to_be_bytes());
    header_data[8..16].copy_from_slice(&axis_u64[axis_len - 1].to_be_bytes());
    header_data[16..24].copy_from_slice(&std::f64::consts::E.to_be_bytes());
    header_data[32..40].copy_from_slice(&scope_count.to_be_bytes());
    header_data[40..48].copy_from_slice(&(signals.len() as u64).to_be_bytes());
    header_data[48..56].copy_from_slice(&(signals.len() as u64).to_be_bytes());
    header_data[56..64].copy_from_slice(&1u64.to_be_bytes());
    header_data[64] = 0;

    // Geometry block payload: raw varint lengths, one per handle (0 for a
    // real, per spec).
    let mut geom_raw: Vec<u8> = Vec::new();
    for kind in &kinds {
        fst_write_varint(&mut geom_raw, kind.geometry_length());
    }
    let mut geom_payload: Vec<u8> = Vec::new();
    fst_write_u64(&mut geom_payload, geom_raw.len() as u64);
    fst_write_u64(&mut geom_payload, signals.len() as u64);
    geom_payload.extend_from_slice(&geom_raw);

    // Hierarchy block payload: declared length plus the gzip stream
    // (libfst reads the hierarchy via `gzread`; see
    // `fst_write_hierarchy_gzip`).
    let mut hier_payload: Vec<u8> = Vec::new();
    fst_write_u64(&mut hier_payload, hier_raw.len() as u64);
    hier_payload.extend_from_slice(&fst_write_hierarchy_gzip(&hier_raw)?);

    // Value-change block: bits snapshot at axis[0], raw wave chains, the
    // plain unsigned position table, and a raw time table.
    let bits_capacity: usize = kinds.iter().map(|kind| kind.width()).sum();
    let mut bits_raw: Vec<u8> = Vec::with_capacity(bits_capacity);
    for (kind, values) in kinds.iter().zip(&classified) {
        match values.at(0) {
            // The header endianness test is written big-endian below, so
            // this writer's native order for real payloads is big-endian.
            FstWriteValue::Real(value) => {
                bits_raw.extend_from_slice(&value.to_be_bytes());
            }
            FstWriteValue::Logic(value) => {
                fst_write_ascii_value(&mut bits_raw, kind.width(), value);
            }
        }
    }
    let mut chains: Vec<u8> = Vec::new();
    let mut chain_refs: Vec<Option<u64>> = Vec::with_capacity(signals.len());
    for (waves, kind) in waves_per_handle.iter().zip(&kinds) {
        if waves.is_empty() {
            chain_refs.push(None);
            continue;
        }
        // Offsets are measured from the pack-type byte, hence the +1.
        let offset = chains.len() as u64 + 1;
        fst_write_varint(&mut chains, 0);
        let mut previous_index = 0usize;
        for &(index, value) in waves {
            let delta = (index - previous_index) as u64;
            previous_index = index;
            match (kind, value) {
                (FstWriteKind::Vector { .. }, FstWriteValue::Logic(value)) => {
                    // The reader's ASCII path for wider-than-one-bit changes:
                    // `(delta << 1) | 1`, then `width` ASCII bits. Packed bits
                    // cannot express NaN, so ASCII carries every vector wave.
                    fst_write_varint(&mut chains, (delta << 1) | 1);
                    fst_write_ascii_value(&mut chains, kind.width(), value);
                }
                (FstWriteKind::Real, FstWriteValue::Real(value)) => {
                    // Real waves: `(delta << 1) | 1` then the 8 native-byte
                    // (here big-endian) f64 bit pattern, verbatim.
                    fst_write_varint(&mut chains, (delta << 1) | 1);
                    chains.extend_from_slice(&value.to_be_bytes());
                }
                (FstWriteKind::Scalar, FstWriteValue::Logic(value)) => {
                    let encoded = match value {
                        Some(0) => delta << 2,
                        Some(1) => (delta << 2) | 2,
                        None => (delta << 4) | 1,
                        Some(_) => {
                            unreachable!("scalar-classified values are 0, 1, or NaN")
                        }
                    };
                    fst_write_varint(&mut chains, encoded);
                }
                _ => unreachable!("classified values match their kind"),
            }
        }
        chain_refs.push(Some(offset));
    }
    let mut position: Vec<u8> = Vec::new();
    let mut none_run: u64 = 0;
    let mut previous_pos: u64 = 0;
    for chain_ref in &chain_refs {
        match chain_ref {
            None => none_run += 1,
            Some(offset) => {
                if none_run > 0 {
                    fst_write_varint(&mut position, none_run << 1);
                    none_run = 0;
                }
                fst_write_varint(&mut position, ((offset - previous_pos) << 1) | 1);
                previous_pos = *offset;
            }
        }
    }
    if none_run > 0 {
        fst_write_varint(&mut position, none_run << 1);
    }
    let mut time_raw: Vec<u8> = Vec::new();
    let mut previous_time: u64 = 0;
    for time in &axis_u64 {
        fst_write_varint(&mut time_raw, time - previous_time);
        previous_time = *time;
    }
    // The block's traversal-memory field is, in libfst's writer
    // (`unc_memreq` in fstapi.c), the sum of the uncompressed chain lengths
    // — for these raw chains, each segment excluding its 1-byte zero-length
    // prefix varint. (Verified against `supported.fst`: 5 + 13 + 45 = 63.)
    // libfst allocates exactly this (+66) for chain traversal and aborts if
    // the chains overrun it, so an approximation based on the bits frame
    // would reject larger files externally.
    let chain_payload_len = chains.len() as u64
        - chain_refs
            .iter()
            .filter(|chain_ref| chain_ref.is_some())
            .count() as u64;
    let mut vc_payload: Vec<u8> = Vec::new();
    fst_write_u64(&mut vc_payload, axis_u64[0]);
    fst_write_u64(&mut vc_payload, axis_u64[axis_len - 1]);
    fst_write_u64(&mut vc_payload, chain_payload_len);
    fst_write_varint(&mut vc_payload, bits_raw.len() as u64);
    fst_write_varint(&mut vc_payload, bits_raw.len() as u64);
    fst_write_varint(&mut vc_payload, signals.len() as u64);
    vc_payload.extend_from_slice(&bits_raw);
    fst_write_varint(&mut vc_payload, signals.len() as u64);
    vc_payload.push(b'Z');
    vc_payload.extend_from_slice(&chains);
    vc_payload.extend_from_slice(&position);
    fst_write_u64(&mut vc_payload, position.len() as u64);
    vc_payload.extend_from_slice(&time_raw);
    fst_write_u64(&mut vc_payload, time_raw.len() as u64);
    fst_write_u64(&mut vc_payload, time_raw.len() as u64);
    fst_write_u64(&mut vc_payload, axis_len as u64);

    let mut out = fst_write_block(FST_BL_HDR, &header_data);
    out.extend_from_slice(&fst_write_block(FST_BL_GEOM, &geom_payload));
    out.extend_from_slice(&fst_write_block(FST_BL_HIER, &hier_payload));
    out.extend_from_slice(&fst_write_block(FST_BL_VCDATA, &vc_payload));
    Ok(out)
}

// --- FST block framing -------------------------------------------------------

const FST_BL_HDR: u8 = 0;
const FST_BL_VCDATA: u8 = 1;
const FST_BL_BLACKOUT: u8 = 2;
const FST_BL_GEOM: u8 = 3;
const FST_BL_HIER: u8 = 4;
const FST_BL_VCDATA_DYN_ALIAS: u8 = 5;
const FST_BL_HIER_LZ4: u8 = 6;
const FST_BL_HIER_LZ4DUO: u8 = 7;
const FST_BL_VCDATA_DYN_ALIAS2: u8 = 8;
const FST_BL_ZWRAPPER: u8 = 254;
const FST_BL_SKIP: u8 = 255;

const FST_HT_SCOPE: u8 = 254;
const FST_HT_UPSCOPE: u8 = 255;
const FST_HT_ATTRBEGIN: u8 = 252;
const FST_HT_ATTREND: u8 = 253;

/// Longest null-terminated hierarchy name in the supported subset.
const FST_MAX_NAME: usize = 512;

fn fst_err(offset: usize, message: impl Into<String>) -> ResultError {
    invalid(format!("FST at byte offset {offset}: {}", message.into()))
}

fn be_u64(bytes: &[u8], pos: usize, what: &str) -> Result<u64, ResultError> {
    let end = pos.checked_add(8).ok_or_else(|| {
        fst_err(
            pos,
            format!("truncated FST {what}: length overflows the input"),
        )
    })?;
    let slice = bytes.get(pos..end).ok_or_else(|| {
        fst_err(
            pos,
            format!(
                "truncated FST {what}: need 8 bytes at offset {pos}, only {} remain",
                bytes.len().saturating_sub(pos)
            ),
        )
    })?;
    Ok(u64::from_be_bytes(
        slice.try_into().expect("8 bytes checked"),
    ))
}

fn fst_slice<'a>(
    bytes: &'a [u8],
    start: usize,
    end: usize,
    what: &str,
) -> Result<&'a [u8], ResultError> {
    bytes.get(start..end).ok_or_else(|| {
        fst_err(
            start,
            format!(
                "truncated FST {what}: bytes {start}..{end} exceed the {}-byte input",
                bytes.len()
            ),
        )
    })
}

/// One framed block: type byte at `offset`, section length `u64` after it.
struct FstBlock {
    typ: u8,
    offset: usize,
    data_start: usize,
    end: usize,
}

fn fst_blocks(bytes: &[u8]) -> Result<Vec<FstBlock>, ResultError> {
    let mut blocks = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        if bytes.len() - pos < 9 {
            return Err(fst_err(
                pos,
                format!(
                    "truncated FST block header at offset {pos}: {} byte(s) remain, need 9",
                    bytes.len() - pos
                ),
            ));
        }
        let typ = bytes[pos];
        let seclen = be_u64(bytes, pos + 1, "block length")?;
        if seclen < 8 {
            return Err(fst_err(
                pos,
                format!(
                    "malformed FST block type {typ} at offset {pos}: section length {seclen} is less than the 8-byte length field"
                ),
            ));
        }
        let end = pos
            .checked_add(1)
            .and_then(|start| start.checked_add(usize::try_from(seclen).ok()?))
            .ok_or_else(|| {
                fst_err(
                    pos,
                    format!("truncated FST block type {typ} at offset {pos}: section length {seclen} overflows the input"),
                )
            })?;
        if end > bytes.len() {
            return Err(fst_err(
                pos,
                format!(
                    "truncated FST block type {typ} at offset {pos}: section ends at {end}, beyond the {}-byte input",
                    bytes.len()
                ),
            ));
        }
        blocks.push(FstBlock {
            typ,
            offset: pos,
            data_start: pos + 9,
            end,
        });
        pos = end;
    }
    let mut headers = 0usize;
    for block in &blocks {
        match block.typ {
            FST_BL_HDR => {
                headers += 1;
                if headers > 1 {
                    return Err(fst_err(block.offset, "duplicate FST header block"));
                }
            }
            FST_BL_VCDATA
            | FST_BL_VCDATA_DYN_ALIAS
            | FST_BL_BLACKOUT
            | FST_BL_GEOM
            | FST_BL_HIER
            | FST_BL_VCDATA_DYN_ALIAS2 => {}
            FST_BL_HIER_LZ4 | FST_BL_HIER_LZ4DUO | FST_BL_ZWRAPPER => {
                return Err(fst_err(
                    block.offset,
                    format!(
                        "unsupported FST block type {} at offset {}: this block type is not in the supported subset",
                        block.typ, block.offset
                    ),
                ));
            }
            FST_BL_SKIP => {
                return Err(fst_err(
                    block.offset,
                    format!(
                        "unsupported FST block type {FST_BL_SKIP} (FST_BL_SKIP) at offset {}: an unfinished block is not a readable FST file",
                        block.offset
                    ),
                ));
            }
            other => {
                return Err(fst_err(
                    block.offset,
                    format!(
                        "unsupported FST block type {other} at offset {}: unknown block type",
                        block.offset
                    ),
                ));
            }
        }
    }
    Ok(blocks)
}

/// Finds the unique block of `typ`, erroring on duplicates.
fn fst_unique_block<'a>(
    blocks: &'a [FstBlock],
    typ: u8,
    what: &str,
) -> Result<Option<&'a FstBlock>, ResultError> {
    let mut found = None;
    for block in blocks.iter().filter(|block| block.typ == typ) {
        if found.is_some() {
            return Err(fst_err(block.offset, format!("duplicate FST {what} block")));
        }
        found = Some(block);
    }
    Ok(found)
}

/// Validates the header block; returns its timescale exponent and whether
/// the file's native `f64` byte order (the order real payloads use) is
/// big-endian, detected from the real-endianness test value.
fn fst_header(bytes: &[u8], block: &FstBlock) -> Result<(i8, bool), ResultError> {
    let data = fst_slice(bytes, block.data_start, block.end, "header block")?;
    // Fields through timezero occupy 321 data bytes (section length 329).
    if data.len() < 321 {
        return Err(fst_err(
            block.offset,
            format!(
                "bad FST header at offset {}: header block is {} bytes, need at least 321",
                block.offset,
                data.len()
            ),
        ));
    }
    let endian_bytes: [u8; 8] = data[16..24].try_into().expect("length checked");
    let e = std::f64::consts::E;
    let big_endian = if f64::from_be_bytes(endian_bytes) == e {
        true
    } else if f64::from_le_bytes(endian_bytes) == e {
        false
    } else {
        return Err(fst_err(
            block.data_start + 16,
            "bad FST header: real-endianness test value mismatch at offset; this is not an FST file",
        ));
    };
    Ok((data[64] as i8, big_endian))
}

fn fst_zlib(data: &[u8], expected: u64, what: &str, offset: usize) -> Result<Vec<u8>, ResultError> {
    fst_inflate(
        flate2::read::ZlibDecoder::new(data),
        expected,
        what,
        offset,
        "zlib stream",
    )
}

/// Decompresses the hierarchy block stream, which libfst writes as gzip
/// (`gzwrite`/`gzdopen(..., "wb4")` in non-fourpack mode; payload starts
/// `1f 8b`) while this crate's earlier synthetic fixtures and writer used
/// zlib. The magic alone selects the decoder: gzip when the payload starts
/// with `1f 8b`, zlib otherwise, so pre-existing zlib-hierarchy files keep
/// decoding byte-identically and no other stream's framing changes.
fn fst_hierarchy_stream(data: &[u8], expected: u64, offset: usize) -> Result<Vec<u8>, ResultError> {
    if data.starts_with(&[0x1f, 0x8b]) {
        fst_inflate(
            flate2::read::GzDecoder::new(data),
            expected,
            "hierarchy block",
            offset,
            "gzip-or-zlib stream (gzip decoding)",
        )
    } else {
        fst_inflate(
            flate2::read::ZlibDecoder::new(data),
            expected,
            "hierarchy block",
            offset,
            "gzip-or-zlib stream (zlib decoding)",
        )
    }
}

fn fst_inflate<R: std::io::Read>(
    decoder: R,
    expected: u64,
    what: &str,
    offset: usize,
    stream_form: &str,
) -> Result<Vec<u8>, ResultError> {
    use std::io::Read as _;
    if expected > u64::from(u32::MAX) {
        return Err(fst_err(
            offset,
            format!(
                "FST {what} declares an unreasonable uncompressed length of {expected} bytes at offset {offset}"
            ),
        ));
    }
    let limit = expected + 1;
    let mut out = Vec::new();
    let mut decoder = decoder.take(limit);
    decoder.read_to_end(&mut out).map_err(|error| {
        fst_err(
            offset,
            format!("corrupt FST {what} {stream_form} at offset {offset}: {error}"),
        )
    })?;
    if out.len() as u64 != expected {
        return Err(fst_err(
            offset,
            format!(
                "corrupt FST {what} {stream_form} at offset {offset}: decompressed to {} bytes, header declares {expected}",
                out.len()
            ),
        ));
    }
    Ok(out)
}

/// A byte cursor with LEB128 varint readers and offset-named errors.
/// `base` is the file offset of `data[0]` used in error messages.
struct FstCursor<'a> {
    data: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> FstCursor<'a> {
    fn new(data: &'a [u8], base: usize) -> FstCursor<'a> {
        FstCursor { data, pos: 0, base }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn offset(&self) -> usize {
        self.base + self.pos
    }

    fn byte(&mut self, what: &str) -> Result<u8, ResultError> {
        let byte = *self.data.get(self.pos).ok_or_else(|| {
            fst_err(
                self.offset(),
                format!("truncated FST {what} at offset {}", self.offset()),
            )
        })?;
        self.pos += 1;
        Ok(byte)
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn take(&mut self, count: usize, what: &str) -> Result<&'a [u8], ResultError> {
        let end = self.pos.checked_add(count).ok_or_else(|| {
            fst_err(
                self.offset(),
                format!("truncated FST {what} at offset {}", self.offset()),
            )
        })?;
        let slice = self.data.get(self.pos..end).ok_or_else(|| {
            fst_err(
                self.offset(),
                format!(
                    "truncated FST {what} at offset {}: need {count} bytes, only {} remain",
                    self.offset(),
                    self.remaining()
                ),
            )
        })?;
        self.pos = end;
        Ok(slice)
    }

    /// Unsigned LEB128 varint, at most 10 bytes / 64 bits.
    fn varint(&mut self, what: &str) -> Result<u64, ResultError> {
        let start = self.offset();
        let mut value: u64 = 0;
        for index in 0..10 {
            let byte = self.byte(what)?;
            if index == 9 && byte > 1 {
                return Err(fst_err(
                    start,
                    format!("malformed FST {what} varint at offset {start}: overflows 64 bits"),
                ));
            }
            value |= u64::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(fst_err(
            start,
            format!("malformed FST {what} varint at offset {start}: unterminated after 10 bytes"),
        ))
    }

    fn varint32(&mut self, what: &str) -> Result<u32, ResultError> {
        let start = self.offset();
        let value = self.varint(what)?;
        u32::try_from(value).map_err(|_| {
            fst_err(
                start,
                format!(
                    "malformed FST {what} varint at offset {start}: value {value} exceeds 32 bits"
                ),
            )
        })
    }

    /// Signed LEB128 varint: sign-extend from the final group's top bit.
    fn svarint(&mut self, what: &str) -> Result<i64, ResultError> {
        let start = self.offset();
        let mut raw: u128 = 0;
        let mut count = 0usize;
        loop {
            let byte = self.byte(what)?;
            count += 1;
            if count > 10 {
                return Err(fst_err(
                    start,
                    format!(
                        "malformed FST {what} signed varint at offset {start}: unterminated after 10 bytes"
                    ),
                ));
            }
            raw |= u128::from(byte & 0x7f) << (7 * (count - 1));
            if byte & 0x80 == 0 {
                break;
            }
        }
        let shift = 7 * count;
        let mut value = raw as i128;
        if raw >> (shift - 1) & 1 == 1 {
            value -= 1i128 << shift;
        }
        i64::try_from(value).map_err(|_| {
            fst_err(
                start,
                format!("malformed FST {what} signed varint at offset {start}: value {value} exceeds 64 bits"),
            )
        })
    }

    /// Null-terminated name of at most [`FST_MAX_NAME`] bytes.
    fn cstring(&mut self, what: &str) -> Result<String, ResultError> {
        let start = self.offset();
        let limit = (self.pos + FST_MAX_NAME).min(self.data.len());
        let Some(nul) = self.data[self.pos..limit]
            .iter()
            .position(|byte| *byte == 0)
        else {
            return Err(fst_err(
                start,
                format!(
                    "malformed FST {what} name at offset {start}: no null terminator within {FST_MAX_NAME} bytes"
                ),
            ));
        };
        let raw = &self.data[self.pos..self.pos + nul];
        self.pos += nul + 1;
        String::from_utf8(raw.to_vec()).map_err(|_| {
            fst_err(
                start,
                format!("malformed FST {what} name at offset {start}: not valid UTF-8"),
            )
        })
    }
}

// --- Geometry ----------------------------------------------------------------

fn fst_geometry(bytes: &[u8], blocks: &[FstBlock]) -> Result<Option<Vec<u64>>, ResultError> {
    let Some(block) = fst_unique_block(blocks, FST_BL_GEOM, "geometry")? else {
        return Ok(None);
    };
    let data = fst_slice(bytes, block.data_start, block.end, "geometry block")?;
    if data.len() < 16 {
        return Err(fst_err(
            block.offset,
            format!(
                "truncated FST geometry block at offset {}: {} bytes, need at least 16",
                block.offset,
                data.len()
            ),
        ));
    }
    let uncompressed = be_u64(data, 0, "geometry block")?;
    let count = be_u64(data, 8, "geometry block")?;
    let compressed = &data[16..];
    let raw = if uncompressed == compressed.len() as u64 {
        compressed.to_vec()
    } else {
        fst_zlib(
            compressed,
            uncompressed,
            "geometry block",
            block.data_start + 16,
        )?
    };
    let mut cursor = FstCursor::new(&raw, block.data_start + 16);
    let mut lengths = Vec::new();
    for _ in 0..count {
        let value = cursor.varint32("geometry")?;
        lengths.push(if value == u32::MAX {
            0
        } else {
            u64::from(value)
        });
    }
    Ok(Some(lengths))
}

// --- Hierarchy ---------------------------------------------------------------

/// One flattened hierarchy variable.
struct FstDecl {
    name: String,
    handle: usize,
}

struct FstHierarchy {
    decls: Vec<FstDecl>,
    /// Skipped `GEN_STRING` variables, in hierarchy encounter order.
    skipped: Vec<SkippedSignal>,
    handle_count: usize,
    handle_lengths: Vec<Option<u64>>,
    handle_names: Vec<String>,
    /// Per distinct handle: declared with a double-valued (real) type.
    handle_real: Vec<bool>,
    /// Per distinct handle: declared `GEN_STRING` (21) and skipped. Such a
    /// handle allocates a placeholder slot (so geometry, bits-array, and
    /// wave-table positions still line up) but declares no `FstDecl`.
    handle_skipped: Vec<bool>,
    offset: usize,
}

fn fst_var_type_name(typ: u8) -> &'static str {
    match typ {
        0 => "VCD_EVENT",
        1 => "VCD_INTEGER",
        2 => "VCD_PARAMETER",
        3 => "VCD_REAL",
        4 => "VCD_REAL_PARAMETER",
        5 => "VCD_REG",
        6 => "VCD_SUPPLY0",
        7 => "VCD_SUPPLY1",
        8 => "VCD_TIME",
        9 => "VCD_TRI",
        10 => "VCD_TRIAND",
        11 => "VCD_TRIOR",
        12 => "VCD_TRIREG",
        13 => "VCD_TRI0",
        14 => "VCD_TRI1",
        15 => "VCD_WAND",
        16 => "VCD_WIRE",
        17 => "VCD_WOR",
        18 => "VCD_PORT",
        19 => "VCD_SPARRAY",
        20 => "VCD_REALTIME",
        21 => "GEN_STRING",
        22 => "SV_BIT",
        23 => "SV_LOGIC",
        24 => "SV_INT",
        25 => "SV_SHORTINT",
        26 => "SV_LONGINT",
        27 => "SV_BYTE",
        28 => "SV_ENUM",
        29 => "SV_SHORTREAL",
        _ => "unknown",
    }
}

fn fst_hierarchy(bytes: &[u8], blocks: &[FstBlock]) -> Result<FstHierarchy, ResultError> {
    let Some(block) = fst_unique_block(blocks, FST_BL_HIER, "hierarchy")? else {
        return Err(invalid(
            "FST at byte offset 0: missing FST hierarchy block, cannot name any signal",
        ));
    };
    let data = fst_slice(bytes, block.data_start, block.end, "hierarchy block")?;
    if data.len() < 8 {
        return Err(fst_err(
            block.offset,
            format!(
                "truncated FST hierarchy block at offset {}: {} bytes, need at least 8",
                block.offset,
                data.len()
            ),
        ));
    }
    let uncompressed = be_u64(data, 0, "hierarchy block")?;
    let raw = fst_hierarchy_stream(&data[8..], uncompressed, block.data_start + 8)?;
    let mut cursor = FstCursor::new(&raw, block.data_start + 8);
    let mut scopes: Vec<String> = Vec::new();
    let mut decls: Vec<FstDecl> = Vec::new();
    let mut skipped: Vec<SkippedSignal> = Vec::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut handle_lengths: Vec<Option<u64>> = Vec::new();
    let mut handle_names: Vec<String> = Vec::new();
    let mut handle_real: Vec<bool> = Vec::new();
    let mut handle_skipped: Vec<bool> = Vec::new();
    while cursor.remaining() > 0 {
        let tag_offset = cursor.offset();
        let tag = cursor.byte("hierarchy")?;
        match tag {
            FST_HT_SCOPE => {
                let scope_type = cursor.byte("hierarchy scope")?;
                if scope_type > 21 {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy scope type {scope_type} at offset {tag_offset}"
                        ),
                    ));
                }
                let name = cursor.cstring("hierarchy scope")?;
                let _component = cursor.cstring("hierarchy scope component")?;
                if name.is_empty() {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy scope at offset {tag_offset}: empty scope name"
                        ),
                    ));
                }
                scopes.push(name);
            }
            FST_HT_UPSCOPE => {
                if scopes.pop().is_none() {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy at offset {tag_offset}: upscope without a matching scope"
                        ),
                    ));
                }
            }
            FST_HT_ATTRBEGIN => {
                let attr_type = cursor.byte("hierarchy attribute")?;
                if attr_type > 3 {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy attribute type {attr_type} at offset {tag_offset}"
                        ),
                    ));
                }
                let _subtype = cursor.byte("hierarchy attribute")?;
                let _name = cursor.cstring("hierarchy attribute")?;
                let _arg = cursor.varint("hierarchy attribute")?;
            }
            FST_HT_ATTREND => {}
            0..=29 => {
                let direction = cursor.byte("hierarchy variable")?;
                if direction > 5 {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy variable direction {direction} at offset {tag_offset}"
                        ),
                    ));
                }
                let name = cursor.cstring("hierarchy variable")?;
                let bit_length = cursor.varint("hierarchy variable")?;
                let alias = cursor.varint("hierarchy variable")?;
                let mut flat = String::new();
                for scope in &scopes {
                    flat.push_str(scope);
                    flat.push('.');
                }
                flat.push_str(&name);
                // Double-valued types (3/4/20/29) decode as reals below.
                // Sparse-array (19) variables fall through to the generic
                // wider-vector decode (see `read_fst` for the bounded
                // claim). String (21) variables allocate a placeholder
                // handle and are recorded as skipped, with no declaration.
                let is_real = matches!(tag, 3 | 4 | 20 | 29);
                let is_string = tag == 21;
                if is_string && alias != 0 {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy string variable '{flat}' at offset {tag_offset}: {} (type {}) variable carries alias {alias}; a skipped string variable cannot be an alias of another handle",
                            fst_var_type_name(tag),
                            tag
                        ),
                    ));
                }
                if decls.len() + skipped.len() >= VCD_MAX_SIGNALS {
                    return Err(invalid(format!(
                        "FST declares more than {VCD_MAX_SIGNALS} signals"
                    )));
                }
                if name.is_empty() {
                    return Err(fst_err(
                        tag_offset,
                        format!(
                            "malformed FST hierarchy variable at offset {tag_offset}: empty variable name"
                        ),
                    ));
                }
                let handle = if alias == 0 {
                    let handle = handle_lengths.len();
                    handle_lengths.push(Some(bit_length));
                    handle_names.push(flat.clone());
                    handle_real.push(is_real);
                    handle_skipped.push(is_string);
                    handle
                } else {
                    let target = usize::try_from(alias - 1).map_err(|_| {
                        fst_err(
                            tag_offset,
                            format!("malformed FST hierarchy variable '{flat}' at offset {tag_offset}: alias {alias} is out of range"),
                        )
                    })?;
                    if target >= handle_lengths.len() {
                        return Err(fst_err(
                            tag_offset,
                            format!(
                                "malformed FST hierarchy variable '{flat}' at offset {tag_offset}: alias to unknown handle {target}"
                            ),
                        ));
                    }
                    if handle_skipped[target] {
                        return Err(fst_err(
                            tag_offset,
                            format!(
                                "malformed FST hierarchy variable '{flat}' at offset {tag_offset}: alias to skipped GEN_STRING (type 21) handle {target} ('{}'); a kept signal cannot alias a skipped string variable",
                                handle_names[target]
                            ),
                        ));
                    }
                    target
                };
                if !names.insert(flat.clone()) {
                    return Err(fst_err(
                        tag_offset,
                        format!("duplicate FST signal name '{flat}' at offset {tag_offset}"),
                    ));
                }
                if is_string {
                    skipped.push(SkippedSignal {
                        name: flat,
                        var_type: tag,
                    });
                } else {
                    decls.push(FstDecl { name: flat, handle });
                }
            }
            other => {
                return Err(fst_err(
                    tag_offset,
                    format!("unsupported FST hierarchy tag {other} at offset {tag_offset}"),
                ));
            }
        }
    }
    if let Some(scope) = scopes.last() {
        return Err(fst_err(
            block.offset,
            format!("FST hierarchy scope '{scope}' is not closed by an upscope"),
        ));
    }
    Ok(FstHierarchy {
        handle_count: handle_lengths.len(),
        decls,
        skipped,
        handle_lengths,
        handle_names,
        handle_real,
        handle_skipped,
        offset: block.offset,
    })
}

// --- Value-change blocks -----------------------------------------------------

/// ASCII bit string to an unsigned value; any non-binary bit is NaN.
fn fst_ascii_value(digits: &[u8], offset: usize, signal: &str) -> Result<f64, ResultError> {
    let mut value = 0.0f64;
    for digit in digits {
        match digit.to_ascii_lowercase() {
            b'0' => value *= 2.0,
            b'1' => value = value * 2.0 + 1.0,
            b'x' | b'z' | b'h' | b'u' | b'w' | b'l' | b'-' | b'?' => return Ok(f64::NAN),
            other => {
                return Err(fst_err(
                    offset,
                    format!(
                        "malformed FST value for signal '{signal}' at offset {offset}: invalid bit character '{}'",
                        other as char
                    ),
                ));
            }
        }
    }
    Ok(value)
}

/// An 8-byte native-endian `f64` payload (bits snapshot or binary real
/// wave) to its value, preserving the exact bit pattern.
fn fst_f64_from_native(bytes: &[u8], big_endian: bool) -> f64 {
    debug_assert_eq!(bytes.len(), 8);
    let stored: [u8; 8] = bytes.try_into().expect("callers take exactly 8 bytes");
    f64::from_bits(if big_endian {
        u64::from_be_bytes(stored)
    } else {
        u64::from_le_bytes(stored)
    })
}

/// A real wave's flag-0 ASCII form: 64 bit characters, most significant
/// bit first, read as the `f64` bit pattern. Any non-binary bit makes the
/// whole value NaN, mirroring [`fst_ascii_value`].
fn fst_real_ascii_value(digits: &[u8], offset: usize, signal: &str) -> Result<f64, ResultError> {
    let mut bits: u64 = 0;
    for digit in digits {
        match digit.to_ascii_lowercase() {
            b'0' => bits <<= 1,
            b'1' => bits = (bits << 1) | 1,
            b'x' | b'z' | b'h' | b'u' | b'w' | b'l' | b'-' | b'?' => return Ok(f64::NAN),
            other => {
                return Err(fst_err(
                    offset,
                    format!(
                        "malformed FST value for signal '{signal}' at offset {offset}: invalid bit character '{}'",
                        other as char
                    ),
                ));
            }
        }
    }
    Ok(f64::from_bits(bits))
}

/// The scalar letters for the extended one-bit codes, in code order.
const FST_RECEIVE_STR: &[u8; 8] = b"XZHUWL-?";

fn fst_scalar_value(code: u32, offset: usize, signal: &str) -> Result<f64, ResultError> {
    // Every extended one-bit letter (X, Z, H, U, W, L, -, ?) maps to NaN.
    if code as usize >= FST_RECEIVE_STR.len() {
        return Err(fst_err(
            offset,
            format!(
                "malformed FST scalar value for signal '{signal}' at offset {offset}: code {code} out of range"
            ),
        ));
    }
    Ok(f64::NAN)
}

fn fst_push_change(
    handle_changes: &mut Vec<(u64, f64)>,
    times: &mut BTreeSet<u64>,
    change_count: &mut usize,
    time: u64,
    value: f64,
    offset: usize,
    signal: &str,
) -> Result<(), ResultError> {
    if let Some(&(last_time, _)) = handle_changes.last()
        && time < last_time
    {
        return Err(fst_err(
            offset,
            format!(
                "malformed FST change for signal '{signal}' at offset {offset}: time {time} goes backwards from {last_time}"
            ),
        ));
    }
    handle_changes.push((time, value));
    times.insert(time);
    *change_count += 1;
    if *change_count > VCD_MAX_SAMPLES {
        return Err(fst_err(
            offset,
            format!("FST exceeds the change limit of {VCD_MAX_SAMPLES} at offset {offset}"),
        ));
    }
    Ok(())
}

/// Position-table entry for one handle in a value-change block.
#[derive(Debug, Clone, Copy)]
enum FstChainRef {
    None,
    /// Byte offset from the pack-type byte to this handle's chain.
    Pos(u64),
    /// Dynamic alias: reuse the target handle's chain in this block.
    Alias(usize),
}

fn fst_decode_position_table(
    block_typ: u8,
    data: &[u8],
    base: usize,
    handle_count: usize,
) -> Result<(Vec<FstChainRef>, Vec<u64>), ResultError> {
    let mut entries: Vec<FstChainRef> = Vec::new();
    let mut lengths: Vec<u64> = Vec::new();
    let mut cursor = FstCursor::new(data, base);
    let mut pval: u64 = 0;
    let mut prev_pos: Option<usize> = None;
    let mut prev_alias: Option<i64> = None;
    let push_none_run = |entries: &mut Vec<FstChainRef>,
                         lengths: &mut Vec<u64>,
                         run: u64,
                         offset: usize|
     -> Result<(), ResultError> {
        let run = usize::try_from(run).map_err(|_| {
            fst_err(
                offset,
                format!("malformed FST position table at offset {offset}: zero run {run} is out of range"),
            )
        })?;
        if entries.len() + run > handle_count {
            return Err(fst_err(
                offset,
                format!(
                    "malformed FST position table at offset {offset}: {} entries exceed the {handle_count} hierarchy variables",
                    entries.len() + run
                ),
            ));
        }
        for _ in 0..run {
            entries.push(FstChainRef::None);
            lengths.push(0);
        }
        Ok(())
    };
    while cursor.remaining() > 0 {
        let entry_offset = cursor.offset();
        if block_typ == FST_BL_VCDATA_DYN_ALIAS2 {
            let first = cursor.peek().expect("remaining checked");
            if first & 1 == 1 {
                let encoded = cursor.svarint("position table")?;
                let shval = encoded >> 1;
                if shval > 0 {
                    let delta = u64::try_from(shval).expect("positive checked");
                    pval = pval.checked_add(delta).ok_or_else(|| {
                        fst_err(
                            entry_offset,
                            format!("malformed FST position table at offset {entry_offset}: chain offset overflows"),
                        )
                    })?;
                    if let Some(prev) = prev_pos {
                        let prev_off = match entries[prev] {
                            FstChainRef::Pos(off) => off,
                            _ => unreachable!("prev_pos always points at a Pos entry"),
                        };
                        lengths[prev] = pval - prev_off;
                    }
                    if entries.len() >= handle_count {
                        return Err(fst_err(
                            entry_offset,
                            format!(
                                "malformed FST position table at offset {entry_offset}: more entries than the {handle_count} hierarchy variables"
                            ),
                        ));
                    }
                    entries.push(FstChainRef::Pos(pval));
                    lengths.push(0);
                    prev_pos = Some(entries.len() - 1);
                } else if shval < 0 {
                    prev_alias = Some(shval);
                    let target = usize::try_from(-shval - 1).map_err(|_| {
                        fst_err(
                            entry_offset,
                            format!("malformed FST position table at offset {entry_offset}: alias value {shval} is out of range"),
                        )
                    })?;
                    if entries.len() >= handle_count {
                        return Err(fst_err(
                            entry_offset,
                            format!(
                                "malformed FST position table at offset {entry_offset}: more entries than the {handle_count} hierarchy variables"
                            ),
                        ));
                    }
                    entries.push(FstChainRef::Alias(target));
                    lengths.push(0);
                } else {
                    let Some(alias_value) = prev_alias else {
                        return Err(fst_err(
                            entry_offset,
                            format!(
                                "malformed FST position table at offset {entry_offset}: repeated dynamic alias with no previous alias"
                            ),
                        ));
                    };
                    let target = usize::try_from(-alias_value - 1).map_err(|_| {
                        fst_err(
                            entry_offset,
                            format!("malformed FST position table at offset {entry_offset}: alias value {alias_value} is out of range"),
                        )
                    })?;
                    if entries.len() >= handle_count {
                        return Err(fst_err(
                            entry_offset,
                            format!(
                                "malformed FST position table at offset {entry_offset}: more entries than the {handle_count} hierarchy variables"
                            ),
                        ));
                    }
                    entries.push(FstChainRef::Alias(target));
                    lengths.push(0);
                }
            } else {
                let value = cursor.varint("position table")?;
                push_none_run(&mut entries, &mut lengths, value >> 1, entry_offset)?;
            }
        } else {
            // FST_BL_VCDATA / FST_BL_VCDATA_DYN_ALIAS: odd cumulative
            // deltas, even zero runs. Block 5 (only) uses a zero entry as
            // a dynamic-alias marker followed by the target handle varint
            // (1-based on disk, so the target index is handle - 1).
            let value = cursor.varint32("position table")?;
            if value == 0 {
                if block_typ != FST_BL_VCDATA_DYN_ALIAS {
                    return Err(fst_err(
                        entry_offset,
                        format!(
                            "unsupported FST dynamic-alias position entry in a plain FST_BL_VCDATA block at offset {entry_offset}"
                        ),
                    ));
                }
                let handle = cursor.varint32("position table")?;
                if handle == 0 {
                    return Err(fst_err(
                        entry_offset,
                        format!(
                            "malformed FST dynamic alias in FST_BL_VCDATA_DYN_ALIAS block at offset {entry_offset}: alias handle 0 is out of range (handles are 1-based; handle 1 is the first variable)"
                        ),
                    ));
                }
                let target = usize::try_from(handle - 1).map_err(|_| {
                    fst_err(
                        entry_offset,
                        format!(
                            "malformed FST dynamic alias in FST_BL_VCDATA_DYN_ALIAS block at offset {entry_offset}: alias handle {handle} is out of range"
                        ),
                    )
                })?;
                if entries.len() >= handle_count {
                    return Err(fst_err(
                        entry_offset,
                        format!(
                            "malformed FST position table at offset {entry_offset}: more entries than the {handle_count} hierarchy variables"
                        ),
                    ));
                }
                entries.push(FstChainRef::Alias(target));
                lengths.push(0);
            } else if value & 1 == 1 {
                let delta = u64::from(value >> 1);
                if delta == 0 {
                    return Err(fst_err(
                        entry_offset,
                        format!(
                            "malformed FST position table at offset {entry_offset}: zero chain delta"
                        ),
                    ));
                }
                pval = pval.checked_add(delta).ok_or_else(|| {
                    fst_err(
                        entry_offset,
                        format!("malformed FST position table at offset {entry_offset}: chain offset overflows"),
                    )
                })?;
                if let Some(prev) = prev_pos {
                    let prev_off = match entries[prev] {
                        FstChainRef::Pos(off) => off,
                        _ => unreachable!("prev_pos always points at a Pos entry"),
                    };
                    lengths[prev] = pval - prev_off;
                }
                if entries.len() >= handle_count {
                    return Err(fst_err(
                        entry_offset,
                        format!(
                            "malformed FST position table at offset {entry_offset}: more entries than the {handle_count} hierarchy variables"
                        ),
                    ));
                }
                entries.push(FstChainRef::Pos(pval));
                lengths.push(0);
                prev_pos = Some(entries.len() - 1);
            } else {
                push_none_run(
                    &mut entries,
                    &mut lengths,
                    u64::from(value >> 1),
                    entry_offset,
                )?;
            }
        }
    }
    // The caller fills in the last chain's length from the sentinel offset.
    let _ = (pval, prev_pos);
    Ok((entries, lengths))
}

fn fst_resolve_chain(
    entries: &[FstChainRef],
    lengths: &[u64],
    mut index: usize,
    signal: &str,
    offset: usize,
    handle_skipped: &[bool],
    handle_names: &[String],
) -> Result<(u64, u64), ResultError> {
    let mut seen: BTreeSet<usize> = BTreeSet::new();
    loop {
        if !seen.insert(index) {
            return Err(fst_err(
                offset,
                format!(
                    "malformed FST dynamic alias for signal '{signal}' at offset {offset}: alias cycle at handle {index}"
                ),
            ));
        }
        match entries[index] {
            FstChainRef::Pos(chain_offset) => return Ok((chain_offset, lengths[index])),
            FstChainRef::Alias(target) => {
                if target >= entries.len() {
                    return Err(fst_err(
                        offset,
                        format!(
                            "malformed FST dynamic alias for signal '{signal}' at offset {offset}: target handle {target} has no position entry"
                        ),
                    ));
                }
                if handle_skipped.get(target).copied().unwrap_or(false) {
                    let target_name = handle_names
                        .get(target)
                        .map(String::as_str)
                        .unwrap_or_default();
                    return Err(fst_err(
                        offset,
                        format!(
                            "malformed FST dynamic alias for signal '{signal}' at offset {offset}: target handle {target} ('{target_name}') is a skipped GEN_STRING (type 21) variable; a kept signal cannot dynamically alias a skipped string variable"
                        ),
                    ));
                }
                index = target;
            }
            FstChainRef::None => {
                return Err(fst_err(
                    offset,
                    format!(
                        "malformed FST dynamic alias for signal '{signal}' at offset {offset}: target handle {index} has no changes in this block"
                    ),
                ));
            }
        }
    }
}

/// Per-handle decode inputs for one value-change block.
struct FstVcParams<'a> {
    lengths: &'a [u64],
    handle_real: &'a [bool],
    /// Per distinct handle: skipped `GEN_STRING` (21) placeholder.
    handle_skipped: &'a [bool],
    real_big_endian: bool,
    handle_names: &'a [String],
}

fn fst_vc_block(
    bytes: &[u8],
    block: &FstBlock,
    params: &FstVcParams<'_>,
    changes: &mut [Vec<(u64, f64)>],
    times: &mut BTreeSet<u64>,
    change_count: &mut usize,
) -> Result<(), ResultError> {
    let FstVcParams {
        lengths,
        handle_real,
        handle_skipped,
        real_big_endian,
        handle_names,
    } = *params;
    let handle_count = lengths.len();
    let data = fst_slice(bytes, block.data_start, block.end, "value-change block")?;
    if data.len() < 24 {
        return Err(fst_err(
            block.offset,
            format!(
                "truncated FST value-change block at offset {}: {} bytes, need at least 24",
                block.offset,
                data.len()
            ),
        ));
    }
    let beg = be_u64(data, 0, "value-change block")?;
    let _end = be_u64(data, 8, "value-change block")?;
    let _memory = be_u64(data, 16, "value-change block")?;
    let mut head = FstCursor::new(data, block.data_start);
    head.pos = 24;
    let frame_uclen = head.varint("value-change frame")?;
    let frame_clen = head.varint("value-change frame")?;
    let frame_maxhandle = head.varint("value-change frame")?;
    if frame_maxhandle > handle_count as u64 {
        return Err(fst_err(
            block.offset,
            format!(
                "malformed FST value-change block at offset {}: bits frame covers {frame_maxhandle} handles but the hierarchy has {handle_count}",
                block.offset
            ),
        ));
    }
    let frame_clen = usize::try_from(frame_clen).map_err(|_| {
        fst_err(
            block.offset,
            format!(
                "malformed FST value-change block at offset {}: bits length overflows",
                block.offset
            ),
        )
    })?;
    let bits_offset = head.offset();
    let bits_slice = head.take(frame_clen, "value-change bits")?;
    let bits_raw = if frame_uclen == frame_clen as u64 {
        bits_slice.to_vec()
    } else {
        fst_zlib(bits_slice, frame_uclen, "value-change bits", bits_offset)?
    };
    let vc_maxhandle = head.varint("value-change frame")?;
    if vc_maxhandle > handle_count as u64 {
        return Err(fst_err(
            block.offset,
            format!(
                "malformed FST value-change block at offset {}: waves table covers {vc_maxhandle} handles but the hierarchy has {handle_count}",
                block.offset
            ),
        ));
    }
    let vc_start = head.offset(); // file offset of the pack-type byte
    let packtype = head.byte("value-change pack type")?;
    // Trailing time-table footer: uncompressed length, compressed length,
    // item count, each a big-endian u64 in the block's last 24 bytes.
    if block.end - block.data_start < 32 {
        return Err(fst_err(
            block.offset,
            format!(
                "truncated FST value-change block at offset {}: too short for its time-table footer",
                block.offset
            ),
        ));
    }
    let tsec_uclen = be_u64(bytes, block.end - 24, "time table")?;
    let tsec_clen = be_u64(bytes, block.end - 16, "time table")?;
    let tsec_nitems = be_u64(bytes, block.end - 8, "time table")?;
    let tsec_clen = usize::try_from(tsec_clen).map_err(|_| {
        fst_err(
            block.end - 24,
            format!(
                "malformed FST time table at offset {}: compressed length overflows",
                block.end - 24
            ),
        )
    })?;
    let time_data_start = (block.end - 24).checked_sub(tsec_clen).ok_or_else(|| {
        fst_err(
            block.offset,
            format!("malformed FST value-change block at offset {}: time table extends before the block", block.offset),
        )
    })?;
    let indx_pntr = time_data_start.checked_sub(8).ok_or_else(|| {
        fst_err(
            block.offset,
            format!("malformed FST value-change block at offset {}: position table length field is missing", block.offset),
        )
    })?;
    if indx_pntr < head.offset() {
        return Err(fst_err(
            block.offset,
            format!(
                "malformed FST value-change block at offset {}: position table starts before the waves table",
                block.offset
            ),
        ));
    }
    let chain_clen = be_u64(bytes, indx_pntr, "position table")?;
    let chain_clen = usize::try_from(chain_clen).map_err(|_| {
        fst_err(
            indx_pntr,
            format!("malformed FST position table at offset {indx_pntr}: length overflows"),
        )
    })?;
    let indx_pos = indx_pntr.checked_sub(chain_clen).ok_or_else(|| {
        fst_err(
            indx_pntr,
            format!("malformed FST position table at offset {indx_pntr}: length {chain_clen} extends before the block"),
        )
    })?;
    if indx_pos < head.offset() {
        return Err(fst_err(
            indx_pntr,
            format!(
                "malformed FST position table at offset {indx_pntr}: starts before the waves table"
            ),
        ));
    }
    let position_data = fst_slice(bytes, indx_pos, indx_pntr, "position table")?;
    let time_slice = fst_slice(bytes, time_data_start, block.end - 24, "time table")?;
    let time_raw = if tsec_uclen == tsec_clen as u64 {
        time_slice.to_vec()
    } else {
        fst_zlib(time_slice, tsec_uclen, "time table", time_data_start)?
    };
    let nitems = usize::try_from(tsec_nitems).map_err(|_| {
        fst_err(
            block.end - 8,
            format!(
                "malformed FST time table at offset {}: item count overflows",
                block.end - 8
            ),
        )
    })?;
    if nitems > time_raw.len() {
        return Err(fst_err(
            time_data_start,
            format!(
                "truncated FST time table at offset {time_data_start}: {nitems} items cannot fit in {} bytes",
                time_raw.len()
            ),
        ));
    }
    let mut time_cursor = FstCursor::new(&time_raw, time_data_start);
    let mut time_table: Vec<u64> = Vec::new();
    let mut cumulative: u64 = 0;
    for _ in 0..nitems {
        let delta = time_cursor.varint("time table")?;
        cumulative = cumulative.checked_add(delta).ok_or_else(|| {
            fst_err(
                time_cursor.offset(),
                format!(
                    "malformed FST time table at offset {}: cumulative time overflows",
                    time_cursor.offset()
                ),
            )
        })?;
        time_table.push(cumulative);
    }
    // Position table, with the last chain's length from the waves-table end.
    let (entries, mut chain_lengths) =
        fst_decode_position_table(block.typ, position_data, indx_pos, handle_count)?;
    let sentinel = (indx_pos - vc_start) as u64;
    if let Some(last_pos) = entries
        .iter()
        .rposition(|entry| matches!(entry, FstChainRef::Pos(_)))
    {
        let last_off = match entries[last_pos] {
            FstChainRef::Pos(off) => off,
            _ => unreachable!("rposition found a Pos entry"),
        };
        if sentinel < last_off {
            return Err(fst_err(
                indx_pos,
                format!(
                    "malformed FST position table at offset {indx_pos}: last chain offset {last_off} exceeds the waves table"
                ),
            ));
        }
        chain_lengths[last_pos] = sentinel - last_off;
    }
    // Bits-array snapshot at the block begin time.
    let mut bits_cursor = FstCursor::new(&bits_raw, bits_offset);
    let frame_count = usize::try_from(frame_maxhandle).expect("checked against handle_count");
    for handle in 0..frame_count {
        if handle_skipped[handle] {
            // Skipped string placeholder: discard its dummy bits-array
            // bytes (the geometry length, 0 in the committed fixture) and
            // record no change, so following handles stay aligned.
            let dummy_len = usize::try_from(lengths[handle]).map_err(|_| {
                fst_err(
                    block.offset,
                    format!(
                        "malformed FST bits array for skipped signal '{}' at offset {}: dummy bit length overflows",
                        handle_names[handle], block.offset
                    ),
                )
            })?;
            bits_cursor.take(dummy_len, "value-change bits")?;
            continue;
        }
        // Real snapshot payloads are 8 native-endian f64 bytes, not ASCII
        // bits; every other handle is one ASCII byte per bit.
        let value = if handle_real[handle] {
            let stored = bits_cursor.take(8, "value-change bits")?;
            fst_f64_from_native(stored, real_big_endian)
        } else {
            let bit_len = usize::try_from(lengths[handle]).map_err(|_| {
                fst_err(
                    block.offset,
                    format!(
                        "malformed FST bits array for signal '{}' at offset {}: bit length overflows",
                        handle_names[handle], block.offset
                    ),
                )
            })?;
            let digits = bits_cursor.take(bit_len, "value-change bits")?;
            fst_ascii_value(digits, bits_offset, &handle_names[handle])?
        };
        fst_push_change(
            &mut changes[handle],
            times,
            change_count,
            beg,
            value,
            bits_offset,
            &handle_names[handle],
        )?;
    }
    // Wave chains, in handle order.
    for handle in 0..entries.len() {
        if handle_skipped[handle] {
            // Skipped string placeholder: its chain (if any) is ignored
            // wholesale; a kept handle dynamically aliasing it is refused
            // in `fst_resolve_chain` instead.
            continue;
        }
        let signal = &handle_names[handle];
        let (chain_offset, chain_len) = match entries[handle] {
            FstChainRef::None => continue,
            FstChainRef::Alias(_) => fst_resolve_chain(
                &entries,
                &chain_lengths,
                handle,
                signal,
                indx_pos,
                handle_skipped,
                handle_names,
            )?,
            FstChainRef::Pos(off) => (off, chain_lengths[handle]),
        };
        let chain_offset = usize::try_from(chain_offset).map_err(|_| {
            fst_err(
                indx_pos,
                format!("malformed FST chain for signal '{signal}' at offset {indx_pos}: offset overflows"),
            )
        })?;
        let chain_len = usize::try_from(chain_len).map_err(|_| {
            fst_err(
                indx_pos,
                format!("malformed FST chain for signal '{signal}' at offset {indx_pos}: length overflows"),
            )
        })?;
        let chain_start = vc_start.checked_add(chain_offset).ok_or_else(|| {
            fst_err(
                indx_pos,
                format!("malformed FST chain for signal '{signal}' at offset {indx_pos}: offset overflows"),
            )
        })?;
        if chain_len == 0 {
            return Err(fst_err(
                chain_start,
                format!(
                    "malformed FST chain for signal '{signal}' at offset {chain_start}: zero-length chain"
                ),
            ));
        }
        let chain_slice = fst_slice(
            bytes,
            chain_start,
            chain_start + chain_len,
            "value-change chain",
        )?;
        if chain_start + chain_len > indx_pos {
            return Err(fst_err(
                chain_start,
                format!(
                    "malformed FST chain for signal '{signal}' at offset {chain_start}: extends past the waves table"
                ),
            ));
        }
        let mut chain_cursor = FstCursor::new(chain_slice, chain_start);
        let prefix = chain_cursor.varint32("value-change chain")?;
        let stream: Vec<u8>;
        let stream_data: &[u8] = if prefix == 0 {
            chain_cursor.take(chain_cursor.remaining(), "value-change chain")?
        } else {
            let compressed = chain_cursor.take(chain_cursor.remaining(), "value-change chain")?;
            stream = match packtype {
                b'Z' | b'!' => fst_zlib(
                    compressed,
                    u64::from(prefix),
                    "value-change chain",
                    chain_start,
                )?,
                b'F' => {
                    return Err(fst_err(
                        vc_start,
                        format!(
                            "unsupported FST wave pack type 'F' (fastlz) for signal '{signal}' at offset {vc_start}: only zlib chains are in the supported subset"
                        ),
                    ));
                }
                b'4' => {
                    return Err(fst_err(
                        vc_start,
                        format!(
                            "unsupported FST wave pack type '4' (lz4) for signal '{signal}' at offset {vc_start}: only zlib chains are in the supported subset"
                        ),
                    ));
                }
                other => {
                    return Err(fst_err(
                        vc_start,
                        format!(
                            "unsupported FST wave pack type {other} for signal '{signal}' at offset {vc_start}: only zlib chains are in the supported subset"
                        ),
                    ));
                }
            };
            &stream
        };
        // Decode (time-index delta, value) pairs until the stream ends.
        let bit_len = usize::try_from(lengths[handle]).map_err(|_| {
            fst_err(
                chain_start,
                format!("malformed FST chain for signal '{signal}' at offset {chain_start}: bit length overflows"),
            )
        })?;
        let mut pairs = FstCursor::new(stream_data, chain_start);
        let mut time_index: usize = 0;
        let read_time = |index: usize| -> Result<u64, ResultError> {
            time_table.get(index).copied().ok_or_else(|| {
                fst_err(
                    chain_start,
                    format!(
                        "malformed FST chain for signal '{signal}' at offset {chain_start}: time index {index} is outside the {}-entry time table",
                        time_table.len()
                    ),
                )
            })
        };
        while pairs.remaining() > 0 {
            let pair_offset = pairs.offset();
            let vli = pairs.varint32("value-change chain")?;
            if handle_real[handle] {
                // Real waves: `(delta << 1) | 1` carries the 8 native-byte
                // f64; `(delta << 1)` carries its 64 ASCII bits instead.
                let delta = (vli >> 1) as usize;
                time_index = time_index.checked_add(delta).ok_or_else(|| {
                    fst_err(
                        pair_offset,
                        format!("malformed FST chain for signal '{signal}' at offset {pair_offset}: time index overflows"),
                    )
                })?;
                let time = read_time(time_index)?;
                let value = if vli & 1 == 1 {
                    let stored = pairs.take(8, "value-change chain")?;
                    fst_f64_from_native(stored, real_big_endian)
                } else {
                    let digits = pairs.take(64, "value-change chain")?;
                    fst_real_ascii_value(digits, pair_offset, signal)?
                };
                fst_push_change(
                    &mut changes[handle],
                    times,
                    change_count,
                    time,
                    value,
                    pair_offset,
                    signal,
                )?;
            } else if bit_len == 1 {
                let (delta, value) = if vli & 1 == 0 {
                    (
                        (vli >> 2) as usize,
                        if (vli >> 1) & 1 == 1 { 1.0 } else { 0.0 },
                    )
                } else {
                    let code = (vli >> 1) & 7;
                    (
                        (vli >> 4) as usize,
                        fst_scalar_value(code, pair_offset, signal)?,
                    )
                };
                time_index = time_index.checked_add(delta).ok_or_else(|| {
                    fst_err(
                        pair_offset,
                        format!("malformed FST chain for signal '{signal}' at offset {pair_offset}: time index overflows"),
                    )
                })?;
                let time = read_time(time_index)?;
                fst_push_change(
                    &mut changes[handle],
                    times,
                    change_count,
                    time,
                    value,
                    pair_offset,
                    signal,
                )?;
            } else {
                let delta = (vli >> 1) as usize;
                time_index = time_index.checked_add(delta).ok_or_else(|| {
                    fst_err(
                        pair_offset,
                        format!("malformed FST chain for signal '{signal}' at offset {pair_offset}: time index overflows"),
                    )
                })?;
                let time = read_time(time_index)?;
                let value = if vli & 1 == 1 {
                    let digits = pairs.take(bit_len, "value-change chain")?;
                    fst_ascii_value(digits, pair_offset, signal)?
                } else {
                    let nbytes = bit_len.div_ceil(8);
                    let packed = pairs.take(nbytes, "value-change chain")?;
                    let pad = nbytes * 8 - bit_len;
                    let significant = nbytes * 8 - pad;
                    let mut acc = 0.0f64;
                    let mut bit_pos = 0usize;
                    for byte in packed {
                        for shift in (0..8).rev() {
                            if bit_pos >= significant {
                                break;
                            }
                            acc = acc * 2.0 + f64::from((byte >> shift) & 1);
                            bit_pos += 1;
                        }
                    }
                    acc
                };
                fst_push_change(
                    &mut changes[handle],
                    times,
                    change_count,
                    time,
                    value,
                    pair_offset,
                    signal,
                )?;
            }
        }
    }
    Ok(())
}

fn fst_manifest(bytes: &[u8]) -> RunManifest {
    RunManifest {
        run_id: "fst-import".to_string(),
        project_id: "fst-import".to_string(),
        project_revision: 0,
        analysis: "digital".to_string(),
        input_hash: format!("{:016x}", fnv1a_bytes(bytes)),
        solver: "fst".to_string(),
        solver_version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace() -> VcdTrace {
        VcdTrace {
            signals: vec![
                VcdSignal {
                    name: "clk".to_string(),
                    changes: vec![
                        (0.0, VcdScalar::Zero),
                        (5.0, VcdScalar::One),
                        (7.5, VcdScalar::Zero),
                        (10.0, VcdScalar::One),
                    ],
                },
                VcdSignal {
                    name: "q".to_string(),
                    changes: vec![
                        (5.0, VcdScalar::One),
                        (15.0, VcdScalar::X),
                        (20.0, VcdScalar::Z),
                        (25.0, VcdScalar::One),
                    ],
                },
            ],
        }
    }

    fn value_at(set: &ResultSet, name: &str, time: f64) -> f64 {
        let signal = &set.signals()[name];
        let index = signal
            .axis
            .iter()
            .position(|candidate| *candidate == time)
            .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
        signal.values[index]
    }

    #[test]
    fn writer_emits_the_required_header_and_changes() {
        let text = write_vcd(&trace());
        assert!(text.contains("$timescale 1ns $end"), "{text}");
        assert!(text.contains("$scope module top $end"), "{text}");
        assert!(text.contains("$var wire 1 ! clk $end"), "{text}");
        assert!(text.contains("$var wire 1 \" q $end"), "{text}");
        assert!(text.contains("$enddefinitions $end"), "{text}");
        assert!(text.contains("#5\n"), "{text}");
        assert!(text.contains("1!\n"), "{text}");
        assert!(text.contains("x\"\n"), "{text}");
        assert!(text.contains("z\"\n"), "{text}");
    }

    #[test]
    fn writer_reader_round_trip_preserves_transitions() {
        let original = trace();
        let imported = read_vcd(&write_vcd(&original)).unwrap();
        for signal in &original.signals {
            let name = format!("top.{}", signal.name);
            for (time, value) in &signal.changes {
                let actual = value_at(&imported, &name, *time);
                match value {
                    VcdScalar::X | VcdScalar::Z => assert!(actual.is_nan(), "{name} at {time}"),
                    other => assert_eq!(actual, other.to_f64(), "{name} at {time}"),
                }
            }
        }
        // A declared net starts unknown before its first change.
        assert!(value_at(&imported, "top.q", 0.0).is_nan());
    }

    #[test]
    fn multi_scope_names_are_flattened() {
        let text = "\
$scope module top $end
$scope module u1 $end
$var wire 1 ! a $end
$upscope $end
$scope module u2 $end
$var wire 1 \" b $end
$upscope $end
$upscope $end
$enddefinitions $end
#0
1!
0\"
";
        let set = read_vcd(text).unwrap();
        assert_eq!(value_at(&set, "top.u1.a", 0.0), 1.0);
        assert_eq!(value_at(&set, "top.u2.b", 0.0), 0.0);
    }

    #[test]
    fn vectors_map_to_their_integer_value_and_x_maps_to_nan() {
        let text = "\
$var wire 4 ! bus $end
$enddefinitions $end
#0
b1010 !
#10
b1x10 !
";
        let set = read_vcd(text).unwrap();
        assert_eq!(value_at(&set, "bus", 0.0), 10.0);
        assert!(value_at(&set, "bus", 10.0).is_nan());
        // The union axis keeps the value held between timestamps.
        assert_eq!(value_at(&set, "bus", 0.0), 10.0);
    }

    #[test]
    fn malformed_headers_are_rejected_with_lines() {
        let unterminated = "$var wire 1 ! a\n$enddefinitions $end\n";
        let error = read_vcd(unterminated).unwrap_err();
        assert!(error.0.contains("line 1"), "{error}");

        let missing = "$var wire 1 ! a $end\n#0\n1!\n";
        let error = read_vcd(missing).unwrap_err();
        assert!(error.0.contains("$enddefinitions"), "{error}");

        let stray = "$upscope $end\n$enddefinitions $end\n";
        let error = read_vcd(stray).unwrap_err();
        assert!(
            error.0.contains("line 1") && error.0.contains("$upscope"),
            "{error}"
        );

        let unknown = "$frobnicate x $end\n$enddefinitions $end\n";
        let error = read_vcd(unknown).unwrap_err();
        assert!(error.0.contains("unknown VCD section"), "{error}");
    }

    #[test]
    fn malformed_timestamps_are_rejected_with_lines() {
        let base = "$var wire 1 ! a $end\n$enddefinitions $end\n";
        for timestamp in ["#-1", "#abc"] {
            let text = format!("{base}{timestamp}\n");
            let error = read_vcd(&text).unwrap_err();
            assert!(error.0.contains("line 3"), "{timestamp}: {error}");
        }
        let decreasing = format!("{base}#5\n#3\n");
        let error = read_vcd(&decreasing).unwrap_err();
        assert!(error.0.contains("before the previous"), "{error}");
    }

    #[test]
    fn malformed_changes_are_rejected_with_lines() {
        let base = "$var wire 1 ! a $end\n$enddefinitions $end\n#0\n";
        let undeclared = format!("{base}1\"\n");
        let error = read_vcd(&undeclared).unwrap_err();
        assert!(error.0.contains("undeclared identifier"), "{error}");

        let invalid = format!("{base}q!\n");
        let error = read_vcd(&invalid).unwrap_err();
        assert!(error.0.contains("invalid VCD change"), "{error}");

        let wide = "$var wire 2 ! a $end\n$enddefinitions $end\n#0\nb101 !\n";
        let error = read_vcd(wide).unwrap_err();
        assert!(error.0.contains("wider than"), "{error}");

        let real = "$var wire 1 ! a $end\n$enddefinitions $end\n#0\nr1.5 !\n";
        let error = read_vcd(real).unwrap_err();
        assert!(error.0.contains("real-valued"), "{error}");

        let before = "1!\n$enddefinitions $end\n";
        let error = read_vcd(before).unwrap_err();
        assert!(error.0.contains("before $enddefinitions"), "{error}");
    }

    #[test]
    fn bounds_are_enforced() {
        let mut text = String::new();
        for index in 0..=VCD_MAX_SIGNALS {
            text.push_str(&format!(
                "$var wire 1 {} n{index} $end\n",
                identifier(index)
            ));
        }
        text.push_str("$enddefinitions $end\n");
        let error = read_vcd(&text).unwrap_err();
        assert!(error.0.contains("more than"), "{error}");

        // 256 signals over 3907 timestamps is more than one million samples.
        let mut text = String::new();
        for index in 0..VCD_MAX_SIGNALS {
            text.push_str(&format!(
                "$var wire 1 {} n{index} $end\n",
                identifier(index)
            ));
        }
        text.push_str("$enddefinitions $end\n");
        for step in 0..3907 {
            text.push_str(&format!("#{step}\n"));
        }
        let error = read_vcd(&text).unwrap_err();
        assert!(error.0.contains("sample limit"), "{error}");
    }

    #[test]
    fn empty_files() {
        assert!(read_vcd("").is_err());
        assert!(read_vcd("   \n\n").is_err());
        let empty = read_vcd("$enddefinitions $end\n").unwrap();
        assert!(empty.signals().is_empty());
        assert_eq!(empty.manifest().run_id, "vcd-import");
    }

    // --- FST test builder -----------------------------------------------------
    //
    // These helpers emit FST bytes from the documented wire format (see
    // `read_fst`): big-endian block framing, LEB128 varints, zlib streams
    // via flate2, bits arrays, wave chains, position and time tables.

    fn fst_put_u64(out: &mut Vec<u8>, value: u64) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    fn fst_put_varint(out: &mut Vec<u8>, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                return;
            }
        }
    }

    fn fst_put_svarint(out: &mut Vec<u8>, mut value: i64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
            if !done {
                byte |= 0x80;
            }
            out.push(byte);
            if done {
                return;
            }
        }
    }

    fn fst_zlib(data: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn fst_block(typ: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![typ];
        fst_put_u64(&mut out, payload.len() as u64 + 8);
        out.extend_from_slice(payload);
        out
    }

    fn fst_header_block(
        start: u64,
        end: u64,
        scope_count: u64,
        hier_var_count: u64,
        distinct: u64,
        vc_count: u64,
        timescale: i8,
    ) -> Vec<u8> {
        let mut data = vec![0u8; 321];
        data[0..8].copy_from_slice(&start.to_be_bytes());
        data[8..16].copy_from_slice(&end.to_be_bytes());
        data[16..24].copy_from_slice(&std::f64::consts::E.to_be_bytes());
        data[32..40].copy_from_slice(&scope_count.to_be_bytes());
        data[40..48].copy_from_slice(&hier_var_count.to_be_bytes());
        data[48..56].copy_from_slice(&distinct.to_be_bytes());
        data[56..64].copy_from_slice(&vc_count.to_be_bytes());
        data[64] = timescale as u8;
        data[65..69].copy_from_slice(b"test");
        data[312] = 0;
        fst_block(0, &data)
    }

    fn fst_geom_block(lens: &[u64], compress: bool) -> Vec<u8> {
        let mut raw = Vec::new();
        for len in lens {
            fst_put_varint(&mut raw, *len);
        }
        let mut payload = Vec::new();
        fst_put_u64(&mut payload, raw.len() as u64);
        fst_put_u64(&mut payload, lens.len() as u64);
        if compress {
            payload.extend_from_slice(&fst_zlib(&raw));
        } else {
            payload.extend_from_slice(&raw);
        }
        fst_block(3, &payload)
    }

    enum FstTestHier {
        Scope(u8, String, String),
        Upscope,
        Var {
            typ: u8,
            dir: u8,
            name: String,
            len: u64,
            alias: u64,
        },
        Attr {
            typ: u8,
            subtype: u8,
            name: String,
            arg: u64,
        },
        AttrEnd,
    }

    fn fst_hier_raw(entries: &[FstTestHier]) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in entries {
            match entry {
                FstTestHier::Scope(typ, name, component) => {
                    out.push(254);
                    out.push(*typ);
                    out.extend_from_slice(name.as_bytes());
                    out.push(0);
                    out.extend_from_slice(component.as_bytes());
                    out.push(0);
                }
                FstTestHier::Upscope => out.push(255),
                FstTestHier::Var {
                    typ,
                    dir,
                    name,
                    len,
                    alias,
                } => {
                    out.push(*typ);
                    out.push(*dir);
                    out.extend_from_slice(name.as_bytes());
                    out.push(0);
                    fst_put_varint(&mut out, *len);
                    fst_put_varint(&mut out, *alias);
                }
                FstTestHier::Attr {
                    typ,
                    subtype,
                    name,
                    arg,
                } => {
                    out.push(252);
                    out.push(*typ);
                    out.push(*subtype);
                    out.extend_from_slice(name.as_bytes());
                    out.push(0);
                    fst_put_varint(&mut out, *arg);
                }
                FstTestHier::AttrEnd => out.push(253),
            }
        }
        out
    }

    fn fst_hier_block(entries: &[FstTestHier]) -> Vec<u8> {
        let raw = fst_hier_raw(entries);
        let mut payload = Vec::new();
        fst_put_u64(&mut payload, raw.len() as u64);
        payload.extend_from_slice(&fst_zlib(&raw));
        fst_block(4, &payload)
    }

    #[derive(Clone)]
    enum FstTestWave {
        Scalar(u8),
        Ascii(String),
        Packed(u64),
        /// Real binary wave: `(delta << 1) | 1` + 8 big-endian f64 bytes
        /// (the builder's header writes the endianness test big-endian, so
        /// big-endian is the file's native order).
        Real(f64),
        /// Real binary wave in little-endian (for files whose header test
        /// value is patched to little-endian).
        RealLe(f64),
        /// Real flag-0 ASCII wave: `(delta << 1)` + 64 ASCII bit characters
        /// of the given f64 bit pattern, most significant bit first.
        RealAscii(u64),
    }

    #[derive(Clone)]
    struct FstTestHandle {
        bits: Vec<u8>,
        waves: Vec<(usize, FstTestWave)>,
    }

    fn fst_encode_wave(bit_len: usize, waves: &[(usize, FstTestWave)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut prev = 0usize;
        for (index, wave) in waves {
            let delta = (*index - prev) as u64;
            prev = *index;
            match wave {
                FstTestWave::Scalar(ch) => {
                    let value = match ch.to_ascii_uppercase() {
                        b'0' => delta << 2,
                        b'1' => (delta << 2) | 2,
                        other => {
                            let code = b"XZHUWL-?"
                                .iter()
                                .position(|c| *c == other)
                                .expect("test scalar letter")
                                as u64;
                            (delta << 4) | (code << 1) | 1
                        }
                    };
                    fst_put_varint(&mut out, value);
                }
                FstTestWave::Ascii(text) => {
                    assert_eq!(text.len(), bit_len);
                    fst_put_varint(&mut out, (delta << 1) | 1);
                    out.extend_from_slice(text.as_bytes());
                }
                FstTestWave::Packed(value) => {
                    let nbytes = bit_len.div_ceil(8);
                    let pad = nbytes * 8 - bit_len;
                    let shifted = (*value as u128) << pad;
                    fst_put_varint(&mut out, delta << 1);
                    for shift in (0..nbytes).rev() {
                        out.push(((shifted >> (8 * shift)) & 0xff) as u8);
                    }
                }
                FstTestWave::Real(value) => {
                    fst_put_varint(&mut out, (delta << 1) | 1);
                    out.extend_from_slice(&value.to_be_bytes());
                }
                FstTestWave::RealLe(value) => {
                    fst_put_varint(&mut out, (delta << 1) | 1);
                    out.extend_from_slice(&value.to_le_bytes());
                }
                FstTestWave::RealAscii(bits) => {
                    fst_put_varint(&mut out, delta << 1);
                    for shift in (0..64).rev() {
                        out.push(if (bits >> shift) & 1 == 1 { b'1' } else { b'0' });
                    }
                }
            }
        }
        out
    }

    #[derive(Clone)]
    struct FstTestVc {
        beg: u64,
        end: u64,
        bit_lens: Vec<usize>,
        handles: Vec<FstTestHandle>,
        times: Vec<u64>,
        compress_bits: bool,
        compress_waves: bool,
        compress_time: bool,
        dyn_alias2: bool,
        dyn_alias: bool,
        alias_targets: Vec<(usize, usize)>,
        raw_alias_handles: Vec<(usize, u64)>,
        packtype: u8,
    }

    #[derive(Clone, Copy)]
    enum FstTestChain {
        None,
        Pos(u64),
        Alias(usize),
        /// Block-5 zero entry followed by this raw on-disk handle varint
        /// (used to build malformed handle-0 and plain-block streams).
        RawAlias(u64),
    }

    fn fst_vc_block_bytes(spec: &FstTestVc) -> Vec<u8> {
        // Bits array: one ASCII byte per bit for every listed handle.
        let mut bits_raw = Vec::new();
        for handle in &spec.handles {
            bits_raw.extend_from_slice(&handle.bits);
        }
        let bits_stored = if spec.compress_bits {
            fst_zlib(&bits_raw)
        } else {
            bits_raw.clone()
        };
        // Wave chains, deduplicated in the dynamic-alias layouts, or as
        // directed by alias_targets / raw_alias_handles.
        let mut chains: Vec<u8> = Vec::new();
        let mut seen: Vec<(Vec<u8>, usize)> = Vec::new();
        let mut refs: Vec<FstTestChain> = Vec::new();
        for (index, handle) in spec.handles.iter().enumerate() {
            if handle.waves.is_empty() {
                refs.push(FstTestChain::None);
                continue;
            }
            if let Some((_, target)) = spec.alias_targets.iter().find(|(i, _)| *i == index) {
                refs.push(FstTestChain::Alias(*target));
                continue;
            }
            if let Some((_, raw_handle)) = spec.raw_alias_handles.iter().find(|(i, _)| *i == index)
            {
                refs.push(FstTestChain::RawAlias(*raw_handle));
                continue;
            }
            let raw = fst_encode_wave(spec.bit_lens[index], &handle.waves);
            if (spec.dyn_alias2 || spec.dyn_alias)
                && let Some((_, first)) = seen.iter().find(|(prev, _)| *prev == raw)
            {
                refs.push(FstTestChain::Alias(*first));
                continue;
            }
            let offset = chains.len() as u64 + 1;
            if spec.compress_waves {
                fst_put_varint(&mut chains, raw.len() as u64);
                chains.extend_from_slice(&fst_zlib(&raw));
            } else {
                fst_put_varint(&mut chains, 0);
                chains.extend_from_slice(&raw);
            }
            if spec.dyn_alias2 || spec.dyn_alias {
                seen.push((raw, index));
            }
            refs.push(FstTestChain::Pos(offset));
        }
        // Position table.
        let mut position = Vec::new();
        let mut run = 0u64;
        let mut prev_pos = 0u64;
        let mut prev_alias: Option<i64> = None;
        for chain in &refs {
            match *chain {
                FstTestChain::None => run += 1,
                FstTestChain::Pos(offset) => {
                    if run > 0 {
                        fst_put_varint(&mut position, run << 1);
                        run = 0;
                    }
                    if spec.dyn_alias2 {
                        let delta = (offset - prev_pos) as i64;
                        fst_put_svarint(&mut position, (delta << 1) | 1);
                    } else {
                        fst_put_varint(&mut position, ((offset - prev_pos) << 1) | 1);
                    }
                    prev_pos = offset;
                }
                FstTestChain::Alias(target) => {
                    if run > 0 {
                        fst_put_varint(&mut position, run << 1);
                        run = 0;
                    }
                    if spec.dyn_alias2 {
                        let shval = -(target as i64) - 1;
                        if prev_alias == Some(shval) {
                            fst_put_svarint(&mut position, 1);
                        } else {
                            fst_put_svarint(&mut position, (shval << 1) | 1);
                            prev_alias = Some(shval);
                        }
                    } else {
                        // Block-5 form: zero entry, then the 1-based
                        // target handle.
                        fst_put_varint(&mut position, 0);
                        fst_put_varint(&mut position, target as u64 + 1);
                    }
                }
                FstTestChain::RawAlias(raw_handle) => {
                    if run > 0 {
                        fst_put_varint(&mut position, run << 1);
                        run = 0;
                    }
                    fst_put_varint(&mut position, 0);
                    fst_put_varint(&mut position, raw_handle);
                }
            }
        }
        if run > 0 {
            fst_put_varint(&mut position, run << 1);
        }
        // Time table: deltas of the absolute times starting from zero.
        let mut time_raw = Vec::new();
        let mut prev_time = 0u64;
        for time in &spec.times {
            fst_put_varint(&mut time_raw, time - prev_time);
            prev_time = *time;
        }
        let time_stored = if spec.compress_time {
            fst_zlib(&time_raw)
        } else {
            time_raw.clone()
        };
        let memory = (bits_raw.len()
            + spec
                .handles
                .iter()
                .map(|handle| handle.waves.len())
                .sum::<usize>()) as u64;
        let mut payload = Vec::new();
        fst_put_u64(&mut payload, spec.beg);
        fst_put_u64(&mut payload, spec.end);
        fst_put_u64(&mut payload, memory);
        fst_put_varint(&mut payload, bits_raw.len() as u64);
        fst_put_varint(&mut payload, bits_stored.len() as u64);
        fst_put_varint(&mut payload, spec.handles.len() as u64);
        payload.extend_from_slice(&bits_stored);
        fst_put_varint(&mut payload, spec.handles.len() as u64);
        payload.push(spec.packtype);
        payload.extend_from_slice(&chains);
        payload.extend_from_slice(&position);
        fst_put_u64(&mut payload, position.len() as u64);
        payload.extend_from_slice(&time_stored);
        fst_put_u64(&mut payload, time_raw.len() as u64);
        fst_put_u64(&mut payload, time_stored.len() as u64);
        fst_put_u64(&mut payload, spec.times.len() as u64);
        fst_block(
            if spec.dyn_alias2 {
                8
            } else if spec.dyn_alias {
                5
            } else {
                1
            },
            &payload,
        )
    }

    fn fst_assemble(
        header: Vec<u8>,
        vcs: &[Vec<u8>],
        geom: Option<Vec<u8>>,
        hier: Option<Vec<u8>>,
    ) -> Vec<u8> {
        let mut out = header;
        for vc in vcs {
            out.extend_from_slice(vc);
        }
        if let Some(geom) = geom {
            out.extend_from_slice(&geom);
        }
        if let Some(hier) = hier {
            out.extend_from_slice(&hier);
        }
        out
    }

    fn fst_handle(bits: &str, waves: Vec<(usize, FstTestWave)>) -> FstTestHandle {
        FstTestHandle {
            bits: bits.as_bytes().to_vec(),
            waves,
        }
    }

    fn fst_handle_bytes(bits: Vec<u8>, waves: Vec<(usize, FstTestWave)>) -> FstTestHandle {
        FstTestHandle { bits, waves }
    }

    fn fst_minimal() -> Vec<u8> {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 5,
            bit_lens: vec![1],
            handles: vec![fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))])],
            times: vec![0, 5],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1], false)),
            Some(fst_hier_block(&hier)),
        )
    }

    fn assert_fst_signal(set: &ResultSet, name: &str, axis: &[f64], values: &[f64]) {
        let signal = &set.signals()[name];
        assert_eq!(signal.axis.as_slice(), axis, "axis of {name}");
        assert_eq!(signal.values.len(), values.len(), "length of {name}");
        for (actual, expected) in signal.values.iter().zip(values.iter()) {
            assert!(
                *actual == *expected || (actual.is_nan() && expected.is_nan()),
                "{name}: expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn fst_scalar_hierarchy_changes_and_structural_alias() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Attr {
                typ: 1,
                subtype: 2,
                name: "comment".to_string(),
                arg: 42,
            },
            FstTestHier::AttrEnd,
            FstTestHier::Scope(0, "u1".to_string(), "u1comp".to_string()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 1,
                name: "data".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk_alias".to_string(),
                len: 1,
                alias: 1,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 15,
            bit_lens: vec![1, 1],
            handles: vec![
                fst_handle(
                    "0",
                    vec![
                        (1, FstTestWave::Scalar(b'1')),
                        (3, FstTestWave::Scalar(b'0')),
                    ],
                ),
                fst_handle("1", vec![(2, FstTestWave::Scalar(b'X'))]),
            ],
            times: vec![0, 5, 10, 15],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 15, 2, 3, 2, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1, 1], true)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        // Times are kept as written in timescale units (exponent -9), not
        // converted to seconds.
        assert_fst_signal(
            &set,
            "top.u1.clk",
            &[0.0, 5.0, 10.0, 15.0],
            &[0.0, 1.0, 1.0, 0.0],
        );
        assert_fst_signal(
            &set,
            "top.u1.data",
            &[0.0, 5.0, 10.0, 15.0],
            &[1.0, 1.0, f64::NAN, f64::NAN],
        );
        assert_fst_signal(
            &set,
            "top.clk_alias",
            &[0.0, 5.0, 10.0, 15.0],
            &[0.0, 1.0, 1.0, 0.0],
        );
        assert_eq!(set.manifest().run_id, "fst-import");
        assert_eq!(set.manifest().solver, "fst");
        assert_eq!(set.manifest().input_hash.len(), 16);
        let again = read_fst(&bytes).unwrap();
        assert_eq!(set.manifest().input_hash, again.manifest().input_hash);
    }

    #[test]
    fn fst_vector_var_ascii_packed_and_xz_mapping() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "bus".to_string(),
                len: 4,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 30,
            bit_lens: vec![4],
            handles: vec![fst_handle(
                "0000",
                vec![
                    (1, FstTestWave::Ascii("1010".to_string())),
                    (2, FstTestWave::Ascii("1x10".to_string())),
                    (3, FstTestWave::Packed(3)),
                ],
            )],
            times: vec![0, 10, 20, 30],
            compress_bits: false,
            compress_waves: true,
            compress_time: false,
            dyn_alias2: false,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'!',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 30, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[4], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(
            &set,
            "top.bus",
            &[0.0, 10.0, 20.0, 30.0],
            &[0.0, 10.0, f64::NAN, 3.0],
        );
    }

    #[test]
    fn fst_scalar_x_and_z_map_to_nan() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 23,
                dir: 0,
                name: "q".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![1],
            handles: vec![fst_handle(
                "x",
                vec![
                    (1, FstTestWave::Scalar(b'Z')),
                    (2, FstTestWave::Scalar(b'1')),
                ],
            )],
            times: vec![0, 5, 10],
            compress_bits: true,
            compress_waves: false,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1], true)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.q", &[0.0, 5.0, 10.0], &[f64::NAN, f64::NAN, 1.0]);
    }

    #[test]
    fn fst_multi_frame_absolute_time_deltas() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "data".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let first = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![1, 1],
            handles: vec![
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle("0", vec![]),
            ],
            times: vec![0, 10],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        // Second frame: its time deltas are absolute (10, 20, 15), and its
        // bits snapshot at t=10 is overridden by a wave change at t=10.
        let second = FstTestVc {
            beg: 10,
            end: 45,
            bit_lens: vec![1, 1],
            handles: vec![
                fst_handle("1", vec![(2, FstTestWave::Scalar(b'0'))]),
                fst_handle(
                    "0",
                    vec![
                        (0, FstTestWave::Scalar(b'1')),
                        (1, FstTestWave::Scalar(b'1')),
                    ],
                ),
            ],
            times: vec![10, 30, 45],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 45, 1, 2, 2, 2, -9),
            &[fst_vc_block_bytes(&first), fst_vc_block_bytes(&second)],
            Some(fst_geom_block(&[1, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(
            &set,
            "top.clk",
            &[0.0, 10.0, 30.0, 45.0],
            &[0.0, 1.0, 1.0, 0.0],
        );
        assert_fst_signal(
            &set,
            "top.data",
            &[0.0, 10.0, 30.0, 45.0],
            &[0.0, 1.0, 1.0, 1.0],
        );
    }

    #[test]
    fn fst_dyn_alias2_dynamic_alias_reuses_chain() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "a".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "b".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "c".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let shared = vec![
            (1, FstTestWave::Scalar(b'1')),
            (2, FstTestWave::Scalar(b'0')),
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![1, 1, 1],
            handles: vec![
                fst_handle("0", shared.clone()),
                fst_handle("0", shared),
                fst_handle(
                    "1",
                    vec![
                        (1, FstTestWave::Scalar(b'0')),
                        (2, FstTestWave::Scalar(b'1')),
                    ],
                ),
            ],
            times: vec![0, 5, 10],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 3, 3, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1, 1, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.a", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
        assert_fst_signal(&set, "top.b", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
        assert_fst_signal(&set, "top.c", &[0.0, 5.0, 10.0], &[1.0, 0.0, 1.0]);
    }

    #[test]
    fn fst_dyn_alias_block5_reuses_chain_for_both_names() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "a".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "b".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "c".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let shared = vec![
            (1, FstTestWave::Scalar(b'1')),
            (2, FstTestWave::Scalar(b'0')),
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![1, 1, 1],
            handles: vec![
                fst_handle("0", shared.clone()),
                fst_handle("0", shared),
                fst_handle(
                    "1",
                    vec![
                        (1, FstTestWave::Scalar(b'0')),
                        (2, FstTestWave::Scalar(b'1')),
                    ],
                ),
            ],
            times: vec![0, 5, 10],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: false,
            dyn_alias: true,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 3, 3, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1, 1, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        // Both aliased names track the one stored chain: they change at
        // 5 and 10 under either handle.
        assert_fst_signal(&set, "top.a", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
        assert_fst_signal(&set, "top.b", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
        assert_fst_signal(&set, "top.c", &[0.0, 5.0, 10.0], &[1.0, 0.0, 1.0]);
    }

    #[test]
    fn fst_dyn_alias_block5_forward_alias_and_zero_run() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "a".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "b".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "c".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let shared = vec![
            (1, FstTestWave::Scalar(b'1')),
            (2, FstTestWave::Scalar(b'0')),
        ];
        // a aliases c, whose chain is only defined later in the position
        // table; b has no changes (a zero-run between the alias and the
        // chain). The whole table is decoded before resolution, as for
        // block 8.
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![1, 1, 1],
            handles: vec![
                fst_handle("0", shared.clone()),
                fst_handle("1", vec![]),
                fst_handle("0", shared),
            ],
            times: vec![0, 5, 10],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: false,
            dyn_alias: true,
            alias_targets: vec![(0, 2)],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 3, 3, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1, 1, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.a", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
        assert_fst_signal(&set, "top.b", &[0.0, 5.0, 10.0], &[1.0, 1.0, 1.0]);
        assert_fst_signal(&set, "top.c", &[0.0, 5.0, 10.0], &[0.0, 1.0, 0.0]);
    }

    #[test]
    fn fst_dyn_alias_block5_malformed_aliases_error() {
        fn var_hier(names: &[&str]) -> Vec<FstTestHier> {
            let mut hier = vec![FstTestHier::Scope(0, "top".to_string(), String::new())];
            for name in names {
                hier.push(FstTestHier::Var {
                    typ: 16,
                    dir: 0,
                    name: (*name).to_string(),
                    len: 1,
                    alias: 0,
                });
            }
            hier.push(FstTestHier::Upscope);
            hier
        }
        // Alias handle 0: handles are 1-based, so 0 names no variable.
        let vc = FstTestVc {
            beg: 0,
            end: 5,
            bit_lens: vec![1],
            handles: vec![fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))])],
            times: vec![0, 5],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: false,
            dyn_alias: true,
            alias_targets: vec![],
            raw_alias_handles: vec![(0, 0)],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1], false)),
            Some(fst_hier_block(&var_hier(&["a"]))),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("alias handle 0"), "{error}");
        assert!(error.0.contains("offset"), "{error}");

        // The same zero entry in a plain block 1 stream stays unsupported.
        let plain = FstTestVc {
            dyn_alias: false,
            raw_alias_handles: vec![(0, 1)],
            ..vc.clone()
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&plain)],
            Some(fst_geom_block(&[1], false)),
            Some(fst_hier_block(&var_hier(&["a"]))),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("plain FST_BL_VCDATA"), "{error}");
        assert!(error.0.contains("offset"), "{error}");

        // Alias target handle beyond the hierarchy.
        let out_of_range = FstTestVc {
            beg: 0,
            end: 5,
            bit_lens: vec![1, 1],
            handles: vec![
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'0'))]),
            ],
            times: vec![0, 5],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: false,
            dyn_alias: true,
            alias_targets: vec![(0, 99)],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 2, 2, 1, -9),
            &[fst_vc_block_bytes(&out_of_range)],
            Some(fst_geom_block(&[1, 1], false)),
            Some(fst_hier_block(&var_hier(&["a", "b"]))),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("target handle 99"), "{error}");
        assert!(error.0.contains("offset"), "{error}");

        // Two aliases naming each other form a cycle.
        let cycle = FstTestVc {
            alias_targets: vec![(0, 1), (1, 0)],
            ..out_of_range.clone()
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 2, 2, 1, -9),
            &[fst_vc_block_bytes(&cycle)],
            Some(fst_geom_block(&[1, 1], false)),
            Some(fst_hier_block(&var_hier(&["a", "b"]))),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("alias cycle"), "{error}");
        assert!(error.0.contains("offset"), "{error}");

        // Truncated alias: the position table ends right after the zero
        // marker, with no follow handle varint. Built by hand from the
        // same documented layout (raw bits/chains/time, no compression).
        let mut payload = Vec::new();
        fst_put_u64(&mut payload, 0);
        fst_put_u64(&mut payload, 5);
        fst_put_u64(&mut payload, 1);
        fst_put_varint(&mut payload, 1);
        fst_put_varint(&mut payload, 1);
        fst_put_varint(&mut payload, 1);
        payload.push(b'0');
        fst_put_varint(&mut payload, 1);
        payload.push(b'Z');
        fst_put_varint(&mut payload, 0);
        payload.extend_from_slice(&fst_encode_wave(1, &[(1, FstTestWave::Scalar(b'1'))]));
        payload.push(0);
        fst_put_u64(&mut payload, 1);
        payload.extend_from_slice(&[0, 5]);
        fst_put_u64(&mut payload, 2);
        fst_put_u64(&mut payload, 2);
        fst_put_u64(&mut payload, 2);
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_block(5, &payload)],
            Some(fst_geom_block(&[1], false)),
            Some(fst_hier_block(&var_hier(&["a"]))),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("truncated"), "{error}");
        assert!(error.0.contains("offset"), "{error}");
    }

    #[test]
    fn fst_truncated_streams_error_with_offsets() {
        let bytes = fst_minimal();
        let cut = &bytes[..bytes.len() - 3];
        let error = read_fst(cut).unwrap_err();
        assert!(error.0.contains("truncated"), "{error}");
        assert!(error.0.contains("offset"), "{error}");
        let error = read_fst(&bytes[..5]).unwrap_err();
        assert!(error.0.contains("truncated"), "{error}");
        assert!(
            read_fst(b"").unwrap_err().0.contains("empty"),
            "empty input"
        );
    }

    #[test]
    fn fst_bad_magic_and_header_error() {
        let error = read_fst(b"this is not an fst file at all").unwrap_err();
        assert!(error.0.contains("bad FST header"), "{error}");
        assert!(error.0.contains("offset 0"), "{error}");
        // Corrupt the real-endianness test value in an otherwise valid file.
        let mut bytes = fst_minimal();
        bytes[25] ^= 0xff;
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("bad FST header"), "{error}");
        assert!(error.0.contains("endianness"), "{error}");
    }

    #[test]
    fn fst_unsupported_block_types_error_by_name() {
        // Unknown block type after a valid header.
        let mut bytes = fst_header_block(0, 0, 0, 0, 0, 0, -9);
        bytes.extend_from_slice(&fst_block(99, &[1, 2, 3]));
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("unsupported FST block type 99"), "{error}");
        // LZ4 hierarchy block type.
        let mut bytes = fst_header_block(0, 0, 0, 0, 0, 0, -9);
        bytes.extend_from_slice(&fst_block(6, &[1, 2, 3]));
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("unsupported FST block type 6"), "{error}");
        // String (21) and sparse-array (19) variable types no longer fail
        // here: 21 is skipped with metadata and 19 decodes as a vector
        // (see the dedicated tests below and the GTKWave fixtures).
    }

    #[test]
    fn fst_sparray_vars_decode_as_wider_vectors() {
        // Type 19 (`VCD_SPARRAY`) decodes with vector wire semantics: the
        // geometry length (8) sizes the bits/wave decode exactly like a
        // wider vector, the unit is `logic`, and the type tag is not
        // preserved. NOT sparse-array semantics (see `read_fst`).
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 19,
                dir: 0,
                name: "sparse".to_string(),
                len: 8,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "flag".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![8, 1],
            handles: vec![
                fst_handle(
                    "00000001",
                    vec![(1, FstTestWave::Ascii("00000010".to_string()))],
                ),
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))]),
            ],
            times: vec![0, 10],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 2, 2, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[8, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.sparse", &[0.0, 10.0], &[1.0, 2.0]);
        assert_fst_signal(&set, "top.flag", &[0.0, 10.0], &[0.0, 1.0]);
        assert_eq!(set.signals()["top.sparse"].unit, "logic");
        assert!(set.skipped().is_empty(), "{:?}", set.skipped());
    }

    #[test]
    fn fst_string_vars_are_skipped_with_metadata_in_hierarchy_order() {
        // Type 21 (`GEN_STRING`) allocates a placeholder handle: geometry
        // 0 is its dummy bits-array length, its (here scalar-encoded)
        // wave chain is ignored, and no signal is declared. Skipped
        // entries attach in hierarchy encounter order (`zeta` before
        // `alpha`, deliberately not name order), and the kept `flag`
        // between them decodes at the right offsets and times.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "zeta".to_string(),
                len: 0,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "flag".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "alpha".to_string(),
                len: 0,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![0, 1, 0],
            handles: vec![
                fst_handle("", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle("", vec![(1, FstTestWave::Scalar(b'0'))]),
            ],
            times: vec![0, 10],
            compress_bits: false,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: false,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 3, 3, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[0, 1, 0], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_eq!(set.signals().len(), 1, "{:?}", set.signals());
        assert_fst_signal(&set, "top.flag", &[0.0, 10.0], &[0.0, 1.0]);
        assert_eq!(
            set.skipped(),
            [
                SkippedSignal {
                    name: "top.zeta".to_string(),
                    var_type: 21,
                },
                SkippedSignal {
                    name: "top.alpha".to_string(),
                    var_type: 21,
                },
            ]
        );
    }

    #[test]
    fn fst_string_alias_declarations_error_by_name() {
        // Alias-to-skipped: a kept variable structurally aliasing a
        // skipped string handle is a malformed hierarchy.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "label".to_string(),
                len: 0,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "kept".to_string(),
                len: 1,
                alias: 1,
            },
            FstTestHier::Upscope,
        ];
        let bytes = fst_assemble(
            fst_header_block(0, 0, 1, 2, 1, 0, -9),
            &[],
            None,
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(
            error
                .0
                .contains("alias to skipped GEN_STRING (type 21) handle 0 ('top.label')"),
            "{error}"
        );
        assert!(error.0.contains("top.kept"), "{error}");
        assert!(error.0.contains("offset"), "{error}");

        // Skipped-with-alias: a string variable carrying an alias target
        // is contradictory and refused the same way.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "label".to_string(),
                len: 0,
                alias: 1,
            },
            FstTestHier::Upscope,
        ];
        let bytes = fst_assemble(
            fst_header_block(0, 0, 1, 2, 1, 0, -9),
            &[],
            None,
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(
            error
                .0
                .contains("GEN_STRING (type 21) variable carries alias 1"),
            "{error}"
        );
        assert!(error.0.contains("top.label"), "{error}");
        assert!(error.0.contains("offset"), "{error}");
    }

    #[test]
    fn fst_dynamic_alias_to_skipped_string_errors_by_name() {
        // A kept signal whose wave chain dynamically aliases the skipped
        // string handle is refused at chain resolution, naming both.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "label".to_string(),
                len: 0,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "flag".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 10,
            bit_lens: vec![0, 1],
            handles: vec![
                fst_handle("", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'0'))]),
            ],
            times: vec![0, 10],
            compress_bits: false,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![(1, 0)],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 10, 1, 2, 2, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[0, 1], false)),
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(
            error
                .0
                .contains("target handle 0 ('top.label') is a skipped GEN_STRING (type 21)"),
            "{error}"
        );
        assert!(error.0.contains("top.flag"), "{error}");
        assert!(error.0.contains("offset"), "{error}");
    }

    #[test]
    fn fst_all_string_file_reads_empty_signals_with_skipped() {
        // `ResultSet` validation accepts an empty signal map, so an
        // all-string file reads to empty signals plus non-empty skipped
        // metadata. The writers still refuse to emit an empty signal set.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 21,
                dir: 0,
                name: "label".to_string(),
                len: 0,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let bytes = fst_assemble(
            fst_header_block(0, 0, 1, 1, 1, 0, -9),
            &[],
            Some(fst_geom_block(&[0], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert!(set.signals().is_empty(), "{:?}", set.signals());
        assert_eq!(
            set.skipped(),
            [SkippedSignal {
                name: "top.label".to_string(),
                var_type: 21,
            }]
        );
        let error = write_fst(&set).unwrap_err();
        assert!(error.0.contains("no signals"), "{error}");
    }

    #[test]
    fn fst_write_with_skipped_proceeds_over_kept_signals() {
        // Both writers (and the digitize bridge to `write_vcd`) proceed
        // over the kept signals of a set carrying skipped entries; the
        // skipped variable is not emitted in any form.
        let mut set = fst_write_set(vec![fst_write_signal("top.clk", &[0.0, 10.0], &[0.0, 1.0])]);
        set.set_skipped(vec![SkippedSignal {
            name: "top.label".to_string(),
            var_type: 21,
        }])
        .unwrap();
        let bytes = write_fst(&set).unwrap();
        let decoded = read_fst(&bytes).unwrap();
        assert_fst_signal(&decoded, "top.clk", &[0.0, 10.0], &[0.0, 1.0]);
        assert!(decoded.skipped().is_empty(), "{:?}", decoded.skipped());
        let trace = float_signals_to_vcd_trace(&set, None);
        assert_eq!(trace.signals.len(), 1);
        assert_eq!(trace.signals[0].name, "top.clk");
        let text = write_vcd(&trace);
        assert!(text.contains("clk"), "{text}");
        assert!(!text.contains("label"), "{text}");
    }

    #[test]
    fn fst_real_vars_snapshot_binary_and_ascii_waves() {
        // Types 3 (VCD_REAL) and 29 (SV_SHORTREAL, emitted as a double):
        // snapshot is 8 native f64 bytes, waves are `(delta << 1) | 1` +
        // 8 bytes, or `(delta << 1)` + 64 ASCII bits. Geometry is 0.
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 3,
                dir: 0,
                name: "volts".to_string(),
                len: 8,
                alias: 0,
            },
            FstTestHier::Var {
                typ: 29,
                dir: 0,
                name: "phase".to_string(),
                len: 8,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 20,
            bit_lens: vec![1, 64, 64],
            handles: vec![
                fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))]),
                fst_handle_bytes(
                    (-1.5f64).to_be_bytes().to_vec(),
                    vec![
                        (1, FstTestWave::Real(0.25)),
                        (2, FstTestWave::RealAscii(f64::INFINITY.to_bits())),
                    ],
                ),
                fst_handle_bytes(
                    0.5f64.to_be_bytes().to_vec(),
                    vec![(2, FstTestWave::Real(f64::NAN))],
                ),
            ],
            times: vec![0, 10, 20],
            // Stored raw: this 17-byte snapshot zlib-compresses to exactly
            // 17 bytes, which the reader's raw-path heuristic would take
            // for uncompressed data.
            compress_bits: false,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 20, 1, 3, 3, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1, 0, 0], false)),
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.clk", &[0.0, 10.0, 20.0], &[0.0, 1.0, 1.0]);
        assert_fst_signal(
            &set,
            "top.volts",
            &[0.0, 10.0, 20.0],
            &[-1.5, 0.25, f64::INFINITY],
        );
        assert_fst_signal(&set, "top.phase", &[0.0, 10.0, 20.0], &[0.5, 0.5, f64::NAN]);
        // Non-NaN reals are bit-exact, including the ASCII-wave infinity.
        let volts = &set.signals()["top.volts"];
        for (actual, expected) in volts.values.iter().zip([-1.5, 0.25, f64::INFINITY]) {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
        assert!(set.signals()["top.phase"].values[2].is_nan());
    }

    #[test]
    fn fst_real_var_types_and_little_endian_native_order() {
        // Types 4 (VCD_REAL_PARAMETER) and 20 (VCD_REALTIME) are reals
        // too. With the header endianness test stored little-endian, the
        // snapshot/wave payloads are little-endian f64 bytes.
        for typ in [3u8, 4, 20, 29] {
            let hier = vec![
                FstTestHier::Scope(0, "top".to_string(), String::new()),
                FstTestHier::Var {
                    typ,
                    dir: 0,
                    name: "sig".to_string(),
                    len: 8,
                    alias: 0,
                },
                FstTestHier::Upscope,
            ];
            let vc = FstTestVc {
                beg: 0,
                end: 10,
                bit_lens: vec![64],
                handles: vec![fst_handle_bytes(
                    2.5f64.to_le_bytes().to_vec(),
                    vec![(1, FstTestWave::RealLe(-0.75))],
                )],
                times: vec![0, 10],
                compress_bits: false,
                compress_waves: false,
                compress_time: false,
                dyn_alias2: false,
                dyn_alias: false,
                alias_targets: vec![],
                raw_alias_handles: vec![],
                packtype: b'Z',
            };
            let mut bytes = fst_assemble(
                fst_header_block(0, 10, 1, 1, 1, 1, -9),
                &[fst_vc_block_bytes(&vc)],
                // One iteration also exercises the no-geometry path.
                (typ != 4).then(|| fst_geom_block(&[0], false)),
                Some(fst_hier_block(&hier)),
            );
            // Header data starts at file offset 9; the endianness test
            // value is data bytes 16..24, i.e. file bytes 25..33.
            bytes[25..33].copy_from_slice(&std::f64::consts::E.to_le_bytes());
            let set = read_fst(&bytes).unwrap();
            let signal = &set.signals()["top.sig"];
            assert_eq!(
                signal
                    .values
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>(),
                vec![2.5f64.to_bits(), (-0.75f64).to_bits()],
                "type {typ}"
            );
        }
    }

    #[test]
    fn fst_unsupported_pack_type_errors_by_name() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 5,
            bit_lens: vec![1],
            handles: vec![fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))])],
            times: vec![0, 5],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'F',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1], false)),
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("pack type 'F'"), "{error}");
        assert!(error.0.contains("top.clk"), "{error}");
    }

    #[test]
    fn fst_corrupt_zlib_hierarchy_errors_by_name() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let raw = fst_hier_raw(&hier);
        let mut compressed = fst_zlib(&raw);
        // Flip a byte in the deflate body so decompression must fail or
        // produce the wrong length.
        compressed[2] ^= 0xff;
        let mut payload = Vec::new();
        fst_put_u64(&mut payload, raw.len() as u64);
        payload.extend_from_slice(&compressed);
        let bytes = fst_assemble(
            fst_header_block(0, 0, 1, 1, 1, 0, -9),
            &[],
            None,
            Some(fst_block(4, &payload)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("hierarchy"), "{error}");
        assert!(error.0.contains("zlib"), "{error}");
        assert!(error.0.contains("offset"), "{error}");
    }

    #[test]
    fn fst_signal_and_sample_bounds_error() {
        // 257 declared signals.
        let mut hier = vec![FstTestHier::Scope(0, "top".to_string(), String::new())];
        for index in 0..=VCD_MAX_SIGNALS {
            hier.push(FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: format!("n{index}"),
                len: 1,
                alias: 0,
            });
        }
        hier.push(FstTestHier::Upscope);
        let bytes = fst_assemble(
            fst_header_block(0, 0, 1, 257, 257, 0, -9),
            &[],
            None,
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("more than 256 signals"), "{error}");

        // 256 signals over 3907 time points is more than one million samples.
        let mut hier = vec![FstTestHier::Scope(0, "top".to_string(), String::new())];
        for index in 0..VCD_MAX_SIGNALS {
            hier.push(FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: format!("n{index}"),
                len: 1,
                alias: 0,
            });
        }
        hier.push(FstTestHier::Upscope);
        let mut handles: Vec<FstTestHandle> = (0..VCD_MAX_SIGNALS)
            .map(|_| fst_handle("0", vec![]))
            .collect();
        handles[0].waves = (0..3907)
            .map(|index| (index, FstTestWave::Scalar(b'1')))
            .collect();
        let vc = FstTestVc {
            beg: 0,
            end: 3906,
            bit_lens: vec![1; VCD_MAX_SIGNALS],
            handles,
            times: (0..3907).collect(),
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 3906, 1, 256, 256, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            Some(fst_geom_block(&[1; VCD_MAX_SIGNALS], true)),
            Some(fst_hier_block(&hier)),
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("sample limit"), "{error}");
    }

    #[test]
    fn fst_hierarchy_lengths_used_when_geometry_absent() {
        let hier = vec![
            FstTestHier::Scope(0, "top".to_string(), String::new()),
            FstTestHier::Var {
                typ: 16,
                dir: 0,
                name: "clk".to_string(),
                len: 1,
                alias: 0,
            },
            FstTestHier::Upscope,
        ];
        let vc = FstTestVc {
            beg: 0,
            end: 5,
            bit_lens: vec![1],
            handles: vec![fst_handle("0", vec![(1, FstTestWave::Scalar(b'1'))])],
            times: vec![0, 5],
            compress_bits: true,
            compress_waves: true,
            compress_time: true,
            dyn_alias2: true,
            dyn_alias: false,
            alias_targets: vec![],
            raw_alias_handles: vec![],
            packtype: b'Z',
        };
        let bytes = fst_assemble(
            fst_header_block(0, 5, 1, 1, 1, 1, -9),
            &[fst_vc_block_bytes(&vc)],
            None,
            Some(fst_hier_block(&hier)),
        );
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.clk", &[0.0, 5.0], &[0.0, 1.0]);
    }

    #[test]
    fn fst_missing_hierarchy_and_empty_signal_set() {
        let bytes = fst_assemble(
            fst_header_block(0, 0, 0, 0, 0, 0, -9),
            &[],
            Some(fst_geom_block(&[], false)),
            None,
        );
        let error = read_fst(&bytes).unwrap_err();
        assert!(error.0.contains("hierarchy"), "{error}");

        let bytes = fst_assemble(
            fst_header_block(0, 0, 0, 0, 0, 0, -9),
            &[],
            Some(fst_geom_block(&[], false)),
            Some(fst_hier_block(&[])),
        );
        let set = read_fst(&bytes).unwrap();
        assert!(set.signals().is_empty());
        assert_eq!(set.manifest().run_id, "fst-import");
    }

    // --- FST writer tests ---------------------------------------------------
    //
    // Round trips below are against this crate's reader; external-interop
    // evidence (real `fst2vcd` accepting the gzip-hierarchy output) is the
    // named-skip test at the end of this module.

    fn fst_write_manifest() -> RunManifest {
        RunManifest {
            run_id: "fst-write".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 1,
            analysis: "digital".to_string(),
            input_hash: "fst-write".to_string(),
            solver: "test".to_string(),
            solver_version: "0.1.0".to_string(),
        }
    }

    fn fst_write_signal(name: &str, axis: &[f64], values: &[f64]) -> Signal {
        Signal {
            name: name.to_string(),
            unit: "logic".to_string(),
            axis: axis.to_vec(),
            values: values.to_vec(),
        }
    }

    fn fst_write_set(signals: Vec<Signal>) -> ResultSet {
        ResultSet::new(fst_write_manifest(), signals).expect("write_fst fixture")
    }

    fn assert_fst_write_round_trip(set: &ResultSet) {
        let bytes = write_fst(set).unwrap();
        assert_eq!(
            bytes,
            write_fst(set).unwrap(),
            "write_fst must be deterministic"
        );
        let decoded = read_fst(&bytes).unwrap();
        assert_eq!(
            decoded.signals().keys().collect::<Vec<_>>(),
            set.signals().keys().collect::<Vec<_>>(),
            "signal names"
        );
        for (name, expected) in set.signals() {
            let actual = &decoded.signals()[name];
            assert_eq!(actual.axis, expected.axis, "axis of {name}");
            assert_eq!(
                actual.values.len(),
                expected.values.len(),
                "value count of {name}"
            );
            for (index, (actual_value, expected_value)) in
                actual.values.iter().zip(&expected.values).enumerate()
            {
                if expected_value.is_nan() {
                    // NaN inputs (the `x`/`z` unknown) come back as NaN; the
                    // reader produces its canonical NaN, so compare by kind.
                    assert!(
                        actual_value.is_nan(),
                        "{name} at index {index}: expected NaN, got {actual_value}"
                    );
                } else {
                    assert_eq!(
                        actual_value.to_bits(),
                        expected_value.to_bits(),
                        "{name} at index {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn fst_write_round_trip_single_scalar_from_nonzero_start() {
        let set = fst_write_set(vec![fst_write_signal(
            "clk",
            &[10.0, 20.0, 30.0],
            &[1.0, 0.0, f64::NAN],
        )]);
        assert_fst_write_round_trip(&set);
        // The decoded unit is the reader's `logic`, like every FST import.
        let decoded = read_fst(&write_fst(&set).unwrap()).unwrap();
        assert_eq!(decoded.signals()["clk"].unit, "logic");
    }

    #[test]
    fn fst_write_round_trip_multi_scope_hierarchy() {
        let axis = [0.0, 5.0, 10.0, 15.0];
        let set = fst_write_set(vec![
            fst_write_signal("a.b.clk", &axis, &[0.0, 1.0, 0.0, 1.0]),
            fst_write_signal("a.b.q", &axis, &[1.0, 1.0, f64::NAN, 0.0]),
            fst_write_signal("top.x", &axis, &[f64::NAN, 0.0, 0.0, 1.0]),
        ]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_nan_positions() {
        // NaN is the only unknown a float signal can carry; it is written as
        // `x` in the bits snapshot and as the extended scalar code in waves,
        // and the reader maps both back to NaN (`x` and `z` alike).
        let set = fst_write_set(vec![fst_write_signal(
            "top.q",
            &[0.0, 5.0, 10.0, 15.0, 20.0],
            &[f64::NAN, 0.0, f64::NAN, 1.0, f64::NAN],
        )]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_constant_signals_keep_every_axis_time() {
        // No signal ever changes, so no axis time after the first carries a
        // changed-signal wave; the writer's handle-0 placeholder waves are
        // what keep those timestamps in the reader's union axis.
        let axis = [0.0, 5.0, 10.0, 20.0];
        let set = fst_write_set(vec![
            fst_write_signal("top.const", &axis, &[1.0, 1.0, 1.0, 1.0]),
            fst_write_signal("top.other", &axis, &[0.0, 0.0, 0.0, 0.0]),
        ]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_single_time_point_and_constant_with_changes_elsewhere() {
        let single = fst_write_set(vec![fst_write_signal("top.only", &[7.0], &[f64::NAN])]);
        assert_fst_write_round_trip(&single);

        let axis = [0.0, 5.0, 10.0];
        let mixed = fst_write_set(vec![
            fst_write_signal("top.const", &axis, &[1.0, 1.0, 1.0]),
            fst_write_signal("top.clk", &axis, &[0.0, 1.0, 0.0]),
        ]);
        assert_fst_write_round_trip(&mixed);
    }

    #[test]
    fn fst_write_scalar_only_output_golden() {
        // Golden for the current writer (521 bytes, FNV-1a 09c550da0db86a4f).
        // The previous golden
        // (506 bytes, FNV-1a 6173e138dd19d806) captured the zlib-hierarchy
        // scalar-only writer; the bytes changed intentionally when the
        // hierarchy became gzip (libfst `gzread` framing), every handle
        // gained its index-0 wave, and the traversal-memory field became
        // the exact uncompressed chain total. This pins determinism, not
        // mere round-tripping.
        let axis = [0.0, 5.0, 10.0, 15.0];
        let set = fst_write_set(vec![
            fst_write_signal("a.b.clk", &axis, &[0.0, 1.0, 0.0, 1.0]),
            fst_write_signal("a.b.q", &axis, &[1.0, 1.0, f64::NAN, 0.0]),
            fst_write_signal("top.x", &axis, &[f64::NAN, 0.0, 0.0, 1.0]),
        ]);
        let bytes = write_fst(&set).unwrap();
        assert_eq!(bytes.len(), 521, "scalar golden length");
        assert_eq!(
            format!("{:016x}", fnv1a_bytes(&bytes)),
            "09c550da0db86a4f",
            "scalar golden bytes changed"
        );
    }

    #[test]
    fn fst_write_classification_and_width_inference() {
        // Scalar exactly when every finite value is at most 1, including
        // all-zero and all-NaN signals (width 1, the scalar encoding).
        for values in [
            vec![0.0, 1.0, f64::NAN],
            vec![0.0, 0.0, 0.0],
            vec![f64::NAN, f64::NAN],
            vec![-0.0, 1.0],
        ] {
            let axis = vec![0.0; values.len()];
            let signal = fst_write_signal("top.sig", &axis, &values);
            let (kind, _) = fst_classify_write_signal(&signal);
            assert_eq!(kind, FstWriteKind::Scalar, "{values:?}");
            assert_eq!(kind.width(), 1, "{values:?}");
            assert_eq!(kind.geometry_length(), 1, "{values:?}");
            assert_eq!(kind.hierarchy_length(), 1, "{values:?}");
        }
        // Vector when some finite value exceeds 1; width is the bit count
        // of the maximum finite value.
        for (values, width) in [
            (vec![0.0, 2.0], 2usize),
            (vec![3.0], 2),
            (vec![0.0, 15.0, f64::NAN], 4),
            (vec![256.0], 9),
            (vec![9_007_199_254_740_992.0], 54),
        ] {
            let axis = vec![0.0; values.len()];
            let signal = fst_write_signal("top.sig", &axis, &values);
            let (kind, _) = fst_classify_write_signal(&signal);
            assert_eq!(kind, FstWriteKind::Vector { width }, "{values:?}");
        }
        // `-0.0` classifies as the integer 0, NaN as the unknown.
        let signal = fst_write_signal("top.sig", &[0.0, 0.0, 0.0], &[-0.0, f64::NAN, 2.0]);
        let (_, values) = fst_classify_write_signal(&signal);
        assert_eq!(values, FstWriteValues::Logic(vec![Some(0), None, Some(2)]));
        // Real when any value is negative, fractional, infinite, or above
        // 2^53 — including a fractional value mixed with a vector-range
        // integer. Geometry is 0, hierarchy length is the byte count 8.
        for values in [
            vec![0.5],
            vec![-1.0],
            vec![0.0, -0.25],
            vec![f64::INFINITY],
            vec![f64::NEG_INFINITY, 0.5],
            vec![18_014_398_509_481_984.0],
            vec![2.0, 0.5],
            vec![f64::NAN, -1.5],
        ] {
            let axis = vec![0.0; values.len()];
            let signal = fst_write_signal("top.sig", &axis, &values);
            let (kind, classified) = fst_classify_write_signal(&signal);
            assert_eq!(kind, FstWriteKind::Real, "{values:?}");
            assert_eq!(kind.geometry_length(), 0, "{values:?}");
            assert_eq!(kind.hierarchy_length(), 8, "{values:?}");
            // Bit-exact (NaN payloads included), not PartialEq on f64.
            match &classified {
                FstWriteValues::Real(classified_values) => assert_eq!(
                    classified_values
                        .iter()
                        .map(|value| value.to_bits())
                        .collect::<Vec<_>>(),
                    values
                        .iter()
                        .map(|value| value.to_bits())
                        .collect::<Vec<_>>(),
                    "{values:?}"
                ),
                other => panic!("expected Real values, got {other:?}"),
            }
        }
    }

    #[test]
    fn fst_write_round_trip_single_vector_with_nan() {
        // The initial value 10 also exercises the vector bits snapshot.
        let set = fst_write_set(vec![fst_write_signal(
            "top.bus",
            &[0.0, 10.0, 20.0, 30.0, 40.0],
            &[10.0, 0.0, f64::NAN, 15.0, 5.0],
        )]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_constant_vector_keeps_every_axis_time() {
        // No change ever reaches a wave except handle 0's redundant
        // vector waves at the no-change times.
        let set = fst_write_set(vec![fst_write_signal(
            "top.const_bus",
            &[3.0, 7.0, 11.0],
            &[7.0, 7.0, 7.0],
        )]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_mixed_scalar_and_vector_multi_scope() {
        let axis = [0.0, 5.0, 10.0, 15.0, 20.0];
        let set = fst_write_set(vec![
            fst_write_signal("top.clk", &axis, &[0.0, 1.0, 0.0, 1.0, 0.0]),
            fst_write_signal("top.u1.bus", &axis, &[0.0, 10.0, f64::NAN, 15.0, 5.0]),
            fst_write_signal("a.counter", &axis, &[256.0, 0.0, 1.0, 255.0, f64::NAN]),
            fst_write_signal("a.zero", &axis, &[0.0, 0.0, 0.0, 0.0, 0.0]),
        ]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_vector_boundary_and_single_point() {
        let wide = fst_write_set(vec![fst_write_signal(
            "top.wide",
            &[0.0, 1.0],
            &[9_007_199_254_740_992.0, 0.0],
        )]);
        assert_fst_write_round_trip(&wide);

        let single = fst_write_set(vec![fst_write_signal("top.only", &[7.0], &[3.0])]);
        assert_fst_write_round_trip(&single);
    }

    #[test]
    fn fst_write_rejects_more_than_256_signals() {
        let signals: Vec<Signal> = (0..=VCD_MAX_SIGNALS)
            .map(|index| fst_write_signal(&format!("n{index}"), &[0.0], &[0.0]))
            .collect();
        let set = fst_write_set(signals);
        let error = write_fst(&set).unwrap_err();
        assert!(
            error.0.contains(&VCD_MAX_SIGNALS.to_string()) && error.0.contains("257"),
            "{error}"
        );
    }

    #[test]
    fn fst_write_rejects_bad_dotted_names() {
        for name in [".clk", "clk.", "a..b", ".", "a...b"] {
            let set = fst_write_set(vec![fst_write_signal(name, &[0.0], &[0.0])]);
            let error = write_fst(&set).unwrap_err();
            assert!(
                error.0.contains(&format!("'{name}'")) && error.0.contains("empty"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn fst_write_rejects_differing_axes_and_bad_times() {
        let differing = fst_write_set(vec![
            fst_write_signal("a.sig", &[0.0, 1.0, 2.0], &[0.0, 0.0, 0.0]),
            fst_write_signal("b.sig", &[0.0, 1.0, 3.0], &[0.0, 0.0, 0.0]),
        ]);
        let error = write_fst(&differing).unwrap_err();
        assert!(
            error.0.contains("b.sig") && error.0.contains("differs"),
            "{error}"
        );

        let fractional = fst_write_set(vec![fst_write_signal(
            "top.clk",
            &[0.0, 0.5, 1.0],
            &[0.0, 1.0, 0.0],
        )]);
        let error = write_fst(&fractional).unwrap_err();
        assert!(
            error.0.contains("top.clk") && error.0.contains("fractional"),
            "{error}"
        );

        let negative = fst_write_set(vec![fst_write_signal("top.clk", &[-1.0, 0.0], &[0.0, 1.0])]);
        let error = write_fst(&negative).unwrap_err();
        assert!(
            error.0.contains("top.clk") && error.0.contains("negative"),
            "{error}"
        );

        for axis in [&[0.0, f64::INFINITY][..], &[0.0, f64::NAN][..]] {
            let nonfinite = fst_write_set(vec![fst_write_signal("top.clk", axis, &[0.0, 1.0])]);
            let error = write_fst(&nonfinite).unwrap_err();
            assert!(
                error.0.contains("top.clk") && error.0.contains("finite"),
                "{error}"
            );
        }

        let repeated = fst_write_set(vec![fst_write_signal(
            "top.clk",
            &[0.0, 5.0, 5.0, 10.0],
            &[0.0, 1.0, 0.0, 1.0],
        )]);
        let error = write_fst(&repeated).unwrap_err();
        assert!(
            error.0.contains("top.clk") && error.0.contains("strictly increasing"),
            "{error}"
        );
    }

    #[test]
    fn fst_write_round_trip_analog_values_as_reals() {
        // Values the scalar/vector writer rejected are now real signals:
        // fractional, negative, above-2^53, and infinite f64 bit patterns
        // all round-trip bitwise (infinities included, since real payloads
        // are raw f64 bytes).
        for value in [
            0.5,
            1.5,
            -1.0,
            -0.25,
            18_014_398_509_481_984.0,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5.0e-324,
            f64::MAX,
        ] {
            let set = fst_write_set(vec![fst_write_signal(
                "top.analog",
                &[0.0, 1.0],
                &[0.0, value],
            )]);
            assert_fst_write_round_trip(&set);
        }
        let vector = fst_write_set(vec![fst_write_signal("top.ok", &[0.0, 1.0], &[0.0, 2.0])]);
        assert_fst_write_round_trip(&vector);
    }

    #[test]
    fn fst_write_round_trip_mixed_scalar_vector_and_real() {
        let axis = [0.0, 5.0, 10.0, 15.0, 20.0, 25.0];
        let set = fst_write_set(vec![
            fst_write_signal("top.clk", &axis, &[0.0, 1.0, 0.0, 1.0, f64::NAN, 0.0]),
            fst_write_signal("top.bus", &axis, &[0.0, 10.0, f64::NAN, 15.0, 5.0, 0.0]),
            fst_write_signal(
                "top.volts",
                &axis,
                &[-1.5, 0.25, f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -0.0],
            ),
            fst_write_signal(
                "a.big",
                &axis,
                &[18_014_398_509_481_984.0, 1.0e308, 5.0e-324, -2.5, 0.0, 3.75],
            ),
        ]);
        assert_fst_write_round_trip(&set);
    }

    #[test]
    fn fst_write_round_trip_constant_real_keeps_every_axis_time() {
        // A constant real as handle 0: its redundant placeholder waves at
        // no-change times carry the 8-byte real payload and keep every
        // axis timestamp in the reader's union axis.
        let set = fst_write_set(vec![
            fst_write_signal("a.volts", &[0.0, 5.0, 10.0], &[-2.5, -2.5, -2.5]),
            fst_write_signal("top.clk", &[0.0, 5.0, 10.0], &[1.0, 1.0, 1.0]),
        ]);
        assert_fst_write_round_trip(&set);

        let single = fst_write_set(vec![fst_write_signal("top.only", &[7.0], &[f64::INFINITY])]);
        assert_fst_write_round_trip(&single);
    }

    #[test]
    fn fst_write_rejects_empty_axis_and_empty_set() {
        let empty_axis = fst_write_set(vec![fst_write_signal("top.empty", &[], &[])]);
        let error = write_fst(&empty_axis).unwrap_err();
        assert!(
            error.0.contains("top.empty") && error.0.contains("empty axis"),
            "{error}"
        );

        let empty_set = ResultSet::new(fst_write_manifest(), Vec::<Signal>::new()).unwrap();
        let error = write_fst(&empty_set).unwrap_err();
        assert!(error.0.contains("no signals"), "{error}");
    }

    fn float_results() -> ResultSet {
        use crate::RunManifest;
        let manifest = RunManifest {
            run_id: "export-1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 1,
            analysis: "transient".to_string(),
            input_hash: "export".to_string(),
            solver: "test".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        // A sine-like sweep (midpoint 0) and a square wave (midpoint 0.5).
        ResultSet::new(
            manifest,
            [
                Signal {
                    name: "v(in)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0, 40.0],
                    values: vec![-1.0, -0.25, 0.25, 1.0, f64::NAN],
                },
                Signal {
                    name: "clk".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0],
                    values: vec![0.0, 0.0, 1.0, 1.0],
                },
            ],
        )
        .expect("float fixture")
    }

    #[test]
    fn float_conversion_uses_per_signal_midpoints_and_nan_is_x() {
        let results = float_results();
        let trace = float_signals_to_vcd_trace(&results, None);
        // Sorted-name order: clk before v(in).
        assert_eq!(trace.signals.len(), 2);
        assert_eq!(trace.signals[0].name, "clk");
        assert_eq!(
            trace.signals[0].changes,
            [
                (0.0, VcdScalar::Zero),
                (10.0, VcdScalar::Zero),
                (20.0, VcdScalar::One),
                (30.0, VcdScalar::One),
            ]
        );
        assert_eq!(
            trace.signals[1].changes,
            [
                (0.0, VcdScalar::Zero),
                (10.0, VcdScalar::Zero),
                (20.0, VcdScalar::One),
                (30.0, VcdScalar::One),
                (40.0, VcdScalar::X),
            ]
        );
        assert_eq!(float_signal_threshold(&results.signals()["clk"], None), 0.5);
        assert_eq!(
            float_signal_threshold(&results.signals()["v(in)"], None),
            0.0
        );
        assert_eq!(
            float_signal_threshold(&results.signals()["clk"], Some(0.75)),
            0.75
        );

        // Round trip: re-imported nets sit under the writer's `top` scope and
        // hold the digitized values at the original axis times.
        let imported = read_vcd(&write_vcd(&trace)).unwrap();
        assert_eq!(value_at(&imported, "top.clk", 0.0), 0.0);
        assert_eq!(value_at(&imported, "top.clk", 10.0), 0.0);
        assert_eq!(value_at(&imported, "top.clk", 20.0), 1.0);
        assert_eq!(value_at(&imported, "top.v(in)", 10.0), 0.0);
        assert_eq!(value_at(&imported, "top.v(in)", 20.0), 1.0);
        assert!(value_at(&imported, "top.v(in)", 40.0).is_nan());
    }

    #[test]
    fn float_conversion_threshold_override_changes_the_output() {
        let results = float_results();
        let trace = float_signals_to_vcd_trace(&results, Some(0.75));
        assert_eq!(
            trace.signals[1].changes[2],
            (20.0, VcdScalar::Zero),
            "0.25 is below the 0.75 override"
        );
        let imported = read_vcd(&write_vcd(&trace)).unwrap();
        assert_eq!(value_at(&imported, "top.v(in)", 20.0), 0.0);
        assert_eq!(value_at(&imported, "top.v(in)", 30.0), 1.0);
        assert_eq!(value_at(&imported, "top.clk", 20.0), 1.0);

        // A zero threshold digitizes the square wave's low level high.
        let trace = float_signals_to_vcd_trace(&results, Some(0.0));
        assert_eq!(trace.signals[0].changes[0], (0.0, VcdScalar::One));
    }

    #[test]
    fn float_conversion_handles_empty_and_nonfinite_signals() {
        use crate::RunManifest;
        let manifest = RunManifest {
            run_id: "export-2".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 1,
            analysis: "transient".to_string(),
            input_hash: "export".to_string(),
            solver: "test".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        let empty = ResultSet::new(manifest.clone(), []).unwrap();
        assert!(float_signals_to_vcd_trace(&empty, None).signals.is_empty());

        let weird = ResultSet::new(
            manifest,
            [Signal {
                name: "w".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0, 3.0],
                values: vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 2.0],
            }],
        )
        .unwrap();
        // Only 2.0 is finite, so the midpoint is 2.0 itself.
        assert_eq!(float_signal_threshold(&weird.signals()["w"], None), 2.0);
        let trace = float_signals_to_vcd_trace(&weird, None);
        assert_eq!(
            trace.signals[0].changes,
            [
                (0.0, VcdScalar::X),
                (1.0, VcdScalar::One),
                (2.0, VcdScalar::Zero),
                (3.0, VcdScalar::One),
            ]
        );
    }

    #[test]
    fn identifiers_are_unique_and_printable() {
        let codes: BTreeSet<String> = (0..1000).map(identifier).collect();
        assert_eq!(codes.len(), 1000);
        assert!(codes.iter().all(|code| {
            code.chars()
                .all(|character| ('!'..='~').contains(&character))
        }));
    }

    // --- Real GTKWave-generated FST fixtures ------------------------------
    //
    // `supported.fst` / `string.fst` / `sparray.fst` under
    // `tests/fixtures/fst/` are verbatim `vcd2fst -Z` output (see
    // `generate.sh` / `PROVENANCE.md` there for the tool commit, commands,
    // and a python type-code census of the generated files). libfst writes
    // the hierarchy stream with `gzwrite` (gzip) in non-fourpack mode; the
    // reader accepts that gzip form (magic `1f 8b`) and the legacy zlib
    // form used by the synthetic fixtures above, so the real files decode
    // past the hierarchy block to the exact values (supported, sparray as
    // a wider vector) or, for string, to the kept signal plus the skipped
    // metadata recorded in PROVENANCE.md and confirmed through GTKWave's
    // own `fst2vcd` on the committed bytes.

    fn gtkwave_fixture(name: &str) -> Vec<u8> {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("fst")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"))
    }

    #[test]
    fn fst_gtkwave_supported_fixture_reads_exact_values() {
        let bytes = gtkwave_fixture("supported.fst");
        let set = read_fst(&bytes).unwrap();
        let axis = [0.0, 5.0, 10.0, 15.0, 20.0];
        assert_fst_signal(&set, "top.clk", &axis, &[0.0, 1.0, 0.0, f64::NAN, f64::NAN]);
        assert_fst_signal(&set, "top.bus", &axis, &[0.0, 10.0, 15.0, 1.0, f64::NAN]);
        assert_fst_signal(&set, "top.voltage", &axis, &[0.0, 1.5, -2.25, 3.0, 0.5]);
        assert!(set.skipped().is_empty(), "{:?}", set.skipped());
    }

    #[test]
    fn fst_gtkwave_string_fixture_skips_label_and_reads_flag_exact() {
        // Real `vcd2fst` output: `top.label` is type 21 (`GEN_STRING`)
        // with geometry length 0, `top.flag` is a 1-bit wire. The label is
        // skipped with persisted metadata and the flag reads exactly.
        let bytes = gtkwave_fixture("string.fst");
        let set = read_fst(&bytes).unwrap();
        assert_eq!(set.signals().len(), 1, "{:?}", set.signals());
        assert!(!set.signals().contains_key("top.label"));
        assert_fst_signal(&set, "top.flag", &[0.0, 10.0], &[0.0, 1.0]);
        assert_eq!(
            set.skipped(),
            [SkippedSignal {
                name: "top.label".to_string(),
                var_type: 21,
            }]
        );
    }

    #[test]
    fn fst_gtkwave_sparray_fixture_reads_exact_values() {
        // Real `vcd2fst` output for `$var sparray 8 A sparse`: hierarchy
        // type 19 (`0x13`), length 8, geometry [8, 1], plain vector-style
        // changes `b00000001`/`b00000010`. Decodes with vector wire
        // semantics matching GTKWave `fst2vcd`; type tag not preserved
        // (unit is `logic`) -- NOT sparse-array semantics.
        let bytes = gtkwave_fixture("sparray.fst");
        let set = read_fst(&bytes).unwrap();
        assert_fst_signal(&set, "top.sparse", &[0.0, 10.0], &[1.0, 2.0]);
        assert_fst_signal(&set, "top.flag", &[0.0, 10.0], &[0.0, 1.0]);
        assert_eq!(set.signals()["top.sparse"].unit, "logic");
        assert!(set.skipped().is_empty(), "{:?}", set.skipped());
    }

    fn fst2vcd_binary() -> Option<std::path::PathBuf> {
        if let Some(path) = std::env::var_os("ICSTUDIO_FST2VCD") {
            return Some(std::path::PathBuf::from(path));
        }
        let paths = std::env::var_os("PATH")?;
        std::env::split_paths(&paths)
            .map(|directory| directory.join("fst2vcd"))
            .find(|candidate| candidate.is_file())
    }

    #[test]
    fn fst_write_output_accepted_by_real_fst2vcd() {
        // External-interop check against a real GTKWave `fst2vcd` binary:
        // named skip when none is available (CI has none) — set
        // ICSTUDIO_FST2VCD or put a GTKWave build's helpers directory on
        // PATH to run it. With the binary present, `write_fst` output must
        // be accepted: the hierarchy is now the gzip stream libfst reads via
        // `gzread` (it was zlib, which made this three-signal
        // scalar/vector/real set abort in libfst's TALOS-2023-1791
        // time-index check and single-signal sets emit no `$var` lines; see
        // PROVENANCE.md). The assertions below require exit 0 with `$var`
        // lines for all three signals and every input value reproduced in
        // the VCD output, initial values in `$dumpvars` included.
        let Some(binary) = fst2vcd_binary() else {
            eprintln!(
                "skip: fst2vcd not found (set ICSTUDIO_FST2VCD or extend PATH); \
                 write_fst external-interop check not run"
            );
            return;
        };
        let axis = [0.0, 10.0, 20.0];
        let set = fst_write_set(vec![
            fst_write_signal("top.clk", &axis, &[0.0, 1.0, 0.0]),
            fst_write_signal("top.bus", &axis, &[0.0, 10.0, 15.0]),
            fst_write_signal("top.voltage", &axis, &[0.0, 1.5, -2.25]),
        ]);
        let bytes = write_fst(&set).unwrap();
        // Our own reader reads the gzip hierarchy back to the exact inputs.
        assert_fst_write_round_trip(&set);
        let path = std::env::temp_dir().join(format!(
            "icstudio-fst2vcd-fixture-{}.fst",
            std::process::id()
        ));
        std::fs::write(&path, &bytes).unwrap();
        let output = std::process::Command::new(&binary)
            .arg(&path)
            .output()
            .unwrap_or_else(|error| panic!("run {}: {error}", binary.display()));
        let _ = std::fs::remove_file(&path);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        eprintln!(
            "fst2vcd on write_fst output: status={} stderr={stderr} stdout=\n{stdout}",
            output.status
        );
        assert!(
            output.status.success(),
            "fst2vcd rejected write_fst output: status={} stderr={stderr} stdout:\n{stdout}",
            output.status
        );
        for expected in [
            "$var wire 1 ",
            "$var wire 4 ",
            "$var real 64 ",
            " clk $end",
            " bus $end",
            " voltage $end",
            // t=0 initial values, in `$dumpvars`.
            "b0000 ",
            "r0 ",
            // t=10 and t=20 changes.
            "b1010 ",
            "b1111 ",
            "r1.5 ",
            "r-2.25 ",
            "#10\n",
            "#20\n",
        ] {
            assert!(
                stdout.contains(expected),
                "missing {expected:?} in:\n{stdout}"
            );
        }
        // Scalar clk values by identifier are order-dependent in the output;
        // require its `1`/`0` changes adjacent to a `$var`-assigned id is
        // brittle, so instead require the three timestamps' scalar lines
        // exist as standalone `0<id>`/`1<id>` lines via the clk id taken
        // from its $var line.
        let clk_id = stdout
            .lines()
            .find(|line| line.contains(" clk $end"))
            .and_then(|line| line.split_whitespace().nth(3))
            .expect("clk $var line has an identifier");
        for expected_line in [format!("1{clk_id}"), format!("0{clk_id}")] {
            assert!(
                stdout.lines().any(|line| line == expected_line),
                "missing clk change {expected_line:?} in:\n{stdout}"
            );
        }
    }
}
