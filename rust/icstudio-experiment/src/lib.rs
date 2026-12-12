//! Deterministic experiment sweeps and statistics for ADE-style runs.
//!
//! Everything here is deterministic: corner results keep the input order,
//! Monte Carlo draws come from a documented fixed PRNG, and summaries are
//! computed from sorted values with documented percentile rules.

pub mod corners;
pub mod montecarlo;
pub mod optimize;
pub mod summary;

pub use corners::{Corner, run_corners, run_corners_checked};
pub use montecarlo::{Distribution, MONTE_CARLO_ALGORITHM_VERSION, MonteCarlo, Variation};
pub use optimize::{
    OptimizeOptions, OptimizeResult, Parameters, YieldResult, minimize, sensitivity, yield_estimate,
};
pub use summary::Summary;

/// One planned analysis run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub run_id: String,
    pub project_id: String,
    pub project_revision: u64,
    pub analysis: String,
}

impl RunPlan {
    pub fn new(
        run_id: impl Into<String>,
        project_id: impl Into<String>,
        project_revision: u64,
        analysis: impl Into<String>,
    ) -> Result<Self, String> {
        let plan = RunPlan {
            run_id: run_id.into(),
            project_id: project_id.into(),
            project_revision,
            analysis: analysis.into(),
        };
        require_token("runId", &plan.run_id)?;
        require_token("projectId", &plan.project_id)?;
        require_token("analysis", &plan.analysis)?;
        Ok(plan)
    }
}

fn require_token(field: &str, value: &str) -> Result<(), String> {
    // Java uses `String.length()` (UTF-16 code units) and ISO controls.
    if value.is_empty() || value.encode_utf16().count() > 256 || value.chars().any(char::is_control)
    {
        return Err(format!("{field} must be 1 to 256 printable characters"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_binds_to_the_project_revision_and_rejects_control_characters() {
        let plan = RunPlan::new("run-1", "project-1", 4, "transient").unwrap();
        assert_eq!(4, plan.project_revision);
        assert!(RunPlan::new("bad\tid", "project-1", 4, "transient").is_err());
    }
}
