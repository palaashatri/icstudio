//! GUI session log (phase 1): one append-only JSONL record per
//! user-facing workbench action, stored at
//! `<project>/.icstudio/console.jsonl`.
//!
//! Format (one compact JSON object per line, in this exact member
//! order): `{"seq":N,"kind":...,"params":{...},"outcome":"ok"|"error","summary":...}`.
//! There are deliberately **no timestamps**: entries are ordered by
//! `seq` alone, so a log is byte-comparable for identical action
//! sequences. `params` is a bounded JSON object built by the caller
//! (`Workbench::record_console_action` callers) from field texts they
//! have already read; this store is the backstop -- a serialized
//! entry over [`MAX_CONSOLE_LOG_ENTRY_BYTES`] is refused with a named
//! error and nothing is appended (the GUI hook semantics keep the
//! underlying action succeeding; see `record_console_action`).
//!
//! The append/read discipline mirrors
//! `ExperimentStore::append_history` / `read_history` in
//! `icstudio-project` (the experiment run-history precedent):
//!
//! - `seq` allocation reads the existing log and takes
//!   `max(non-empty line count, the last non-empty line's seq when it
//!   parses) + 1` (1 for a missing or empty log). A pre-existing log
//!   without a trailing newline gets a separator newline first.
//! - A missing log reads as empty; blank lines are ignored; a log
//!   path that exists but cannot be read (for example it is a
//!   directory) is a named failure. Any other corrupt line (unparseable
//!   JSON, a non-object, a missing/invalid `seq`, a non-string
//!   `kind`/`summary`, a non-object `params`, or an `outcome` other
//!   than `"ok"`/`"error"`) fails the whole read naming the 1-based
//!   physical line.
//!
//! Honest bounds, documented like the history precedent:
//!
//! - **GUI-only writer (phase 1).** Only this workbench writes the
//!   log in this slice: CLI/MCP experiment runs keep recording in
//!   `.icstudio/experiments/history.jsonl`, and external MCP-host
//!   calls never reach a GUI process, so they are not visible here.
//! - **No locking.** The count/read and the append are not atomic;
//!   the surface is single-writer by convention (one GUI process),
//!   and two writers appending concurrently may read the same count
//!   and duplicate a `seq` (the lines themselves still land intact
//!   via one append-mode write each). Building locking for that case
//!   is deliberately out of scope -- exactly the history precedent's
//!   documented race bound.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use icstudio_platform::json::{JsonValue, escape, parse};

/// State directory under a project root (the `STATE_DIRECTORY`
/// literal `icstudio-project` uses, e.g. for
/// `.icstudio/experiments/history.jsonl`).
const STATE_DIRECTORY: &str = ".icstudio";
/// File name of the GUI session log inside the state directory.
pub const CONSOLE_LOG_FILE: &str = "console.jsonl";

/// Maximum bytes of one serialized session-log entry (the 64 KiB
/// precedent of `MAX_EXPERIMENT_SETUP_BYTES` in `icstudio-project`):
/// entries are built from short field texts and one-line summaries,
/// so 64 KiB is generous headroom, and anything over it is a named
/// [`ConsoleLogError::EntryTooLarge`] refusal, never a partial line.
pub const MAX_CONSOLE_LOG_ENTRY_BYTES: usize = 64 * 1024;

/// One session-log entry without its allocated `seq`: everything
/// [`ConsoleLogStore::append`] writes besides `seq`. `params` must be
/// a JSON object (the caller's bounded field-text object);
/// `outcome` is `"ok"` or `"error"`; `summary` is the one-line
/// outcome text (`Workbench::record_console_action` truncates it --
/// this store writes what it is given, bounded only by the entry
/// cap).
#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleLogRecord {
    pub kind: String,
    pub params: JsonValue,
    pub outcome: String,
    pub summary: String,
}

/// One stored session-log entry: a [`ConsoleLogRecord`] plus its
/// allocated `seq`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsoleLogEntry {
    pub seq: u64,
    pub kind: String,
    pub params: JsonValue,
    pub outcome: String,
    pub summary: String,
}

/// The replay `argv` recorded for `entry` (console phase 2), when it
/// is honestly replayable: `params.argv` must be a non-empty JSON
/// array of non-empty strings, and the entry itself must not be a
/// `replay` entry (a replay entry records the argv it ran in its
/// `params` for the record, but is never itself replayable -- that
/// guard is what prevents replay recursion), nor a `console.input`
/// or `console.startup` entry (console phase 3: a typed panel line
/// or a `--startup-commands` line already ran its argv through the
/// CLI dispatch when it was entered, and its recorded `argv` is the
/// audit record of that run, never a replay affordance -- there is
/// deliberately no argv-as-replayable distinction for them).
/// Anything else --
/// a missing member, a non-array, a non-string or empty element, an
/// empty array -- is malformed as far as replay is concerned and
/// yields `None`: the entry renders as a plain log line and never
/// as a Replay affordance, and a hand-edited log file cannot panic
/// the panel (validation happens here, at render-read time, on
/// every shape). The store's read validation is deliberately
/// unchanged (it validates the entry envelope, not `argv`): a
/// malformed `argv` is a non-replayable entry, not a corrupt log.
pub fn entry_argv(entry: &ConsoleLogEntry) -> Option<Vec<String>> {
    if entry.kind == "replay" || entry.kind == "console.input" || entry.kind == "console.startup" {
        return None;
    }
    let JsonValue::Array(items) = entry.params.get("argv")? else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let mut argv = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str()?;
        if text.is_empty() {
            return None;
        }
        argv.push(text.to_string());
    }
    Some(argv)
}

impl ConsoleLogEntry {
    /// The compact JSON line for this entry (no trailing newline):
    /// exactly `{"seq":N,"kind":...,"params":{...},"outcome":...,"summary":...}`
    /// with `params` re-serialized compactly in member order.
    pub fn to_json_line(&self) -> String {
        format!(
            "{{\"seq\":{},\"kind\":{},\"params\":{},\"outcome\":{},\"summary\":{}}}",
            self.seq,
            json_string(&self.kind),
            value_json(&self.params),
            json_string(&self.outcome),
            json_string(&self.summary),
        )
    }
}

/// Serializes `entries` as JSONL text (one compact line per entry,
/// each newline-terminated; empty for no entries). Callers serialize
/// fully before writing anything (the house serialize-before-write
/// export pattern), so a refused export touches no file.
pub fn serialize_entries(entries: &[ConsoleLogEntry]) -> String {
    let mut text = String::new();
    for entry in entries {
        text.push_str(&entry.to_json_line());
        text.push('\n');
    }
    text
}

/// Error appending or reading the session log, following the
/// neighbouring `ExperimentStoreError` conventions: io failures and
/// validation failures are kept distinct, with the Display wordings
/// naming the path (and, for a corrupt line, the 1-based physical
/// line number) exactly as the history errors do.
#[derive(Debug)]
pub enum ConsoleLogError {
    /// Creating the `.icstudio` directory failed.
    CreateDirectory { path: PathBuf, source: io::Error },
    /// Reading the session log failed for a non-missing reason.
    Read { path: PathBuf, source: io::Error },
    /// Opening the session log for appending failed.
    Open { path: PathBuf, source: io::Error },
    /// Writing (or flushing/syncing) the session log failed.
    Write { path: PathBuf, source: io::Error },
    /// One log line is corrupt; `line` is the 1-based physical line
    /// number in the log at `path`.
    InvalidLine {
        line: usize,
        path: PathBuf,
        reason: String,
    },
    /// The serialized entry exceeds [`MAX_CONSOLE_LOG_ENTRY_BYTES`];
    /// `size` is the byte count it would have had.
    EntryTooLarge { size: usize },
    /// The record handed to append is itself invalid (a non-object
    /// `params`, or an `outcome` other than `"ok"`/`"error"`): a
    /// caller bug surfaced by name, nothing appended.
    InvalidRecord(String),
}

impl std::fmt::Display for ConsoleLogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConsoleLogError::CreateDirectory { path, source } => write!(
                f,
                "cannot create console log directory '{}': {source}",
                path.display()
            ),
            ConsoleLogError::Read { path, source } => {
                write!(f, "cannot read console log '{}': {source}", path.display())
            }
            ConsoleLogError::Open { path, source } => write!(
                f,
                "cannot open console log '{}' for appending: {source}",
                path.display()
            ),
            ConsoleLogError::Write { path, source } => {
                write!(f, "cannot write console log '{}': {source}", path.display())
            }
            ConsoleLogError::InvalidLine { line, path, reason } => write!(
                f,
                "invalid console log line {line} in '{}': {reason}",
                path.display()
            ),
            ConsoleLogError::EntryTooLarge { size } => write!(
                f,
                "console log entry exceeds {MAX_CONSOLE_LOG_ENTRY_BYTES} bytes (got {size} bytes)"
            ),
            ConsoleLogError::InvalidRecord(reason) => {
                write!(f, "invalid console log entry: {reason}")
            }
        }
    }
}

impl std::error::Error for ConsoleLogError {}

/// The GUI session-log store under a project root.
pub struct ConsoleLogStore;

impl ConsoleLogStore {
    /// `.icstudio` state directory under `project`.
    pub fn directory(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY)
    }

    /// Path of the session log under `project`:
    /// `<project>/.icstudio/console.jsonl`.
    pub fn path(project: &Path) -> PathBuf {
        Self::directory(project).join(CONSOLE_LOG_FILE)
    }

    /// Appends exactly one entry for `record`, allocating its `seq`
    /// from the existing log (see the module docs for the exact
    /// allocation and its race bound), and returns the stored entry.
    ///
    /// The line is fully serialized first; a line over
    /// [`MAX_CONSOLE_LOG_ENTRY_BYTES`] is refused with
    /// [`ConsoleLogError::EntryTooLarge`] before the file is opened,
    /// so an over-cap entry appends nothing. The appended line is
    /// flushed and synced.
    pub fn append(
        project: &Path,
        record: &ConsoleLogRecord,
    ) -> Result<ConsoleLogEntry, ConsoleLogError> {
        if !matches!(record.params, JsonValue::Object(_)) {
            return Err(ConsoleLogError::InvalidRecord(
                "'params' must be a JSON object".to_string(),
            ));
        }
        if record.outcome != "ok" && record.outcome != "error" {
            return Err(ConsoleLogError::InvalidRecord(format!(
                "'outcome' must be \"ok\" or \"error\", found '{}'",
                record.outcome
            )));
        }
        let directory = Self::directory(project);
        std::fs::create_dir_all(&directory).map_err(|source| ConsoleLogError::CreateDirectory {
            path: directory.clone(),
            source,
        })?;
        let path = Self::path(project);
        let mut line_count: u64 = 0;
        let mut last_seq: u64 = 0;
        // A pre-existing log without a trailing newline (never
        // produced by this writer, but possible by hand) needs one
        // before the append, or the new entry would merge into the
        // last line.
        let mut needs_separator_newline = false;
        match std::fs::read_to_string(&path) {
            Ok(content) => {
                needs_separator_newline = !content.is_empty() && !content.ends_with('\n');
                let mut last_nonempty: Option<&str> = None;
                for line in content.lines() {
                    if !line.trim().is_empty() {
                        line_count += 1;
                        last_nonempty = Some(line);
                    }
                }
                if let Some(line) = last_nonempty
                    && let Ok(value) = parse(line.trim())
                    && let Some(seq) = entry_seq(&value)
                {
                    last_seq = seq;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ConsoleLogError::Read {
                    path: path.clone(),
                    source: error,
                });
            }
        }
        let seq = line_count.max(last_seq) + 1;
        let entry = ConsoleLogEntry {
            seq,
            kind: record.kind.clone(),
            params: record.params.clone(),
            outcome: record.outcome.clone(),
            summary: record.summary.clone(),
        };
        let line = entry.to_json_line();
        if line.len() > MAX_CONSOLE_LOG_ENTRY_BYTES {
            return Err(ConsoleLogError::EntryTooLarge { size: line.len() });
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| ConsoleLogError::Open {
                path: path.clone(),
                source,
            })?;
        let write_failed = |source: io::Error| ConsoleLogError::Write {
            path: path.clone(),
            source,
        };
        if needs_separator_newline {
            file.write_all(b"\n").map_err(write_failed)?;
        }
        file.write_all(line.as_bytes()).map_err(write_failed)?;
        file.write_all(b"\n").map_err(write_failed)?;
        file.flush().map_err(write_failed)?;
        file.sync_all().map_err(write_failed)?;
        Ok(entry)
    }

    /// Every entry of the session log under `project`, in log order;
    /// a missing log is empty, not an error. Blank lines are ignored.
    /// Any other line that is not a valid entry (unparseable JSON, a
    /// non-object, a missing/invalid `seq`, a missing/non-string
    /// `kind`/`summary`, a missing/non-object `params`, or an
    /// `outcome` other than `"ok"`/`"error"`) is corrupt: the whole
    /// read fails with `invalid console log line <n> in '<path>': ...`
    /// naming the physical line number. A log path that exists but
    /// cannot be read (for example it is a directory) is likewise a
    /// named failure.
    pub fn read(project: &Path) -> Result<Vec<ConsoleLogEntry>, ConsoleLogError> {
        let path = Self::path(project);
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(ConsoleLogError::Read {
                    path,
                    source: error,
                });
            }
        };
        let mut entries = Vec::new();
        for (index, line) in content.lines().enumerate() {
            let line_number = index + 1;
            if line.trim().is_empty() {
                continue;
            }
            let corrupt = |reason: String| ConsoleLogError::InvalidLine {
                line: line_number,
                path: path.clone(),
                reason,
            };
            let record = parse(line).map_err(|error| corrupt(error.to_string()))?;
            if !matches!(record, JsonValue::Object(_)) {
                return Err(corrupt("expected a JSON object".to_string()));
            }
            let Some(seq) = entry_seq(&record) else {
                return Err(corrupt("'seq' must be a positive integer".to_string()));
            };
            let Some(kind) = record.get("kind").and_then(JsonValue::as_str) else {
                return Err(corrupt("'kind' must be a string".to_string()));
            };
            let outcome = record.get("outcome").and_then(JsonValue::as_str);
            if !matches!(outcome, Some("ok") | Some("error")) {
                return Err(corrupt("'outcome' must be \"ok\" or \"error\"".to_string()));
            }
            let Some(params) = record.get("params") else {
                return Err(corrupt("'params' must be an object".to_string()));
            };
            if !matches!(params, JsonValue::Object(_)) {
                return Err(corrupt("'params' must be an object".to_string()));
            }
            let Some(summary) = record.get("summary").and_then(JsonValue::as_str) else {
                return Err(corrupt("'summary' must be a string".to_string()));
            };
            entries.push(ConsoleLogEntry {
                seq,
                kind: kind.to_string(),
                params: params.clone(),
                outcome: outcome.expect("validated above").to_string(),
                summary: summary.to_string(),
            });
        }
        Ok(entries)
    }
}

/// JSON string literal for `value` (the platform canonical writer's
/// string form).
fn json_string(value: &str) -> String {
    format!("\"{}\"", escape(value))
}

/// Compact JSON for a parsed value: object members in their parsed
/// order, number source text preserved exactly.
fn value_json(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(raw) => raw.clone(),
        JsonValue::String(text) => json_string(text),
        JsonValue::Array(items) => format!(
            "[{}]",
            items.iter().map(value_json).collect::<Vec<_>>().join(",")
        ),
        JsonValue::Object(object) => format!(
            "{{{}}}",
            object
                .iter()
                .map(|(key, member)| format!("{}:{}", json_string(key), value_json(member)))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

/// The positive integer `seq` of a parsed entry, if it carries a
/// valid one (`seq` must be a positive integer number) -- the
/// history precedent's rule, integral float spellings included.
fn entry_seq(value: &JsonValue) -> Option<u64> {
    match value.get("seq") {
        Some(JsonValue::Number(raw)) => {
            raw.parse::<u64>().ok().filter(|seq| *seq > 0).or_else(|| {
                raw.parse::<f64>()
                    .ok()
                    .filter(|number| {
                        number.is_finite()
                            && number.fract() == 0.0
                            && *number >= 1.0
                            && *number <= u64::MAX as f64
                    })
                    .map(|number| number as u64)
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMPORARY: AtomicU64 = AtomicU64::new(0);

    /// Unique temp project root, removed on drop.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "icstudio-ui-console-log-{}-{}",
                std::process::id(),
                TEMPORARY.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp project root");
            TempRoot(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn record(kind: &str, params: &str) -> ConsoleLogRecord {
        ConsoleLogRecord {
            kind: kind.to_string(),
            params: parse(params).expect("params JSON"),
            outcome: "ok".to_string(),
            summary: "done".to_string(),
        }
    }

    #[test]
    fn append_read_round_trip_allocates_contiguous_seqs_without_timestamps() {
        let root = TempRoot::new();
        // A missing log is empty, not an error.
        assert_eq!(
            ConsoleLogStore::read(root.path()).expect("missing log"),
            vec![]
        );

        let first = ConsoleLogStore::append(
            root.path(),
            &record("simulate", r#"{"schematic":"divider","params":"rval=1k"}"#),
        )
        .expect("append first");
        assert_eq!(first.seq, 1);
        let mut second_record = record("route.net", r#"{"net":"out","layer":"1/0"}"#);
        second_record.outcome = "error".to_string();
        second_record.summary = "no route".to_string();
        let second = ConsoleLogStore::append(root.path(), &second_record).expect("append second");
        assert_eq!(second.seq, 2);

        let entries = ConsoleLogStore::read(root.path()).expect("read back");
        assert_eq!(entries, vec![first, second]);

        // The on-disk lines are compact, in member order, and carry no
        // timestamp field of any spelling.
        let text = std::fs::read_to_string(ConsoleLogStore::path(root.path())).expect("log text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            r#"{"seq":1,"kind":"simulate","params":{"schematic":"divider","params":"rval=1k"},"outcome":"ok","summary":"done"}"#
        );
        for line in &lines {
            assert!(!line.contains("time"), "no timestamp field: {line}");
            assert!(!line.contains("date"), "no date field: {line}");
            let parsed = parse(line).expect("entry JSON");
            assert!(
                parsed.get("timestamp").is_none(),
                "no timestamp member: {line}"
            );
            assert!(parsed.get("ts").is_none(), "no ts member: {line}");
        }

        // Serializing the read-back entries reproduces the file.
        assert_eq!(serialize_entries(&entries), text);
    }

    #[test]
    fn seq_allocation_stays_ahead_of_a_renumbered_or_unterminated_log() {
        let root = TempRoot::new();
        let path = ConsoleLogStore::path(root.path());
        std::fs::create_dir_all(path.parent().expect("state directory")).expect("state dir");
        // Hand-written log: a renumbered seq 7 on line 1 and no
        // trailing newline (the history precedent's two edges).
        std::fs::write(
            &path,
            r#"{"seq":7,"kind":"simulate","params":{},"outcome":"ok","summary":"hand"}"#,
        )
        .expect("seed log");
        let entry = ConsoleLogStore::append(root.path(), &record("simulate", "{}"))
            .expect("append after hand log");
        assert_eq!(entry.seq, 8, "max(non-empty lines, last seq) + 1");
        let entries = ConsoleLogStore::read(root.path()).expect("read after append");
        assert_eq!(
            entries.len(),
            2,
            "the separator newline kept both lines intact"
        );
        assert_eq!(entries[1].seq, 8);
    }

    #[test]
    fn corrupt_line_fails_the_whole_read_naming_the_physical_line() {
        let root = TempRoot::new();
        ConsoleLogStore::append(root.path(), &record("simulate", "{}")).expect("append");
        let path = ConsoleLogStore::path(root.path());
        let mut text = std::fs::read_to_string(&path).expect("log text");
        // A blank line (ignored, but counted physically) then garbage.
        text.push_str("\nnot json\n");
        std::fs::write(&path, text).expect("corrupt log");
        let error = ConsoleLogStore::read(root.path()).expect_err("corrupt read fails");
        let message = error.to_string();
        assert!(message.contains("invalid console log line 3"), "{message}");
        assert!(message.contains("console.jsonl"), "{message}");

        // A structurally invalid (but parseable) line names its line too.
        std::fs::write(
            &path,
            "{\"seq\":1,\"kind\":\"simulate\",\"params\":{},\"outcome\":\"maybe\",\"summary\":\"x\"}\n",
        )
        .expect("seed bad outcome");
        let error = ConsoleLogStore::read(root.path()).expect_err("bad outcome fails");
        assert!(error.to_string().contains("line 1"), "{error}");
    }

    #[test]
    fn over_cap_entry_is_a_named_error_and_appends_nothing() {
        let root = TempRoot::new();
        let huge = "x".repeat(MAX_CONSOLE_LOG_ENTRY_BYTES);
        let params = format!(r#"{{"blob":"{huge}"}}"#);
        let error = ConsoleLogStore::append(root.path(), &record("simulate", &params))
            .expect_err("over-cap append refused");
        let message = error.to_string();
        assert!(
            message.contains(&format!("exceeds {MAX_CONSOLE_LOG_ENTRY_BYTES} bytes")),
            "{message}"
        );
        assert!(
            ConsoleLogStore::read(root.path())
                .expect("read after refusal")
                .is_empty(),
            "nothing was appended"
        );
        assert!(!ConsoleLogStore::path(root.path()).exists());
    }

    #[test]
    fn log_path_as_directory_is_a_named_read_failure() {
        let root = TempRoot::new();
        std::fs::create_dir_all(ConsoleLogStore::path(root.path())).expect("log path as directory");
        let error = ConsoleLogStore::read(root.path()).expect_err("directory read fails");
        assert!(
            error.to_string().contains("cannot read console log"),
            "{error}"
        );
        let error = ConsoleLogStore::append(root.path(), &record("simulate", "{}"))
            .expect_err("directory append fails");
        assert!(
            error.to_string().contains("cannot read console log"),
            "{error}"
        );
    }

    #[test]
    fn entry_argv_validates_shape_defensively_and_excludes_replay_entries() {
        let entry = |kind: &str, params: &str| ConsoleLogEntry {
            seq: 1,
            kind: kind.to_string(),
            params: parse(params).expect("params JSON"),
            outcome: "ok".to_string(),
            summary: "done".to_string(),
        };
        // A well-formed argv is replayable.
        assert_eq!(
            entry_argv(&entry(
                "simulate",
                r#"{"argv":["simulate","--path","/tmp/p"]}"#
            )),
            Some(vec![
                "simulate".to_string(),
                "--path".to_string(),
                "/tmp/p".to_string()
            ])
        );
        // No argv member: plain entry.
        assert_eq!(entry_argv(&entry("simulate", "{}")), None);
        // Malformed shapes are non-replayable, never a panic: a
        // non-array, non-string elements, an empty array, an empty
        // string element.
        for params in [
            r#"{"argv":"simulate"}"#,
            r#"{"argv":[1,2]}"#,
            r#"{"argv":[]}"#,
            r#"{"argv":["simulate",""]}"#,
            r#"{"argv":["simulate",null]}"#,
        ] {
            assert_eq!(
                entry_argv(&entry("simulate", params)),
                None,
                "malformed argv must be non-replayable: {params}"
            );
        }
        // A replay entry records the argv it ran but is never itself
        // replayable (no recursion).
        assert_eq!(
            entry_argv(&entry(
                "replay",
                r#"{"of_seq":"1","argv":["simulate","--path","/tmp/p"]}"#
            )),
            None
        );
        // Console phase 3: typed-input and startup executions record
        // their argv for the audit trail but are never replayable --
        // they already ran through the CLI dispatch when entered.
        for kind in ["console.input", "console.startup"] {
            assert_eq!(
                entry_argv(&entry(
                    kind,
                    r#"{"argv":["project","show","--path","/tmp/p"]}"#
                )),
                None,
                "{kind} entries must never be replayable"
            );
        }
    }
}
