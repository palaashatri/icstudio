//! MCP protocol audit checks.
//!
//! Each check runs one family of the MCP audit and rolls its cases into one
//! parity [`Check`]: `measured` is the number of passing cases. The detailed
//! cases are recorded in `.project/validation/mcp-audit.toml`.

use crate::Check;
use crate::audit::Report;
use crate::mcp_audit;

fn summary(name: &str, report: Report) -> Check {
    report.summary_check(mcp_audit::ENGINE, name)
}

/// Locked revision, required methods, notifications, and malformed lines.
pub fn compatibility() -> Check {
    summary("compatibility", mcp_audit::compatibility())
}

/// Active-project requirement, revision guards, hostile names, containment.
pub fn authorization() -> Check {
    summary("authorization", mcp_audit::authorization())
}

/// Hostile strings round-trip as inert data and are never executed.
pub fn injection_resistance() -> Check {
    summary("injection_resistance", mcp_audit::injection())
}

/// The locked oracle transcript replayed through the raw driver.
pub fn transcript_replay() -> Check {
    summary("transcript_replay", mcp_audit::transcript())
}
