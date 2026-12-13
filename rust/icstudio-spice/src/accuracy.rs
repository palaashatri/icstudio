//! Accuracy modes for the Newton iteration.
//!
//! Each mode fixes the convergence tolerances and the iteration cap of one
//! Newton solve. The numbers are reference-engine settings in the spirit of
//! SPICE `RELTOL`/`ABSTOL`/`VNTOL`/`ITL1`, not foundry data:
//!
//! | mode         | reltol | abstol | vntol | max_iterations |
//! |--------------|--------|--------|-------|----------------|
//! | liberal      | 1e-3   | 1e-6   | 1e-6  | 50             |
//! | moderate     | 1e-6   | 1e-9   | 1e-9  | 200            |
//! | conservative | 1e-9   | 1e-12  | 1e-12 | 500            |
//!
//! A Newton step is accepted when every unknown satisfies
//! `|delta| <= tol + reltol * |value|`, where `tol` is [`AccuracySettings::vntol`]
//! for a node voltage and [`AccuracySettings::abstol`] for a branch current
//! (the extra current unknown of a voltage source or inductor). `moderate`
//! keeps the engine's original tolerance numbers (`1e-9 + 1e-6 * |value|`).
//!
//! Modes are ordered: `liberal` accepts the earliest, `conservative` demands
//! the smallest step, so a circuit that converges under both never needs more
//! iterations under `liberal`.

/// Convergence accuracy of one Newton solve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccuracyMode {
    /// Loose tolerances and a short iteration cap: fast, exploratory runs.
    Liberal,
    /// The engine default: the original reference tolerance.
    #[default]
    Moderate,
    /// Tight tolerances and a long iteration cap: signoff-style runs.
    Conservative,
}

impl AccuracyMode {
    /// Every mode, from loosest to tightest.
    pub const ALL: [AccuracyMode; 3] = [
        AccuracyMode::Liberal,
        AccuracyMode::Moderate,
        AccuracyMode::Conservative,
    ];

    /// Stable lowercase name used in summaries and MCP parameters.
    pub fn name(self) -> &'static str {
        match self {
            AccuracyMode::Liberal => "liberal",
            AccuracyMode::Moderate => "moderate",
            AccuracyMode::Conservative => "conservative",
        }
    }

    /// Parses a mode name; unknown names are `None`.
    pub fn parse(name: &str) -> Option<AccuracyMode> {
        match name {
            "liberal" => Some(AccuracyMode::Liberal),
            "moderate" => Some(AccuracyMode::Moderate),
            "conservative" => Some(AccuracyMode::Conservative),
            _ => None,
        }
    }

    /// The tolerances and iteration cap of this mode.
    pub fn settings(self) -> AccuracySettings {
        match self {
            AccuracyMode::Liberal => AccuracySettings {
                reltol: 1e-3,
                abstol: 1e-6,
                vntol: 1e-6,
                max_iterations: 50,
            },
            AccuracyMode::Moderate => AccuracySettings {
                reltol: 1e-6,
                abstol: 1e-9,
                vntol: 1e-9,
                max_iterations: 200,
            },
            AccuracyMode::Conservative => AccuracySettings {
                reltol: 1e-9,
                abstol: 1e-12,
                vntol: 1e-12,
                max_iterations: 500,
            },
        }
    }
}

impl std::fmt::Display for AccuracyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Tolerances and iteration cap behind one [`AccuracyMode`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AccuracySettings {
    /// Relative tolerance on every unknown.
    pub reltol: f64,
    /// Absolute tolerance on branch currents (A).
    pub abstol: f64,
    /// Absolute tolerance on node voltages (V).
    pub vntol: f64,
    /// Maximum Newton iterations of one solve.
    pub max_iterations: usize,
}

impl AccuracySettings {
    /// Whether a Newton step of `delta` on an unknown now worth `value` is
    /// converged. `is_voltage` selects `vntol` over `abstol`.
    pub fn converged(&self, delta: f64, value: f64, is_voltage: bool) -> bool {
        let absolute = if is_voltage { self.vntol } else { self.abstol };
        let scale = absolute + self.reltol * value.abs();
        // A non-finite step or scale never converges: without this guard
        // an overflowing iterate satisfies `inf <= inf` and passes.
        delta.is_finite() && scale.is_finite() && delta <= scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_named_parsed_and_ordered_from_loose_to_tight() {
        assert_eq!(AccuracyMode::default(), AccuracyMode::Moderate);
        for mode in AccuracyMode::ALL {
            assert_eq!(AccuracyMode::parse(mode.name()), Some(mode));
            assert_eq!(mode.to_string(), mode.name());
        }
        assert_eq!(AccuracyMode::parse("fast"), None);

        let liberal = AccuracyMode::Liberal.settings();
        let moderate = AccuracyMode::Moderate.settings();
        let conservative = AccuracyMode::Conservative.settings();
        assert!(liberal.reltol > moderate.reltol && moderate.reltol > conservative.reltol);
        assert!(liberal.abstol > moderate.abstol && moderate.abstol > conservative.abstol);
        assert!(liberal.vntol > moderate.vntol && moderate.vntol > conservative.vntol);
        assert!(
            liberal.max_iterations < moderate.max_iterations
                && moderate.max_iterations < conservative.max_iterations
        );
    }

    #[test]
    fn convergence_uses_the_row_tolerance() {
        let settings = AccuracyMode::Moderate.settings();
        // 1e-9 absolute floor for voltages and currents.
        assert!(settings.converged(1e-9, 0.0, true));
        assert!(!settings.converged(2e-9, 0.0, true));
        // Relative term dominates for large values.
        assert!(settings.converged(1e-3, 1e3, true));
        assert!(!settings.converged(2e-3, 1e3, true));
        // The conservative mode rejects what the liberal one accepts.
        let liberal = AccuracyMode::Liberal.settings();
        let conservative = AccuracyMode::Conservative.settings();
        assert!(liberal.converged(1e-4, 1.0, true));
        assert!(!conservative.converged(1e-4, 1.0, true));
    }
}
