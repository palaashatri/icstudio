//! The open-PDK qualification corpus through the LVS engine: every case
//! produces exactly its recorded match flag against the corpus inverter
//! netlist, deterministically.

use icstudio_lvs::{RuleDeck, run};
use icstudio_netlist::SpiceParser;
use icstudio_pdk::qualification::qualification_corpus;

/// The inverter the corpus layouts are built from: one shared gate, one
/// NMOS, one PMOS, and 100x10 DBU channels.
const INVERTER_SPICE: &str = "ICStudio qualification inverter\n\
.subckt inv in out vdd vss\n\
MP out in vdd vdd pmos w=100n l=10n\n\
MN out in vss vss nmos w=100n l=10n\n\
.ends inv\n";

#[test]
fn qualification_corpus_lvs_match_flags_match() {
    let netlist = SpiceParser::parse(INVERTER_SPICE).expect("corpus inverter netlist is valid");
    let corpus = qualification_corpus();
    assert!(corpus.len() >= 3);
    for case in &corpus {
        let deck = RuleDeck::compile(&case.lvs_deck)
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));
        let report = run(&case.layout, &netlist, &deck)
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));
        assert_eq!(
            report.matched, case.expected_lvs_matched,
            "{}: {:?}",
            case.name, report.mismatches
        );

        // Deterministic: the same input produces the same report.
        assert_eq!(
            run(&case.layout, &netlist, &deck).unwrap(),
            report,
            "{} is not deterministic",
            case.name
        );
    }
}
