//! Persisted result access: run identity, bounded JSON rendering, and the
//! resource URI helpers shared by the MCP gateway and the `simulate` tool.
//!
//! Runs live under `<activeProject>/.icstudio/results/<runId>/manifest.icres`.
//! The bounded read is deliberately small: at most [`MAX_RESULT_SIGNALS`]
//! signals, each with statistics and at most [`MAX_PREVIEW_POINTS`] decimated
//! `[x, y]` preview points.

use std::path::{Path, PathBuf};

use icstudio_platform::json::escape;
use icstudio_results::{ResultError, ResultSet, ResultStore, RunManifest};

/// Maximum number of signals described by one bounded result read.
pub(crate) const MAX_RESULT_SIGNALS: usize = 16;
/// Maximum number of preview points per signal in one bounded result read.
pub(crate) const MAX_PREVIEW_POINTS: usize = 256;
/// Maximum number of individual run resources listed by `resources/list`.
pub(crate) const MAX_LISTED_RUNS: usize = 64;

/// Result database directory of a project root.
pub(crate) fn results_root(project: &Path) -> PathBuf {
    icstudio_spice::results_root(project)
}

/// Whether `run_id` is one safe path component naming a stored run.
pub(crate) fn valid_run_id(run_id: &str) -> bool {
    !run_id.is_empty()
        && run_id.len() <= 256
        && run_id != "."
        && run_id != ".."
        && !run_id
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
}

/// JSON body of the `icstudio://results` index resource.
pub(crate) fn index_json(runs: &[String]) -> String {
    let entries = runs
        .iter()
        .map(|run| format!("\"{}\"", escape(run)))
        .collect::<Vec<_>>();
    format!("{{\"runIds\":[{}]}}", entries.join(","))
}

/// Bounded JSON body of one `icstudio://result/{runId}` resource.
///
/// Shape: `manifest` (all provenance fields), `summary` (the bounded store
/// summary), `signalCount` (the full count), `truncated`, and `signals` with at
/// most [`MAX_RESULT_SIGNALS`] entries. Each signal carries `name`, `unit`,
/// `samples`, `min`, `max`, `first`, `last` and `preview`. Non-finite values
/// are rendered as JSON `null`.
pub(crate) fn bounded_result_json(results: &ResultSet) -> Result<String, ResultError> {
    bounded_result_json_with_persisted(results, None)
}

/// [`bounded_result_json`] with an optional `persistedRun` member appended,
/// for tools (such as `waveform.import_vcd` and `waveform.import_fst`) that
/// store the exact result set before returning the same bounded summary shape.
pub(crate) fn bounded_result_json_with_persisted(
    results: &ResultSet,
    persisted_run: Option<&str>,
) -> Result<String, ResultError> {
    let manifest = results.manifest();
    let signal_count = results.signals().len();
    let mut signals = Vec::new();
    for signal in results.signals().values().take(MAX_RESULT_SIGNALS) {
        let values = &signal.values;
        let minimum = values.iter().copied().reduce(f64::min);
        let maximum = values.iter().copied().reduce(f64::max);
        let first = values.first().copied();
        let last = values.last().copied();
        let preview = decimate(&signal.axis, values, MAX_PREVIEW_POINTS)
            .into_iter()
            .map(|(x, y)| format!("[{},{}]", json_number(x), json_number(y)))
            .collect::<Vec<_>>();
        signals.push(format!(
            "{{\"name\":\"{}\",\"unit\":\"{}\",\"samples\":{},\
\"min\":{},\"max\":{},\"first\":{},\"last\":{},\"preview\":[{}]}}",
            escape(&signal.name),
            escape(&signal.unit),
            values.len(),
            optional_number(minimum),
            optional_number(maximum),
            optional_number(first),
            optional_number(last),
            preview.join(",")
        ));
    }
    let persisted = match persisted_run {
        Some(run) => format!(",\"persistedRun\":\"{}\"", escape(run)),
        None => String::new(),
    };
    Ok(format!(
        "{{\"manifest\":{},\"summary\":\"{}\",\"signalCount\":{},\"truncated\":{},\"signals\":[{}]{persisted}}}",
        manifest_json(manifest),
        escape(&ResultStore::summary(results)),
        signal_count,
        signal_count > MAX_RESULT_SIGNALS,
        signals.join(",")
    ))
}

fn manifest_json(manifest: &RunManifest) -> String {
    format!(
        "{{\"runId\":\"{}\",\"projectId\":\"{}\",\"projectRevision\":{},\
\"analysis\":\"{}\",\"inputHash\":\"{}\",\"solver\":\"{}\",\"solverVersion\":\"{}\"}}",
        escape(&manifest.run_id),
        escape(&manifest.project_id),
        manifest.project_revision,
        escape(&manifest.analysis),
        escape(&manifest.input_hash),
        escape(&manifest.solver),
        escape(&manifest.solver_version)
    )
}

/// Uniform-stride decimation of `(axis, values)` to at most `maximum` points.
///
/// The selected indices come from [`sample_indices`], so the first and last
/// samples are always included and the stride is as even as rounding allows.
/// Shorter signals are returned unchanged.
pub(crate) fn decimate(axis: &[f64], values: &[f64], maximum: usize) -> Vec<(f64, f64)> {
    let samples = axis.len().min(values.len());
    sample_indices(samples, maximum)
        .into_iter()
        .map(|index| (axis[index], values[index]))
        .collect()
}

/// Uniform-stride indices into `len` samples: `round(k * (len - 1) / (kept - 1))`.
///
/// The first and last indices are always included and at most `maximum` are
/// returned. A single sample maps to index zero.
pub(crate) fn sample_indices(len: usize, maximum: usize) -> Vec<usize> {
    if len == 0 || maximum == 0 {
        return Vec::new();
    }
    let kept = len.min(maximum);
    if kept == 1 {
        return vec![0];
    }
    (0..kept)
        .map(|index| ((index as f64) * ((len - 1) as f64) / ((kept - 1) as f64)).round() as usize)
        .collect()
}

fn optional_number(value: Option<f64>) -> String {
    value.map(json_number).unwrap_or_else(|| "null".to_string())
}

/// A finite JSON number; non-finite values become `null` because JSON has no
/// representation for them.
fn json_number(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    let plain = format!("{value}");
    if plain.len() <= 24 {
        plain
    } else {
        format!("{value:e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_identity_uses_the_first_eight_fnv_digits() {
        // The gateway's visible run identity is the shared SDK identity.
        let identity = icstudio_spice::run_identity;
        let (run, hash) = identity("divider", "op", ".subckt divider\n.ends divider\n");
        assert_eq!(run, format!("divider-op-{hash}"));
        assert_eq!(hash.len(), 8);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // Deterministic for the same canonical netlist.
        assert_eq!(
            (run, hash),
            identity("divider", "op", ".subckt divider\n.ends divider\n")
        );
    }

    #[test]
    fn decimation_keeps_the_endpoints_and_the_cap() {
        let axis: Vec<f64> = (0..1000).map(|index| index as f64).collect();
        let values: Vec<f64> = axis.iter().map(|x| x * 2.0).collect();
        let preview = decimate(&axis, &values, 256);
        assert_eq!(preview.len(), 256);
        assert_eq!(preview.first().copied(), Some((0.0, 0.0)));
        assert_eq!(preview.last().copied(), Some((999.0, 1998.0)));
        // Short signals pass through unchanged.
        assert_eq!(
            decimate(&[1.0, 2.0], &[3.0, 4.0], 256),
            [(1.0, 3.0), (2.0, 4.0)]
        );
        assert!(decimate(&[], &[], 256).is_empty());
    }

    #[test]
    fn run_ids_must_be_single_safe_components() {
        assert!(valid_run_id("divider-op-deadbeef"));
        assert!(!valid_run_id(""));
        assert!(!valid_run_id("."));
        assert!(!valid_run_id(".."));
        assert!(!valid_run_id("a/b"));
        assert!(!valid_run_id("a\\b"));
        assert!(!valid_run_id("a\nb"));
    }
}
