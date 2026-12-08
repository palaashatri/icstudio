//! Check registry: one entry per audited engine family.
//!
//! Each `CheckFn` is a plain function returning a [`Check`]; the registry is
//! the audited list and the audit sorts by engine then name.

use crate::Check;

pub mod coupled;
pub mod drc;
pub mod e2e;
pub mod em3d;
pub mod emir;
pub mod experiment;
pub mod lvs;
pub mod mcp;
pub mod models;
pub mod pex;
pub mod photonics;
pub mod spice;
pub mod thermal;

/// A check entry point.
pub type CheckFn = fn() -> Check;

/// Every parity check, in declaration order.
pub fn registry() -> Vec<CheckFn> {
    vec![
        spice::divider,
        spice::rc_step,
        spice::rlc_resonance_q,
        spice::diode_kcl,
        spice::inverter_switching,
        spice::current_mirror,
        drc::clean_corpus,
        drc::seeded_min_width,
        drc::seeded_min_spacing,
        drc::seeded_enclosure,
        lvs::inverter_matched,
        lvs::seeded_mutation_detected,
        pex::wire_resistance,
        pex::wire_capacitance,
        pex::coupling,
        pex::back_annotated_net,
        emir::exact_ir_drop,
        emir::kcl_at_interior_nodes,
        thermal::slab_resistance,
        photonics::slab_cutoff_v_pi_over_2,
        photonics::ring_free_spectral_range,
        em3d::one_dimensional_wave_impedance,
        models::square_law_limit,
        experiment::monte_carlo_reproducibility,
        mcp::compatibility,
        mcp::authorization,
        mcp::injection_resistance,
        mcp::transcript_replay,
        // M6 coupled demonstrations: each drives several engines end to end.
        coupled::electrothermal,
        coupled::ams_bridge,
        coupled::post_layout_rf,
        coupled::em_extracted_passive,
    ]
}

/// Runs `body`, turning an engine error into a failed check.
pub(crate) fn guard(
    engine: &str,
    name: &str,
    body: impl FnOnce() -> Result<Check, String>,
) -> Check {
    match body() {
        Ok(check) => check,
        Err(error) => Check::engine_error(engine, name, error),
    }
}
