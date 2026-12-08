//! Shared case/report plumbing for the M7 audit records.
//!
//! Every audit is a deterministic, ordered list of named cases with a boolean
//! outcome and a human-readable detail. The TOML rendering is stable (fixed key
//! order, no timestamps, no absolute paths) so a recorded audit can be compared
//! byte for byte with a fresh run.

use crate::Check;

/// One audited case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// An ordered collection of cases plus the scope statement of the audit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub scope: String,
    pub cases: Vec<Case>,
}

impl Report {
    /// An empty report with the given scope statement.
    pub fn new(scope: impl Into<String>) -> Self {
        Report {
            scope: scope.into(),
            cases: Vec::new(),
        }
    }

    /// Records one case.
    pub fn record(&mut self, name: &str, passed: bool, detail: impl Into<String>) {
        self.cases.push(Case {
            name: name.to_string(),
            passed,
            detail: detail.into(),
        });
    }

    /// Records a case that passes when `result` is `Ok`; the detail renders the
    /// value or the error with `render`.
    pub fn record_result<T, E: std::fmt::Display>(
        &mut self,
        name: &str,
        result: Result<T, E>,
        render: impl Fn(&T) -> String,
    ) {
        match result {
            Ok(value) => self.record(name, true, render(&value)),
            Err(error) => self.record(name, false, format!("error: {error}")),
        }
    }

    /// Number of cases that passed.
    pub fn passed(&self) -> usize {
        self.cases.iter().filter(|case| case.passed).count()
    }

    /// Number of cases that failed.
    pub fn failed(&self) -> usize {
        self.cases.len() - self.passed()
    }

    /// Whether every case passed.
    pub fn all_passed(&self) -> bool {
        self.failed() == 0
    }

    /// The failing case names, for test messages.
    pub fn failures(&self) -> Vec<String> {
        self.cases
            .iter()
            .filter(|case| !case.passed)
            .map(|case| format!("{}: {}", case.name, case.detail))
            .collect()
    }

    /// One aggregate parity [`Check`]: `measured` is the number of passing cases.
    pub fn summary_check(&self, engine: &str, name: &str) -> Check {
        let detail = format!(
            "{} audit cases; all {} outcomes recorded in .project/validation",
            self.cases.len(),
            if self.all_passed() {
                "passed"
            } else {
                "did not pass"
            }
        );
        Check::custom(
            engine,
            name,
            self.cases.len() as f64,
            self.passed() as f64,
            0.0,
            self.all_passed(),
            &detail,
        )
    }

    /// Deterministic TOML rendering: header, summary, extra table sections,
    /// then one `[[case]]` per case in order.
    pub fn render(&self, title: &str, extra: &str) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {title}\n"));
        out.push_str("# Generated deterministically by icstudio-parity; do not edit by hand.\n");
        out.push_str("schema_version = 1\n");
        out.push_str("tool = \"icstudio-parity\"\n");
        out.push_str(&format!("tool_version = \"{}\"\n", crate::TOOL_VERSION));
        out.push_str(&format!("scope = {}\n", toml_string(&self.scope)));
        out.push_str("[summary]\n");
        out.push_str(&format!("cases = {}\n", self.cases.len()));
        out.push_str(&format!("passed = {}\n", self.passed()));
        out.push_str(&format!("failed = {}\n", self.failed()));
        if !extra.is_empty() {
            out.push('\n');
            out.push_str(extra.trim_end());
            out.push('\n');
        }
        for case in &self.cases {
            out.push_str("\n[[case]]\n");
            out.push_str(&format!("name = {}\n", toml_string(&case.name)));
            out.push_str(&format!("passed = {}\n", case.passed));
            out.push_str(&format!("detail = {}\n", toml_string(&case.detail)));
        }
        out
    }
}

/// Escapes a value as a TOML basic string.
pub fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for character in value.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
