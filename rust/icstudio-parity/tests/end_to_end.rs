//! M8 release gate: the full schematic-to-GDS flow reproducible from a clean
//! environment.
//!
//! Runs the flow in two fresh temporary directories (project creation,
//! schematic and layout stores, simulation, DRC/LVS/PEX, thermal/reliability/
//! EM, tapeout package and verify) and requires byte-identical tapeout
//! manifests. The witness of the recorded run lives in
//! `.project/validation/end-to-end-flow.toml`; it is evidence from one
//! environment, not a cross-platform byte-identity claim, so it is not
//! re-asserted here (the solver reports carry full-precision numbers).

use icstudio_parity::checks::e2e::{run_flow_twice, schematic_to_gds_flow};

#[test]
fn schematic_to_gds_flow_is_reproducible() {
    let (first, second) = run_flow_twice().expect("the flow runs twice");

    // Tapeout gates.
    assert!(first.ready, "{first:?}");
    assert!(first.all_hashes_match, "{first:?}");
    assert!(first.drc_clean, "{first:?}");
    assert!(first.lvs_gate_matched, "{first:?}");
    assert!(first.gds_round_trip, "{first:?}");

    // Upstream solver outcomes.
    assert_eq!(first.drc_violations, 0, "{first:?}");
    assert!(first.lvs_matched, "{first:?}");
    assert!(first.lvs_matched_devices >= 2, "{first:?}");
    assert!(first.pex_nets > 0, "{first:?}");
    assert!(first.simulation_run.starts_with("inv-op-"), "{first:?}");

    // Two clean directories, one manifest.
    assert_eq!(first.manifest, second.manifest);
    assert_eq!(first.manifest_sha256, second.manifest_sha256);

    // The parity-check form of the same flow passes too (it is kept out of
    // the registry so the recorded benchmark baseline stays valid).
    let check = schematic_to_gds_flow();
    assert!(check.passed, "{}: {}", check.name, check.detail);
    assert_eq!(check.measured, 9.0, "{}", check.detail);
}
