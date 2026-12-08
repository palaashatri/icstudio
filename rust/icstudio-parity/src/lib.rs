//! Parity and convergence audit harness for the ICStudio solver stack.
//!
//! The harness is a registry of [`Check`]s: each check drives a real engine
//! through its public API on a small analytic or independent-reference case
//! and records the expected value, the measured value, the tolerance, and the
//! outcome. [`convergence`] adds resolution sweeps that record an error
//! sequence and the observed order. The whole run is deterministic and can be
//! rendered as text or JSON ([`Audit`]); the JSON form is the recorded audit
//! at `.project/validation/parity-audit.json`.
//!
//! Nothing here reimplements a solver: every numeric measurement comes from
//! the engine crate named by the check's `engine` field. Only the analytic
//! reference value is computed locally, which is the point of a parity check.

pub mod audit;
pub mod baseline;
pub mod capabilities;
pub mod checks;
pub mod convergence;
pub(crate) mod fixtures;
pub mod mcp_audit;
pub mod schema_freeze;
pub mod security;

use icstudio_platform::{JsonValue, escape, parse};

use convergence::ConvergenceRecord;

/// Stable tool name written into the audit.
pub const TOOL: &str = "icstudio-parity";
/// Tool version written into the audit (the crate version).
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Significant decimal digits kept when an `f64` is written to an audit record.
///
/// Engines may differ in the last bits of a result across platforms (libm,
/// fused operations, SIMD, x87); the record boundary rounds to this many
/// digits so the recorded audit stays byte-comparable. Pass/fail still uses the
/// raw value against the analytic tolerance, so rounding never hides a failure.
pub const RECORD_SIGNIFICANT_DIGITS: usize = 10;

/// Repository-relative location of the recorded audit.
pub const AUDIT_RELATIVE_PATH: &str = ".project/validation/parity-audit.json";
/// Repository-relative location of the published accuracy envelopes.
pub const ENVELOPES_RELATIVE_PATH: &str = ".project/validation/accuracy-envelopes.toml";

/// One parity check: a real engine call compared with its reference value.
///
/// `engine` is the solver family (`spice`, `drc`, `lvs`, `pex`, `emir`,
/// `thermal`, `photonics`, `em3d`, `models`, `experiment`), `name` is unique
/// within the engine, and `detail` states what was measured and the exact
/// pass criterion.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub engine: String,
    pub name: String,
    pub expected: f64,
    pub measured: f64,
    pub tolerance: f64,
    pub passed: bool,
    pub detail: String,
}

impl Check {
    /// A check that passes when `|measured - expected| <= tolerance * |expected|`.
    pub fn relative(
        engine: &str,
        name: &str,
        expected: f64,
        measured: f64,
        tolerance: f64,
        detail: &str,
    ) -> Self {
        let allowed = tolerance * expected.abs().max(f64::MIN_POSITIVE);
        let passed = measured.is_finite() && (measured - expected).abs() <= allowed;
        Check {
            engine: engine.to_string(),
            name: name.to_string(),
            expected,
            measured,
            tolerance,
            passed,
            detail: format!(
                "{detail}; criterion |measured - expected| <= {} * |expected|",
                number(tolerance)
            ),
        }
    }

    /// A check that passes when `|measured - expected| <= tolerance`.
    pub fn absolute(
        engine: &str,
        name: &str,
        expected: f64,
        measured: f64,
        tolerance: f64,
        detail: &str,
    ) -> Self {
        let passed = measured.is_finite() && (measured - expected).abs() <= tolerance;
        Check {
            engine: engine.to_string(),
            name: name.to_string(),
            expected,
            measured,
            tolerance,
            passed,
            detail: format!(
                "{detail}; criterion |measured - expected| <= {}",
                number(tolerance)
            ),
        }
    }

    /// A check with a caller-decided criterion (one-sided bounds, set equality,
    /// and so on). The criterion is stated in `detail`.
    #[allow(clippy::too_many_arguments)]
    pub fn custom(
        engine: &str,
        name: &str,
        expected: f64,
        measured: f64,
        tolerance: f64,
        passed: bool,
        detail: &str,
    ) -> Self {
        Check {
            engine: engine.to_string(),
            name: name.to_string(),
            expected,
            measured,
            tolerance,
            passed,
            detail: detail.to_string(),
        }
    }

    /// A failed check standing in for an engine error (no numbers measured).
    pub fn engine_error(engine: &str, name: &str, error: impl std::fmt::Display) -> Self {
        Check {
            engine: engine.to_string(),
            name: name.to_string(),
            expected: 0.0,
            measured: 0.0,
            tolerance: 0.0,
            passed: false,
            detail: format!("engine error: {error}"),
        }
    }

    fn to_json(&self) -> String {
        format!(
            "    {{\n      \"engine\": \"{}\",\n      \"name\": \"{}\",\n      \"expected\": {},\n      \"measured\": {},\n      \"tolerance\": {},\n      \"passed\": {},\n      \"detail\": \"{}\"\n    }}",
            escape(&self.engine),
            escape(&self.name),
            number(self.expected),
            number(self.measured),
            number(self.tolerance),
            self.passed,
            escape(&self.detail)
        )
    }
}

/// Pass/fail roll-up for one engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSummary {
    pub engine: String,
    pub checks: usize,
    pub passed: usize,
    pub failed: usize,
}

/// The complete audit: every check plus every convergence study.
#[derive(Debug, Clone, PartialEq)]
pub struct Audit {
    pub checks: Vec<Check>,
    pub convergence: Vec<ConvergenceRecord>,
}

impl Audit {
    /// Builds an audit, sorting checks by engine then name and convergence
    /// records by engine, case, then parameter (the deterministic order).
    pub fn new(mut checks: Vec<Check>, mut convergence: Vec<ConvergenceRecord>) -> Self {
        checks.sort_by(|a, b| a.engine.cmp(&b.engine).then(a.name.cmp(&b.name)));
        convergence.sort_by(|a, b| {
            a.engine
                .cmp(&b.engine)
                .then(a.case.cmp(&b.case))
                .then(a.parameter.cmp(&b.parameter))
        });
        Audit {
            checks,
            convergence,
        }
    }

    pub fn passed(&self) -> usize {
        self.checks.iter().filter(|check| check.passed).count()
    }

    pub fn failed(&self) -> usize {
        self.checks.len() - self.passed()
    }

    pub fn all_passed(&self) -> bool {
        self.failed() == 0
    }

    /// Differences between this (recorded) audit and a fresh run.
    ///
    /// Discrete state must match exactly: check count, each check's engine,
    /// name and pass/fail, convergence count, and each convergence record's
    /// identity and pass/fail. Numeric measurements must agree within
    /// [`RECORD_RELATIVE_TOLERANCE`]. Prose details and verdicts are not
    /// compared: they embed rounded numbers and carry no independent state.
    pub fn record_differences(&self, fresh: &Audit) -> Vec<String> {
        let mut problems = Vec::new();
        if self.checks.len() != fresh.checks.len() {
            problems.push(format!(
                "check count: recorded {}, fresh {}",
                self.checks.len(),
                fresh.checks.len()
            ));
        }
        for (recorded, fresh) in self.checks.iter().zip(&fresh.checks) {
            let label = format!("{}/{}", recorded.engine, recorded.name);
            if recorded.engine != fresh.engine || recorded.name != fresh.name {
                problems.push(format!(
                    "{label}: identity changed to {}/{}",
                    fresh.engine, fresh.name
                ));
                continue;
            }
            if recorded.passed != fresh.passed {
                problems.push(format!(
                    "{label}: passed recorded {}, fresh {}",
                    recorded.passed, fresh.passed
                ));
            }
            for (field, a, b) in [
                ("expected", recorded.expected, fresh.expected),
                ("measured", recorded.measured, fresh.measured),
                ("tolerance", recorded.tolerance, fresh.tolerance),
            ] {
                if !close_enough(a, b) {
                    problems.push(format!("{label}: {field} recorded {a}, fresh {b}"));
                }
            }
        }
        if self.convergence.len() != fresh.convergence.len() {
            problems.push(format!(
                "convergence count: recorded {}, fresh {}",
                self.convergence.len(),
                fresh.convergence.len()
            ));
        }
        for (recorded, fresh) in self.convergence.iter().zip(&fresh.convergence) {
            let label = format!(
                "converge {}/{} {}",
                recorded.engine, recorded.case, recorded.parameter
            );
            if recorded.engine != fresh.engine
                || recorded.case != fresh.case
                || recorded.parameter != fresh.parameter
            {
                problems.push(format!(
                    "{label}: identity changed to {}/{} {}",
                    fresh.engine, fresh.case, fresh.parameter
                ));
                continue;
            }
            if recorded.passed != fresh.passed {
                problems.push(format!(
                    "{label}: passed recorded {}, fresh {}",
                    recorded.passed, fresh.passed
                ));
            }
            problems.extend(series_differences(
                &label,
                "values",
                &recorded.values,
                &fresh.values,
            ));
            problems.extend(series_differences(
                &label,
                "errors",
                &recorded.errors,
                &fresh.errors,
            ));
            match (recorded.observed_order, fresh.observed_order) {
                (Some(a), Some(b)) if close_enough(a, b) => {}
                (None, None) => {}
                (a, b) => problems.push(format!(
                    "{label}: observedOrder recorded {a:?}, fresh {b:?}"
                )),
            }
        }
        problems
    }

    /// Per-engine counts, sorted by engine id.
    pub fn engines(&self) -> Vec<EngineSummary> {
        let mut summaries: Vec<EngineSummary> = Vec::new();
        for check in &self.checks {
            match summaries.last_mut() {
                Some(summary) if summary.engine == check.engine => {
                    summary.checks += 1;
                    if check.passed {
                        summary.passed += 1;
                    } else {
                        summary.failed += 1;
                    }
                }
                _ => summaries.push(EngineSummary {
                    engine: check.engine.clone(),
                    checks: 1,
                    passed: usize::from(check.passed),
                    failed: usize::from(!check.passed),
                }),
            }
        }
        summaries.sort_by(|a, b| a.engine.cmp(&b.engine));
        summaries
    }

    /// Deterministic JSON rendering (no timestamps, stable key order).
    pub fn to_json(&self) -> String {
        let checks = self
            .checks
            .iter()
            .map(Check::to_json)
            .collect::<Vec<_>>()
            .join(",\n");
        let engines = self
            .engines()
            .iter()
            .map(|summary| {
                format!(
                    "    {{\n      \"engine\": \"{}\",\n      \"checks\": {},\n      \"passed\": {},\n      \"failed\": {}\n    }}",
                    escape(&summary.engine),
                    summary.checks,
                    summary.passed,
                    summary.failed
                )
            })
            .collect::<Vec<_>>()
            .join(",\n");
        let convergence = self
            .convergence
            .iter()
            .map(ConvergenceRecord::to_json)
            .collect::<Vec<_>>()
            .join(",\n");
        format!(
            "{{\n  \"tool\": \"{TOOL}\",\n  \"toolVersion\": \"{TOOL_VERSION}\",\n  \"summary\": {{\n    \"checks\": {},\n    \"passed\": {},\n    \"failed\": {},\n    \"convergenceStudies\": {}\n  }},\n  \"engines\": [\n{engines}\n  ],\n  \"checks\": [\n{checks}\n  ],\n  \"convergence\": [\n{convergence}\n  ]\n}}",
            self.checks.len(),
            self.passed(),
            self.failed(),
            self.convergence.len()
        )
    }

    /// Parses a JSON audit written by [`Audit::to_json`].
    pub fn from_json(text: &str) -> Result<Audit, String> {
        let root = parse(text).map_err(|error| format!("invalid audit JSON: {error}"))?;
        let object = as_object(&root, "audit")?;
        let tool = string_field(object, "tool", "audit")?;
        if tool != TOOL {
            return Err(format!("audit tool is '{tool}', expected '{TOOL}'"));
        }
        let checks = array_field(object, "checks", "audit")?
            .iter()
            .map(parse_check)
            .collect::<Result<Vec<_>, _>>()?;
        let convergence = array_field(object, "convergence", "audit")?
            .iter()
            .map(ConvergenceRecord::from_json)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Audit {
            checks,
            convergence,
        })
    }

    /// Deterministic text rendering: one line per check, then roll-ups.
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "{TOOL} {TOOL_VERSION} -- {} checks, {} passed, {} failed; {} convergence studies\n",
            self.checks.len(),
            self.passed(),
            self.failed(),
            self.convergence.len()
        );
        for check in &self.checks {
            out.push_str(&format!(
                "  {} {:8} {:28} expected={} measured={} tolerance={}\n",
                if check.passed { "PASS" } else { "FAIL" },
                check.engine,
                check.name,
                number(check.expected),
                number(check.measured),
                number(check.tolerance)
            ));
        }
        out.push_str("  per engine:");
        for summary in self.engines() {
            out.push_str(&format!(
                " {} {}/{}",
                summary.engine, summary.passed, summary.checks
            ));
        }
        out.push('\n');
        for record in &self.convergence {
            out.push_str(&format!(
                "  {} converge {} {} {} values=[{}] errors=[{}] order={} -- {}\n",
                if record.passed { "PASS" } else { "FAIL" },
                record.engine,
                record.case,
                record.parameter,
                convergence::numbers(&record.values),
                convergence::numbers(&record.errors),
                record
                    .observed_order
                    .map(number)
                    .unwrap_or_else(|| "n/a".to_string()),
                record.verdict
            ));
        }
        out
    }
}

/// Registry of every parity check, in declaration order (the audit sorts).
pub fn registry() -> Vec<checks::CheckFn> {
    checks::registry()
}

/// Runs a list of check functions and sorts the results deterministically.
pub fn run_checks(functions: &[checks::CheckFn]) -> Vec<Check> {
    let mut results: Vec<Check> = functions.iter().map(|check| check()).collect();
    results.sort_by(|a, b| a.engine.cmp(&b.engine).then(a.name.cmp(&b.name)));
    results
}

/// Runs the registered checks and convergence studies into one audit.
pub fn run_audit() -> Audit {
    Audit::new(run_checks(&registry()), convergence::studies())
}

/// Runs the registered checks without convergence studies.
pub fn run_all() -> Vec<Check> {
    run_checks(&registry())
}

/// Absolute path of the recorded audit in this source tree.
///
/// The path is anchored at compile time to the crate's manifest directory so
/// the harness writes the same file regardless of the working directory.
pub fn default_audit_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(AUDIT_RELATIVE_PATH)
}

/// Absolute path of the published accuracy envelopes in this source tree.
pub fn default_envelopes_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(ENVELOPES_RELATIVE_PATH)
}

fn number(value: f64) -> String {
    if value.is_finite() {
        format!("{}", canonical(value))
    } else {
        // JSON has no non-finite numbers; the audit never records them.
        "null".to_string()
    }
}

/// Rounds `value` to [`RECORD_SIGNIFICANT_DIGITS`] significant decimal digits.
///
/// The rounding goes through Rust's deterministic decimal formatting and
/// parsing rather than `log10`/`powf`, which are platform libm functions and
/// would reintroduce the very last-bit differences this removes. `-0.0`
/// normalizes to `0.0`; non-finite values are returned unchanged.
pub fn canonical(value: f64) -> f64 {
    if value == 0.0 {
        return 0.0;
    }
    if !value.is_finite() {
        return value;
    }
    format!("{:.*e}", RECORD_SIGNIFICANT_DIGITS - 1, value)
        .parse()
        .expect("a formatted finite f64 parses")
}

/// Relative tolerance for numeric fields when a recorded audit is compared
/// with a fresh run.
///
/// The record is rounded to [`RECORD_SIGNIFICANT_DIGITS`], so a measurement
/// sitting exactly on a decimal tie can round to neighbouring last digits on
/// two platforms (a step of about `1e-9` relative). This tolerance covers that
/// step plus a few ULPs of platform noise, while a real change is far larger.
/// Pass/fail, engine, name, and counts are still compared exactly.
pub const RECORD_RELATIVE_TOLERANCE: f64 = 1e-8;

/// Whether two recorded measurements agree within
/// [`RECORD_RELATIVE_TOLERANCE`] (exact for equal values).
pub fn close_enough(recorded: f64, fresh: f64) -> bool {
    if recorded == fresh {
        return true;
    }
    if !recorded.is_finite() || !fresh.is_finite() {
        return false;
    }
    let scale = recorded.abs().max(fresh.abs()).max(f64::MIN_POSITIVE);
    (recorded - fresh).abs() <= RECORD_RELATIVE_TOLERANCE * scale
}

/// Per-element differences of two recorded numeric series.
fn series_differences(label: &str, field: &str, recorded: &[f64], fresh: &[f64]) -> Vec<String> {
    if recorded.len() != fresh.len() {
        return vec![format!(
            "{label}: {field} length recorded {}, fresh {}",
            recorded.len(),
            fresh.len()
        )];
    }
    recorded
        .iter()
        .zip(fresh)
        .enumerate()
        .filter(|(_, (recorded, fresh))| !close_enough(**recorded, **fresh))
        .map(|(index, (recorded, fresh))| {
            format!("{label}: {field}[{index}] recorded {recorded}, fresh {fresh}")
        })
        .collect()
}

fn as_object<'a>(
    value: &'a JsonValue,
    what: &str,
) -> Result<&'a icstudio_platform::JsonObject, String> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(format!("{what} is not a JSON object")),
    }
}

fn string_field(
    object: &icstudio_platform::JsonObject,
    key: &str,
    what: &str,
) -> Result<String, String> {
    object
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{what} is missing string field '{key}'"))
}

fn number_field(
    object: &icstudio_platform::JsonObject,
    key: &str,
    what: &str,
) -> Result<f64, String> {
    object
        .get(key)
        .and_then(JsonValue::as_f64)
        .ok_or_else(|| format!("{what} is missing numeric field '{key}'"))
}

fn bool_field(
    object: &icstudio_platform::JsonObject,
    key: &str,
    what: &str,
) -> Result<bool, String> {
    match object.get(key) {
        Some(JsonValue::Bool(value)) => Ok(*value),
        _ => Err(format!("{what} is missing boolean field '{key}'")),
    }
}

fn array_field<'a>(
    object: &'a icstudio_platform::JsonObject,
    key: &str,
    what: &str,
) -> Result<&'a [JsonValue], String> {
    object
        .get(key)
        .and_then(JsonValue::as_array)
        .ok_or_else(|| format!("{what} is missing array field '{key}'"))
}

fn parse_check(value: &JsonValue) -> Result<Check, String> {
    let object = as_object(value, "check")?;
    Ok(Check {
        engine: string_field(object, "engine", "check")?,
        name: string_field(object, "name", "check")?,
        expected: number_field(object, "expected", "check")?,
        measured: number_field(object, "measured", "check")?,
        tolerance: number_field(object, "tolerance", "check")?,
        passed: bool_field(object, "passed", "check")?,
        detail: string_field(object, "detail", "check")?,
    })
}
