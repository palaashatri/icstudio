//! CDL and Spectre subset interop: round trips through the structural IR,
//! global nets, parameter preservation, and malformed-input diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_netlist::{
    CdlParser, CdlWriter, DeviceKind, SpectreParser, SpectreWriter, SpiceWriter, parse_cdl,
    parse_spectre,
};

const CDL_INVERTER: &str = "*.GLOBAL vdd vss\n\
*.SUBCKT inv in out vdd vss\n\
M1 out in vdd vdd pmos l=0.15u w=2u\n\
M2 out in vss vss nmos l=0.15u w=1u\n\
*.ENDS inv\n";

#[test]
fn cdl_inverter_round_trips_to_identical_canonical_text() {
    let netlist = CdlParser::parse(CDL_INVERTER).unwrap();
    assert_eq!(netlist.top(), "inv");
    assert_eq!(
        netlist.globals(),
        &BTreeSet::from(["vdd".to_string(), "vss".to_string()])
    );
    let circuit = netlist.circuits().get("inv").unwrap();
    assert_eq!(circuit.ports(), ["in", "out", "vdd", "vss"]);
    let m1 = circuit.instances().get("M1").unwrap();
    assert_eq!(m1.kind, DeviceKind::Mosfet);
    assert_eq!(m1.terminals, ["out", "in", "vdd", "vdd"]);
    assert_eq!(m1.model_or_value, "pmos");
    assert_eq!(
        m1.parameters,
        BTreeMap::from([
            ("l".to_string(), "0.15u".to_string()),
            ("w".to_string(), "2u".to_string()),
        ])
    );

    // IR -> CDL is byte-identical to the canonical input, and reparsing the
    // writer output reproduces the same IR (including source lines).
    let written = CdlWriter::canonical_text(&netlist).unwrap();
    assert_eq!(written, CDL_INVERTER);
    let reparsed = icstudio_netlist::cdl::parse(&written).unwrap();
    assert_eq!(reparsed, netlist);
    assert_eq!(CdlWriter::canonical_text(&reparsed).unwrap(), written);
    // The module-level alias agrees with the struct parser.
    assert_eq!(parse_cdl(CDL_INVERTER).unwrap(), netlist);
}

#[test]
fn cdl_comments_params_and_sorted_canonical_order() {
    let input = "* starter comment\n\
*.SUBCKT rc in out vss $ the ports\n\
*.PARAM rval=1k aval=2\n\
R1 in out 1k\n\
C1 out vss 1p $ load cap\n\
* trailing comment\n\
*.ENDS rc\n";
    let netlist = CdlParser::parse(input).unwrap();
    assert_eq!(netlist.title(), "starter comment");
    let circuit = netlist.circuits().get("rc").unwrap();
    assert_eq!(
        circuit.parameters(),
        &BTreeMap::from([
            ("aval".to_string(), "2".to_string()),
            ("rval".to_string(), "1k".to_string()),
        ])
    );
    assert_eq!(
        circuit.instances().get("R1").unwrap().kind,
        DeviceKind::Resistor
    );
    assert_eq!(
        circuit.instances().get("C1").unwrap().kind,
        DeviceKind::Capacitor
    );

    let expected = "* starter comment\n\
*.SUBCKT rc in out vss\n\
*.PARAM aval=2 rval=1k\n\
C1 out vss 1p\n\
R1 in out 1k\n\
*.ENDS rc\n";
    let written = CdlWriter::canonical_text(&netlist).unwrap();
    assert_eq!(written, expected);
    // Canonical text is a fixed point of parse+write.
    let reparsed = CdlParser::parse(&written).unwrap();
    assert_eq!(CdlWriter::canonical_text(&reparsed).unwrap(), expected);
}

#[test]
fn cdl_global_nets_accumulate_and_need_not_be_ports() {
    let input = "*.GLOBAL vdd\n\
*.GLOBAL vss\n\
*.SUBCKT top in out\n\
M1 out in vdd vdd pmos w=1u\n\
M2 out in vss vss nmos w=1u\n\
*.ENDS top\n";
    let netlist = CdlParser::parse(input).unwrap();
    assert_eq!(
        netlist.globals(),
        &BTreeSet::from(["vdd".to_string(), "vss".to_string()])
    );
    let circuit = netlist.circuits().get("top").unwrap();
    assert_eq!(circuit.ports(), ["in", "out"]);
    assert!(circuit.nets().contains("vdd"));
    assert!(circuit.nets().contains("vss"));

    let expected = "*.GLOBAL vdd vss\n\
*.SUBCKT top in out\n\
M1 out in vdd vdd pmos w=1u\n\
M2 out in vss vss nmos w=1u\n\
*.ENDS top\n";
    assert_eq!(CdlWriter::canonical_text(&netlist).unwrap(), expected);
}

#[test]
fn cdl_writer_sorts_circuits_and_instances() {
    let input = "*.SUBCKT zeta a b\n\
R2 a b 2k\n\
R1 a b 1k\n\
*.ENDS zeta\n\
*.SUBCKT alpha a b\n\
R1 a b 3k\n\
*.ENDS alpha\n";
    let netlist = CdlParser::parse(input).unwrap();
    assert_eq!(netlist.top(), "zeta");
    let written = CdlWriter::canonical_text(&netlist).unwrap();
    let alpha = written.find("*.SUBCKT alpha").unwrap();
    let zeta = written.find("*.SUBCKT zeta").unwrap();
    assert!(alpha < zeta, "{written}");
    assert!(written.find("R1 a b 1k").unwrap() < written.find("R2 a b 2k").unwrap());
}

#[test]
fn cdl_subcircuit_instance_with_parameters_and_continuation() {
    let input = "*.SUBCKT top a b vdd vss\n\
X1 a b inv w=2\n\
M1 b a vdd vdd pmos w=2u\n\
+ l=0.15u\n\
*.ENDS top\n";
    let netlist = CdlParser::parse(input).unwrap();
    let circuit = netlist.circuits().get("top").unwrap();
    let x1 = circuit.instances().get("X1").unwrap();
    assert_eq!(x1.kind, DeviceKind::Subcircuit);
    assert_eq!(x1.terminals, ["a", "b"]);
    assert_eq!(x1.model_or_value, "inv");
    assert_eq!(x1.parameters.get("w").unwrap(), "2");

    let m1 = circuit.instances().get("M1").unwrap();
    assert_eq!(m1.source_line, 3);
    assert_eq!(
        m1.parameters,
        BTreeMap::from([
            ("l".to_string(), "0.15u".to_string()),
            ("w".to_string(), "2u".to_string()),
        ])
    );
    let written = CdlWriter::canonical_text(&netlist).unwrap();
    assert!(written.contains("X1 a b inv w=2\n"), "{written}");
    assert!(
        written.contains("M1 b a vdd vdd pmos l=0.15u w=2u\n"),
        "{written}"
    );
}

const SPECTRE_INVERTER: &str = "// CMOS inverter\n\
/* a block comment\n\
   spanning two lines */\n\
subckt inv (in out vdd vss)\n\
parameters w=1u l=0.15u\n\
M1 (out in vdd vdd) pmos w=2u l=0.15u // pull-up\n\
M2 (out in vss vss) nmos w=1u l=0.15u\n\
ends inv\n";

#[test]
fn spectre_inverter_lowers_to_canonical_spice() {
    let netlist = SpectreParser::parse(SPECTRE_INVERTER).unwrap();
    assert_eq!(netlist.title(), "CMOS inverter");
    assert_eq!(netlist.top(), "inv");
    let circuit = netlist.circuits().get("inv").unwrap();
    assert_eq!(circuit.ports(), ["in", "out", "vdd", "vss"]);
    assert_eq!(
        circuit.parameters(),
        &BTreeMap::from([
            ("l".to_string(), "0.15u".to_string()),
            ("w".to_string(), "1u".to_string()),
        ])
    );
    let m2 = circuit.instances().get("M2").unwrap();
    assert_eq!(m2.kind, DeviceKind::Mosfet);
    assert_eq!(m2.model_or_value, "nmos");
    assert_eq!(m2.parameters.get("w").unwrap(), "1u");

    let expected_spice = "* CMOS inverter\n\
.subckt inv in out vdd vss\n\
.param l=0.15u w=1u\n\
M1 out in vdd vdd pmos l=0.15u w=2u ; kind=mosfet\n\
M2 out in vss vss nmos l=0.15u w=1u ; kind=mosfet\n\
.ends inv\n";
    assert_eq!(
        SpiceWriter::canonical_text(&netlist).unwrap(),
        expected_spice
    );
    assert_eq!(parse_spectre(SPECTRE_INVERTER).unwrap(), netlist);
}

#[test]
fn spectre_writer_round_trips_through_spectre_reader() {
    let netlist = SpectreParser::parse(SPECTRE_INVERTER).unwrap();
    let expected = "// CMOS inverter\n\
subckt inv (in out vdd vss)\n\
parameters l=0.15u w=1u\n\
M1 (out in vdd vdd) pmos l=0.15u w=2u\n\
M2 (out in vss vss) nmos l=0.15u w=1u\n\
ends inv\n";
    let written = SpectreWriter::canonical_text(&netlist).unwrap();
    assert_eq!(written, expected);
    let reparsed = icstudio_netlist::spectre::parse(&written).unwrap();
    assert_eq!(SpectreWriter::canonical_text(&reparsed).unwrap(), expected);
}

#[test]
fn spectre_globals_simulator_line_and_primitive_kinds() {
    let input = "simulator lang=spectre insensitive=yes\n\
global vdd vss\n\
subckt top (a b)\n\
R1 (a b) resistor r=1k\n\
C1 (b vss) capacitor c=1p\n\
X1 (a b) inv\n\
V1 (a vss) vsource dc=1.8\n\
ends top\n";
    let netlist = SpectreParser::parse(input).unwrap();
    assert_eq!(
        netlist.globals(),
        &BTreeSet::from(["vdd".to_string(), "vss".to_string()])
    );
    let circuit = netlist.circuits().get("top").unwrap();
    let r1 = circuit.instances().get("R1").unwrap();
    assert_eq!(r1.kind, DeviceKind::Resistor);
    assert_eq!(r1.model_or_value, "resistor");
    assert_eq!(r1.parameters.get("r").unwrap(), "1k");
    let c1 = circuit.instances().get("C1").unwrap();
    assert_eq!(c1.kind, DeviceKind::Capacitor);
    assert_eq!(c1.parameters.get("c").unwrap(), "1p");
    let x1 = circuit.instances().get("X1").unwrap();
    assert_eq!(x1.kind, DeviceKind::Subcircuit);
    assert_eq!(x1.model_or_value, "inv");
    let v1 = circuit.instances().get("V1").unwrap();
    assert_eq!(v1.kind, DeviceKind::VoltageSource);
    assert_eq!(v1.parameters.get("dc").unwrap(), "1.8");

    // The same IR writes out as CDL with the globals preserved.
    let expected_cdl = "*.GLOBAL vdd vss\n\
*.SUBCKT top a b\n\
C1 b vss capacitor c=1p\n\
R1 a b resistor r=1k\n\
V1 a vss vsource dc=1.8\n\
X1 a b inv\n\
*.ENDS top\n";
    assert_eq!(CdlWriter::canonical_text(&netlist).unwrap(), expected_cdl);
    let spectre = SpectreWriter::canonical_text(&netlist).unwrap();
    assert!(spectre.starts_with("global vdd vss\n"), "{spectre}");
}

#[test]
fn spectre_backslash_continuation_keeps_first_line_number() {
    let input = "subckt inv (in out vdd vss)\n\
M1 (out in vdd vdd) pmos \\\n\
  w=2u l=0.15u\n\
ends inv\n";
    let netlist = SpectreParser::parse(input).unwrap();
    let m1 = netlist
        .circuits()
        .get("inv")
        .unwrap()
        .instances()
        .get("M1")
        .unwrap();
    assert_eq!(m1.source_line, 2);
    assert_eq!(m1.parameters.get("w").unwrap(), "2u");
    assert_eq!(m1.parameters.get("l").unwrap(), "0.15u");
}

#[test]
fn cdl_malformed_inputs_name_the_line() {
    let unterminated = CdlParser::parse("*.SUBCKT inv a b\nM1 a b a a pmos\n").unwrap_err();
    assert!(
        unterminated.0.contains("unterminated CDL subckt 'inv'"),
        "{unterminated}"
    );
    assert!(
        unterminated.0.contains("started at line 1"),
        "{unterminated}"
    );
    assert!(unterminated.0.contains("missing *.ENDS"), "{unterminated}");

    let unknown = CdlParser::parse("*.SUBCKT bad a b\nQ1 a b c model\n*.ENDS bad\n").unwrap_err();
    assert!(
        unknown
            .0
            .contains("unsupported CDL device designator 'Q' at line 2"),
        "{unknown}"
    );

    let bad_literal =
        CdlParser::parse("*.SUBCKT inv a b\nM1 a b a a pmos W=\n*.ENDS inv\n").unwrap_err();
    assert!(
        bad_literal
            .0
            .contains("bad CDL literal in parameter 'W=' at line 2"),
        "{bad_literal}"
    );
    assert!(bad_literal.0.contains("empty value"), "{bad_literal}");

    let bare_param =
        CdlParser::parse("*.SUBCKT inv a b\nM1 a b a a pmos w2u\n*.ENDS inv\n").unwrap_err();
    assert!(
        bare_param
            .0
            .contains("invalid CDL parameter 'w2u' at line 2"),
        "{bare_param}"
    );

    let mismatched = CdlParser::parse("*.SUBCKT inv a b\n*.ENDS other\n").unwrap_err();
    assert!(
        mismatched
            .0
            .contains("'other' does not match *.SUBCKT 'inv' at line 2"),
        "{mismatched}"
    );

    let directive = CdlParser::parse("*.SUBCKT inv a b\n*.MODEL nmos\n*.ENDS inv\n").unwrap_err();
    assert!(
        directive
            .0
            .contains("unsupported CDL directive '*.MODEL' at line 2"),
        "{directive}"
    );

    let outside = CdlParser::parse("R1 a b 1k\n").unwrap_err();
    assert!(
        outside.0.contains("instance outside CDL subckt at line 1"),
        "{outside}"
    );

    let stray_ends = CdlParser::parse("*.ENDS\n").unwrap_err();
    assert!(
        stray_ends.0.contains("CDL *.ENDS without subckt at line 1"),
        "{stray_ends}"
    );
}

#[test]
fn spectre_malformed_inputs_name_the_line() {
    let unterminated = SpectreParser::parse("subckt inv (a b)\nM1 (a b a a) pmos\n").unwrap_err();
    assert!(
        unterminated.0.contains("unterminated Spectre subckt 'inv'"),
        "{unterminated}"
    );
    assert!(
        unterminated.0.contains("started at line 1"),
        "{unterminated}"
    );
    assert!(unterminated.0.contains("missing ends"), "{unterminated}");

    let unknown =
        SpectreParser::parse("subckt bad (a b)\nQ1 (a b c) model\nends bad\n").unwrap_err();
    assert!(
        unknown
            .0
            .contains("unsupported Spectre device designator 'Q' at line 2"),
        "{unknown}"
    );

    let bad_literal =
        SpectreParser::parse("subckt inv (a b)\nM1 (a b a a) pmos w=\nends inv\n").unwrap_err();
    assert!(
        bad_literal
            .0
            .contains("bad Spectre literal in parameter 'w=' at line 2"),
        "{bad_literal}"
    );
    assert!(bad_literal.0.contains("empty value"), "{bad_literal}");

    let block = SpectreParser::parse("/* open comment\nsubckt inv (a b)\n").unwrap_err();
    assert!(
        block
            .0
            .contains("unterminated Spectre block comment starting at line 1"),
        "{block}"
    );

    let missing_paren =
        SpectreParser::parse("subckt inv (a b)\nM1 (a b a a pmos\nends inv\n").unwrap_err();
    assert!(
        missing_paren
            .0
            .contains("Spectre instance 'M1' missing ')' at line 2"),
        "{missing_paren}"
    );

    let wrong_count =
        SpectreParser::parse("subckt top (a b)\nR1 (a) resistor r=1k\nends top\n").unwrap_err();
    assert!(
        wrong_count
            .0
            .contains("expects 2 terminals but got 1 at line 2"),
        "{wrong_count}"
    );

    let directive = SpectreParser::parse("subckt top (a b)\n.save\nends top\n").unwrap_err();
    assert!(
        directive
            .0
            .contains("unsupported Spectre directive '.save' at line 2"),
        "{directive}"
    );

    let outside = SpectreParser::parse("R1 (a b) resistor r=1k\n").unwrap_err();
    assert!(
        outside
            .0
            .contains("instance outside Spectre subckt at line 1"),
        "{outside}"
    );
}

#[test]
fn flattening_prefixes_inner_names_and_rejects_recursion_and_port_errors() {
    let netlist = icstudio_netlist::SpiceParser::parse(
        "t\n.subckt top a\nX1 a 0 pair\n.ends\n\
         .subckt pair p q\nR1 p mid 1k\nR2 mid q 1k\n.ends\n",
    )
    .unwrap();
    let flat = netlist.flatten().unwrap();
    let top = &flat.circuits()["top"];
    assert_eq!(top.instances()["X1.R1"].terminals, ["a", "X1.mid"]);
    assert_eq!(top.instances()["X1.R2"].terminals, ["X1.mid", "0"]);
    assert_eq!(flat.circuits().len(), 1);

    for (text, message) in [
        ("t\n.subckt top a b\nX1 a b top\n.ends\n", "nest deeper"),
        (
            "t\n.subckt top a\nX1 a a a one\n.ends\n.subckt one p\nR1 p 0 1k\n.ends\n",
            "has 1 ports",
        ),
    ] {
        let error = icstudio_netlist::SpiceParser::parse(text)
            .unwrap()
            .flatten()
            .unwrap_err();
        assert!(error.0.contains(message), "{error}");
    }
}

#[test]
fn flattening_refuses_merged_names_and_runaway_expansion() {
    let flatten = |text: &str| {
        icstudio_netlist::SpiceParser::parse(text)
            .unwrap()
            .flatten()
    };
    // `X1` with inner net `a.n` and `X1.a` with inner net `n` spell the same.
    let error = flatten(
        "t\n.subckt top a b\nX1 a a left\nX1.a b b right\n.ends\n\
         .subckt left p q\nR1 p a.n 1k\n.ends\n.subckt right p q\nR2 p n 1k\n.ends\n",
    )
    .unwrap_err();
    assert!(error.0.contains("'X1.a.n'"), "{error}");

    // Empty leaves emit no device, so only the call budget stops this.
    let mut text = String::from("t\n");
    for level in 0..30 {
        let next = level + 1;
        text += &format!(".subckt c{level} p q\nX1 p q c{next}\nX2 p q c{next}\n.ends\n");
    }
    text += ".subckt c30 p q\n.ends\n";
    let error = flatten(&text).unwrap_err();
    assert!(error.0.contains("subcircuit calls"), "{error}");
}
