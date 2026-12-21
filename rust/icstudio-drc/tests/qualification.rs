//! The open-PDK qualification corpus through the DRC engine: every case
//! produces exactly its recorded per-rule violation counts, deterministically.

use std::collections::BTreeMap;

use icstudio_drc::{RuleDeck, run};
use icstudio_pdk::qualification::qualification_corpus;

#[test]
fn qualification_corpus_drc_counts_match() {
    let corpus = qualification_corpus();
    assert!(corpus.len() >= 3);
    for case in &corpus {
        let deck = RuleDeck::compile(&case.drc_deck)
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));
        let report =
            run(&case.layout, &deck).unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));

        // One count per declared rule, zero included.
        let mut counts: BTreeMap<String, usize> = deck
            .rules
            .iter()
            .map(|rule| (rule.name.clone(), 0))
            .collect();
        for violation in &report.violations {
            *counts
                .get_mut(&violation.rule)
                .unwrap_or_else(|| panic!("{}: undeclared rule {}", case.name, violation.rule)) +=
                1;
        }
        assert_eq!(counts, case.expected_drc_violations, "{}", case.name);

        // Deterministic: the same input produces the same report.
        assert_eq!(
            run(&case.layout, &deck).unwrap(),
            report,
            "{} is not deterministic",
            case.name
        );
    }
}
