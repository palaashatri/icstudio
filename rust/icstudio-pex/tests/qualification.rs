//! The open-PDK qualification corpus through the PEX engine: every case
//! extracts exactly its recorded number of nets, without label conflicts and
//! deterministically.

use icstudio_pdk::qualification::qualification_corpus;
use icstudio_pex::{PexRuleDeck, extract};

#[test]
fn qualification_corpus_pex_net_counts_match() {
    let corpus = qualification_corpus();
    assert!(corpus.len() >= 3);
    for case in &corpus {
        let deck = PexRuleDeck::compile(&case.pex_deck)
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));
        let result = extract(&case.layout, &deck)
            .unwrap_or_else(|error| panic!("{}: {}", case.name, error.0));
        assert_eq!(result.nets.len(), case.expected_pex_nets, "{}", case.name);
        assert!(
            result.conflicts.is_empty(),
            "{}: {:?}",
            case.name,
            result.conflicts
        );

        // Deterministic: the same input produces the same extraction.
        assert_eq!(
            extract(&case.layout, &deck).unwrap(),
            result,
            "{} is not deterministic",
            case.name
        );
    }
}
