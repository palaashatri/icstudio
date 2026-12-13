//! The qualification corpus is deterministic, every case is a valid layout
//! with a complete expectation record, and the deck texts are consistent with
//! the recorded per-rule counts.

use std::collections::BTreeSet;

use icstudio_pdk::qualification::qualification_corpus;

#[test]
fn corpus_is_deterministic_and_every_case_has_an_expected_record() {
    let first = qualification_corpus();
    let second = qualification_corpus();
    assert_eq!(first, second, "the corpus is deterministic");
    assert!(first.len() >= 3);

    let names: BTreeSet<&str> = first.iter().map(|case| case.name.as_str()).collect();
    assert_eq!(names.len(), first.len(), "case names are unique");

    for case in &first {
        case.layout
            .validate()
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));

        assert!(case.drc_deck.starts_with("ICSTUDIO_DRC\t1\n"));
        assert!(case.lvs_deck.starts_with("ICSTUDIO_LVS\t1\n"));
        assert!(case.pex_deck.starts_with("ICSTUDIO_PEX\t1\n"));

        // Every declared DRC rule has exactly one expected record, including
        // the rules expected to stay clean.
        let rules: BTreeSet<&str> = case
            .drc_deck
            .lines()
            .filter_map(|line| line.strip_prefix("rule\t"))
            .filter_map(|rest| rest.split('\t').next())
            .collect();
        let expected: BTreeSet<&str> = case
            .expected_drc_violations
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(rules, expected, "{}", case.name);
    }
}

#[test]
fn corpus_covers_clean_and_dirty_outcomes() {
    let corpus = qualification_corpus();
    assert!(
        corpus.iter().any(|case| case
            .expected_drc_violations
            .values()
            .any(|count| *count > 0)),
        "at least one seeded DRC case"
    );
    assert!(corpus.iter().any(|case| case.expected_lvs_matched));
    assert!(corpus.iter().any(|case| !case.expected_lvs_matched));
    assert!(corpus.iter().all(|case| case.expected_pex_nets > 0));
}
