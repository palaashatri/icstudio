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
//! FST is a separate compressed binary format: [`read_fst`] always returns an
//! explicit error asking for a VCD conversion.

use std::collections::{BTreeMap, BTreeSet};

use crate::{ResultError, ResultSet, RunManifest, Signal};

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
/// appear in sorted-name order (the result map order).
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

/// FNV-1a over the source text, used as the import's deterministic input hash.
fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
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

/// FST import placeholder.
///
/// FST (Fast Signal Trace) is a compressed binary waveform format, not a text
/// VCD, and is not supported yet. Convert the file to VCD (for example with
/// `fst2vcd`) and call [`read_vcd`].
pub fn read_fst(bytes: &[u8]) -> Result<ResultSet, ResultError> {
    let _ = bytes;
    Err(invalid(
        "FST is a compressed binary waveform format and is not supported yet; convert the file to VCD (for example with fst2vcd) and use read_vcd",
    ))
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

    #[test]
    fn fst_is_rejected_explicitly() {
        let error = read_fst(b"fst binary").unwrap_err();
        assert!(error.0.contains("FST"), "{error}");
        assert!(error.0.contains("compressed"), "{error}");
        assert!(error.0.contains("VCD"), "{error}");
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
}
