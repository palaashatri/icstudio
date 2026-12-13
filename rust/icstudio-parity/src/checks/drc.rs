//! DRC parity checks: a clean corpus and one seeded layout per rule kind
//! (minimum width, minimum spacing, enclosure), counting the markers the
//! engine reports for each rule.

use crate::Check;
use crate::checks::guard;
use crate::fixtures::{rectangle, single_cell_layout};
use icstudio_drc::{RuleDeck, run};

const M1: u16 = 1;
const M2: u16 = 2;

fn deck(enclosure: i64) -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_DRC\t1\n\
layer\tM1\t{M1}\t0\n\
layer\tM2\t{M2}\t0\n\
rule\tW\tmin_width\tM1\t10\n\
rule\tS\tmin_spacing\tM1\tM1\t10\n\
rule\tE\tenclosure\tM2\tM1\t{enclosure}\n"
    ))
    .unwrap()
}

/// A deck with exactly one rule, so a seeded defect is the only marker.
fn single_rule_deck(rule: &str) -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_DRC\t1\nlayer\tM1\t{M1}\t0\nlayer\tM2\t{M2}\t0\n{rule}\n"
    ))
    .unwrap()
}

fn count(report: &icstudio_drc::DrcReport, rule: &str) -> usize {
    report
        .violations
        .iter()
        .filter(|violation| violation.rule == rule)
        .count()
}

/// A layout that satisfies every rule of [`deck`]: 100 x 100 M1 inside M2 with
/// exactly 10 DBU of margin on each side.
pub fn clean_corpus() -> Check {
    const ENGINE: &str = "drc";
    const NAME: &str = "clean_corpus";
    guard(ENGINE, NAME, || {
        let layout = single_cell_layout(
            "CLEAN",
            1e-9,
            vec![
                rectangle(M1, 0, 0, 100, 100),
                rectangle(M2, -10, -10, 110, 110),
            ],
        );
        let report = run(&layout, &deck(10)).map_err(|error| error.to_string())?;
        Ok(Check::absolute(
            ENGINE,
            NAME,
            0.0,
            report.violations.len() as f64,
            0.0,
            "width/spacing/enclosure deck over a compliant layout",
        ))
    })
}

/// One 5 x 100 M1 shape against a 10 DBU minimum width: exactly one marker.
pub fn seeded_min_width() -> Check {
    const ENGINE: &str = "drc";
    const NAME: &str = "seeded_min_width";
    guard(ENGINE, NAME, || {
        let layout = single_cell_layout("THIN", 1e-9, vec![rectangle(M1, 0, 0, 5, 100)]);
        let report = run(&layout, &single_rule_deck("rule\tW\tmin_width\tM1\t10"))
            .map_err(|error| error.to_string())?;
        let measured = count(&report, "W");
        Ok(Check::custom(
            ENGINE,
            NAME,
            1.0,
            measured as f64,
            0.0,
            measured == 1 && report.violations.len() == 1,
            "seeded 5 DBU-wide shape: exactly one min_width marker and no others",
        ))
    })
}

/// Two 10 x 100 M1 shapes 5 DBU apart against a 10 DBU spacing: one marker.
pub fn seeded_min_spacing() -> Check {
    const ENGINE: &str = "drc";
    const NAME: &str = "seeded_min_spacing";
    guard(ENGINE, NAME, || {
        let layout = single_cell_layout(
            "CLOSE",
            1e-9,
            vec![rectangle(M1, 0, 0, 10, 100), rectangle(M1, 15, 0, 25, 100)],
        );
        let report = run(
            &layout,
            &single_rule_deck("rule\tS\tmin_spacing\tM1\tM1\t10"),
        )
        .map_err(|error| error.to_string())?;
        let measured = count(&report, "S");
        Ok(Check::custom(
            ENGINE,
            NAME,
            1.0,
            measured as f64,
            0.0,
            measured == 1 && report.violations.len() == 1,
            "seeded 5 DBU edge-to-edge gap: exactly one min_spacing marker and no others",
        ))
    })
}

/// M1 inside M2 with a 10 DBU margin against a 20 DBU enclosure rule: one
/// marker.
pub fn seeded_enclosure() -> Check {
    const ENGINE: &str = "drc";
    const NAME: &str = "seeded_enclosure";
    guard(ENGINE, NAME, || {
        let layout = single_cell_layout(
            "UNDER",
            1e-9,
            vec![rectangle(M2, 0, 0, 100, 100), rectangle(M1, 10, 10, 90, 90)],
        );
        let report = run(&layout, &single_rule_deck("rule\tE\tenclosure\tM2\tM1\t20"))
            .map_err(|error| error.to_string())?;
        let measured = count(&report, "E");
        Ok(Check::custom(
            ENGINE,
            NAME,
            1.0,
            measured as f64,
            0.0,
            measured == 1 && report.violations.len() == 1,
            "seeded 10 DBU enclosure margin against a 20 DBU rule: exactly one enclosure marker",
        ))
    })
}
