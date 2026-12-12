//! CDF-schema core (S5): `ParameterDef` types on `Schematic`, codec
//! v3, `Schematic::validate` rules, the pure
//! `validate_instance_parameters` validator, and the library
//! `SetParameterDef`/`RemoveParameterDef` patch operations.

use std::collections::BTreeMap;

use icstudio_schematic::{
    Instance, ParameterDef, ParameterType, PatchOp, Schematic, SchematicCodec, SchematicPatch,
    validate_instance_parameters,
};

fn def(name: &str, param_type: ParameterType) -> ParameterDef {
    ParameterDef {
        name: name.to_string(),
        param_type,
        values: Vec::new(),
        min: None,
        max: None,
        visible: true,
    }
}

fn ranged(
    name: &str,
    param_type: ParameterType,
    min: Option<&str>,
    max: Option<&str>,
) -> ParameterDef {
    ParameterDef {
        min: min.map(str::to_string),
        max: max.map(str::to_string),
        ..def(name, param_type)
    }
}

/// A master schematic declaring `w` (with the given definition, if
/// any) plus any extra definitions, all definitions declared.
fn make_master(defs: &[ParameterDef]) -> Schematic {
    let mut schematic = Schematic::new("master").unwrap();
    for def in defs {
        schematic = schematic.with_parameter(def.name.clone(), "1").unwrap();
    }
    for def in defs {
        schematic = schematic.with_parameter_def(def.clone()).unwrap();
    }
    schematic.validate().unwrap();
    schematic
}

fn instance_with(params: &[(&str, &str)]) -> Instance {
    let mut instance = Instance::subcircuit("X1", "master", vec!["a".to_string()]).unwrap();
    for (name, value) in params {
        instance = instance.with_parameter(*name, *value).unwrap();
    }
    instance
}

fn cell_with_defs() -> Schematic {
    let mut mode = def("mode", ParameterType::Enum);
    mode.values = vec!["fast".to_string(), "slow".to_string()];
    mode.visible = false;
    Schematic::new("cell")
        .unwrap()
        .with_revision(2)
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("mode", "fast")
        .unwrap()
        .with_parameter("n", "3")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_parameter("label", "hello")
        .unwrap()
        .with_parameter_def(ranged("w", ParameterType::Number, Some("1n"), Some("10u")))
        .unwrap()
        .with_parameter_def(ranged("n", ParameterType::Integer, Some("0"), Some("10")))
        .unwrap()
        .with_parameter_def(mode)
        .unwrap()
        .with_parameter_def(def("label", ParameterType::Token))
        .unwrap()
        .with_instance(
            Instance::subcircuit("X1", "sub", vec!["in".to_string(), "out".to_string()])
                .unwrap()
                .with_parameter("w", "2u")
                .unwrap(),
        )
        .unwrap()
        .with_position("X1", (100, 50))
        .unwrap()
}

const V3_TEXT: &str = "ICSTUDIO_SCHEMATIC\t3\n\
schematic\tcell\t2\n\
port\tin\n\
port\tout\n\
param\tlabel\thello\n\
param\tmode\tfast\n\
param\tn\t3\n\
param\tw\t1u\n\
instance\tX1\tsubckt:sub\tin,out\t\tw=2u\n\
paramdef\tw\tnumber\t1n\t10u\tvisible\n\
paramdef\tn\tinteger\t0\t10\tvisible\n\
paramdef\tmode\tenum\t-\t-\thidden\tfast\tslow\n\
paramdef\tlabel\ttoken\t-\t-\tvisible\n\
pos\tX1\t100\t50\n";

#[test]
fn parameter_type_text_round_trips() {
    for (kind, text) in [
        (ParameterType::Token, "token"),
        (ParameterType::Integer, "integer"),
        (ParameterType::Number, "number"),
        (ParameterType::Enum, "enum"),
    ] {
        assert_eq!(kind.text(), text);
        assert_eq!(ParameterType::parse(text).unwrap(), kind);
    }
    let error = ParameterType::parse("float").unwrap_err();
    assert!(error.0.contains("float"), "{error}");
}

#[test]
fn no_defs_serialize_byte_identical_v1_and_v2() {
    // v1: no graphical data, no definitions (golden bytes as before v3).
    let v1 = Schematic::new("s")
        .unwrap()
        .with_revision(3)
        .with_port("in")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "R1",
                icstudio_schematic::DeviceKind::Resistor,
                vec!["in".to_string(), "out".to_string()],
                "1k",
            )
            .unwrap(),
        )
        .unwrap();
    let v1_text = "ICSTUDIO_SCHEMATIC\t1\n\
schematic\ts\t3\n\
port\tin\n\
instance\tR1\tprimitive:resistor\tin,out\t1k\t\n";
    assert_eq!(SchematicCodec::serialize(&v1).unwrap(), v1_text);
    assert_eq!(SchematicCodec::deserialize(v1_text).unwrap(), v1);

    // v2: graphical data, still no definitions.
    let v2 = v1.clone().with_position("R1", (100, 50)).unwrap();
    let v2_text = "ICSTUDIO_SCHEMATIC\t2\n\
schematic\ts\t3\n\
port\tin\n\
instance\tR1\tprimitive:resistor\tin,out\t1k\t\n\
pos\tR1\t100\t50\n";
    assert_eq!(SchematicCodec::serialize(&v2).unwrap(), v2_text);
    assert_eq!(SchematicCodec::deserialize(v2_text).unwrap(), v2);
}

#[test]
fn v3_round_trips_all_def_types_byte_identically() {
    let schematic = cell_with_defs();
    schematic.validate().unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert_eq!(text, V3_TEXT);

    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    assert_eq!(decoded.parameter_defs().len(), 4);
    assert_eq!(
        decoded.parameter_def("w"),
        Some(&ranged("w", ParameterType::Number, Some("1n"), Some("10u")))
    );
    assert_eq!(
        decoded.parameter_def("mode").map(|d| d.values.clone()),
        Some(vec!["fast".to_string(), "slow".to_string()])
    );
    assert!(!decoded.parameter_def("mode").unwrap().visible);
    // Re-serializing the decoded v3 schematic is byte-stable.
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), V3_TEXT);
}

#[test]
fn v3_emitted_for_defs_without_graphical_data() {
    let schematic = Schematic::new("cell")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_parameter_def(ranged("w", ParameterType::Number, Some("1n"), None))
        .unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t3\n"), "{text}");
    assert!(
        text.contains("paramdef\tw\tnumber\t1n\t-\tvisible\n"),
        "{text}"
    );
    assert!(!text.contains("pos\t"), "{text}");
    assert_eq!(SchematicCodec::deserialize(&text).unwrap(), schematic);
}

#[test]
fn paramdef_records_in_v1_and_v2_files_are_rejected() {
    for version in ["1", "2"] {
        let text = format!(
            "ICSTUDIO_SCHEMATIC\t{version}\n\
schematic\tcell\t0\n\
param\tw\t1u\n\
paramdef\tw\tnumber\t-\t-\tvisible\n"
        );
        let error = SchematicCodec::deserialize(&text).unwrap_err();
        assert!(error.0.contains("line 4"), "{error}");
        assert!(error.0.contains("paramdef"), "{error}");
        assert!(error.0.contains("version 3"), "{error}");
    }
}

#[test]
fn paramdef_may_precede_its_param_record_via_deferred_application() {
    // Deferred like graphical records: the definition is collected
    // and applied once the declared parameter exists.
    let text = "ICSTUDIO_SCHEMATIC\t3\n\
schematic\tcell\t0\n\
paramdef\tw\tnumber\t1n\t-\tvisible\n\
param\tw\t1u\n";
    let decoded = SchematicCodec::deserialize(text).unwrap();
    assert_eq!(
        decoded.parameter_def("w"),
        Some(&ranged("w", ParameterType::Number, Some("1n"), None))
    );
    // Re-serialization is canonical (param record first).
    let canonical = SchematicCodec::serialize(&decoded).unwrap();
    assert_eq!(
        canonical,
        "ICSTUDIO_SCHEMATIC\t3\n\
schematic\tcell\t0\n\
param\tw\t1u\n\
paramdef\tw\tnumber\t1n\t-\tvisible\n"
    );
}

#[test]
fn malformed_paramdef_records_are_line_errors() {
    let cases = [
        // Unknown type.
        "ICSTUDIO_SCHEMATIC\t3\nschematic\tcell\t0\nparam\tw\t1u\nparamdef\tw\tfloat\t-\t-\tvisible\n",
        // Unknown visibility.
        "ICSTUDIO_SCHEMATIC\t3\nschematic\tcell\t0\nparam\tw\t1u\nparamdef\tw\tnumber\t-\t-\tshown\n",
        // Too few fields.
        "ICSTUDIO_SCHEMATIC\t3\nschematic\tcell\t0\nparam\tw\t1u\nparamdef\tw\tnumber\t-\n",
        // Duplicate definition.
        "ICSTUDIO_SCHEMATIC\t3\nschematic\tcell\t0\nparam\tw\t1u\n\
paramdef\tw\tnumber\t-\t-\tvisible\nparamdef\tw\tnumber\t-\t-\tvisible\n",
    ];
    for text in cases {
        let error = SchematicCodec::deserialize(text).unwrap_err();
        assert!(error.0.contains("line "), "{error} for {text:?}");
    }
    // A definition naming no declared parameter fails validation.
    let text = "ICSTUDIO_SCHEMATIC\t3\nschematic\tcell\t0\n\
paramdef\tghost\tnumber\t-\t-\tvisible\n";
    let error = SchematicCodec::deserialize(text).unwrap_err();
    assert!(error.0.contains("ghost"), "{error}");
    assert!(error.0.contains("declared"), "{error}");
}

#[test]
fn paramdef_backslash_value_round_trips_through_escaping() {
    let mut mode = def("mode", ParameterType::Enum);
    mode.values = vec!["a\\b".to_string(), "c".to_string()];
    let schematic = Schematic::new("cell")
        .unwrap()
        .with_parameter("mode", "a\\b")
        .unwrap()
        .with_parameter_def(mode)
        .unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(
        text.contains("paramdef\tmode\tenum\t-\t-\tvisible\ta\\\\b\tc\n"),
        "{text}"
    );
    assert_eq!(SchematicCodec::deserialize(&text).unwrap(), schematic);
}

fn validate_error(definition: ParameterDef, declared: bool) -> String {
    let mut schematic = Schematic::new("cell").unwrap();
    if declared {
        schematic = schematic
            .with_parameter(definition.name.clone(), "1")
            .unwrap();
    }
    schematic
        .with_parameter_def(definition)
        .unwrap()
        .validate()
        .unwrap_err()
        .0
}

#[test]
fn validate_rejects_unknown_name_and_duplicate_defs() {
    let error = validate_error(def("ghost", ParameterType::Token), false);
    assert!(error.contains("ghost"), "{error}");
    assert!(error.contains("declared"), "{error}");

    // Duplicate names are rejected by the builder (mirroring
    // with_parameter); validate() carries the same check defensively.
    let built = Schematic::new("cell")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_parameter_def(def("w", ParameterType::Number))
        .unwrap();
    let error = built
        .with_parameter_def(def("w", ParameterType::Token))
        .unwrap_err();
    assert!(error.0.contains("w"), "{error}");
    assert!(error.0.contains("already exists"), "{error}");
}

#[test]
fn validate_enum_rules() {
    // Empty values.
    let error = validate_error(def("mode", ParameterType::Enum), true);
    assert!(error.contains("mode"), "{error}");
    assert!(error.contains("at least one value"), "{error}");

    // Duplicate values.
    let mut dup = def("mode", ParameterType::Enum);
    dup.values = vec!["fast".to_string(), "slow".to_string(), "fast".to_string()];
    let error = validate_error(dup, true);
    assert!(error.contains("mode"), "{error}");
    assert!(error.contains("duplicate"), "{error}");
    assert!(error.contains("fast"), "{error}");

    // Values on a non-enum type.
    let mut tok = def("label", ParameterType::Token);
    tok.values = vec!["x".to_string()];
    let error = validate_error(tok, true);
    assert!(error.contains("label"), "{error}");
    assert!(error.contains("enum"), "{error}");
}

#[test]
fn validate_bound_rules() {
    // min > max, integer (parsed i64 comparison).
    let error = validate_error(
        ranged("n", ParameterType::Integer, Some("10"), Some("2")),
        true,
    );
    assert!(error.contains("n"), "{error}");
    assert!(error.contains("greater"), "{error}");

    // min > max, number (parsed SPICE comparison: 2k > 1k).
    let error = validate_error(
        ranged("w", ParameterType::Number, Some("2k"), Some("1k")),
        true,
    );
    assert!(error.contains("w"), "{error}");
    assert!(error.contains("greater"), "{error}");

    // Bounds on Token (and Enum) are rejected.
    let error = validate_error(ranged("label", ParameterType::Token, Some("a"), None), true);
    assert!(error.contains("label"), "{error}");
    assert!(error.contains("must not have min or max"), "{error}");

    let mut enum_def = def("mode", ParameterType::Enum);
    enum_def.values = vec!["fast".to_string()];
    enum_def.max = Some("slow".to_string());
    let error = validate_error(enum_def, true);
    assert!(error.contains("mode"), "{error}");
    assert!(error.contains("must not have min or max"), "{error}");

    // Integer bounds must be strict i64 decimals (no SPICE suffix).
    let error = validate_error(ranged("n", ParameterType::Integer, Some("1k"), None), true);
    assert!(error.contains("n"), "{error}");
    assert!(error.contains("1k"), "{error}");

    // Number bounds must be finite SPICE numbers.
    let error = validate_error(ranged("w", ParameterType::Number, Some("nope"), None), true);
    assert!(error.contains("w"), "{error}");
    assert!(error.contains("nope"), "{error}");
    let error = validate_error(ranged("w", ParameterType::Number, None, Some("inf")), true);
    assert!(error.contains("w"), "{error}");
    assert!(error.contains("finite"), "{error}");

    // Equal bounds and one-sided bounds are fine.
    for definition in [
        ranged("n", ParameterType::Integer, Some("5"), Some("5")),
        ranged("w", ParameterType::Number, Some("1k"), Some("1k")),
        ranged("w", ParameterType::Number, None, Some("10u")),
    ] {
        let mut schematic = Schematic::new("cell").unwrap();
        let name = definition.name.clone();
        schematic = schematic.with_parameter(name, "1").unwrap();
        schematic
            .with_parameter_def(definition)
            .unwrap()
            .validate()
            .unwrap();
    }
}

#[test]
fn validator_token_passthrough_includes_spice_values_and_param_refs() {
    let master = make_master(&[def("label", ParameterType::Token)]);
    for value in ["1k", "{w}", "pulse:1,2", "fast", "a=b"] {
        validate_instance_parameters(&instance_with(&[("label", value)]), &master).unwrap();
    }
}

#[test]
fn validator_integer_strict_and_range() {
    let master = make_master(&[ranged("n", ParameterType::Integer, Some("0"), Some("10"))]);
    for value in ["0", "10", "5", "007"] {
        validate_instance_parameters(&instance_with(&[("n", value)]), &master).unwrap();
    }
    for value in ["11", "-1"] {
        let error =
            validate_instance_parameters(&instance_with(&[("n", value)]), &master).unwrap_err();
        assert!(error.0.contains("X1"), "{error}");
        assert!(error.0.contains("n"), "{error}");
        assert!(
            error.0.contains("range") || error.0.contains("bound"),
            "{error}"
        );
    }
    // Strict i64 decimal: no suffixes, fractions, exponents, overflow.
    for value in ["1k", "1.0", "1e1", "9999999999999999999999"] {
        let error =
            validate_instance_parameters(&instance_with(&[("n", value)]), &master).unwrap_err();
        assert!(error.0.contains("X1"), "{error}");
        assert!(error.0.contains("integer"), "{error}");
    }
}

#[test]
fn validator_number_suffixes_and_range() {
    // Each (value, min, max) case pins one SPICE suffix scale: the
    // same cases as icstudio-spice's parse_spice_value tests,
    // exercised through range membership here.
    let cases: &[(&str, &str, &str)] = &[
        ("1k", "999", "1001"),
        ("1kohm", "999", "1001"),
        ("1kHz", "999", "1001"),
        ("2.5u", "2u", "3u"),
        ("2um", "1u", "3u"),
        ("150nm", "149n", "151n"),
        ("1e-9", "1n", "2n"),
        ("3", "2", "4"),
        ("1.8V", "1", "2"),
        ("10ohm", "9", "11"),
        ("1mil", "25u", "26u"),
        ("1meg", "999k", "1001k"),
    ];
    for (value, min, max) in cases {
        let master = make_master(&[ranged("w", ParameterType::Number, Some(min), Some(max))]);
        validate_instance_parameters(&instance_with(&[("w", value)]), &master)
            .unwrap_or_else(|error| panic!("{value} in [{min}, {max}]: {error}"));
    }
    // `m` is milli, not mega: 10m = 0.01 sits in [0, 1] but not [1, 100].
    let milli = make_master(&[ranged("w", ParameterType::Number, Some("0"), Some("1"))]);
    validate_instance_parameters(&instance_with(&[("w", "10m")]), &milli).unwrap();
    let not_milli = make_master(&[ranged("w", ParameterType::Number, Some("1"), Some("100"))]);
    assert!(validate_instance_parameters(&instance_with(&[("w", "10m")]), &not_milli).is_err());

    // Bounds themselves carry suffixes and compare parsed.
    let master = make_master(&[ranged("w", ParameterType::Number, Some("1k"), Some("2k"))]);
    validate_instance_parameters(&instance_with(&[("w", "1500")]), &master).unwrap();
    let error = validate_instance_parameters(&instance_with(&[("w", "999")]), &master).unwrap_err();
    assert!(error.0.contains("X1"), "{error}");
    assert!(error.0.contains("w"), "{error}");
    assert!(error.0.contains("1k"), "{error}");
    assert!(validate_instance_parameters(&instance_with(&[("w", "3k")]), &master).is_err());

    // Non-numbers and non-finite values are rejected by name.
    for value in ["nope", "inf", "NaN"] {
        let error =
            validate_instance_parameters(&instance_with(&[("w", value)]), &master).unwrap_err();
        assert!(error.0.contains("X1"), "{error}");
        assert!(error.0.contains("w"), "{error}");
        assert!(error.0.contains("number"), "{error}");
    }
}

#[test]
fn validator_enum_and_hidden_defs() {
    let mut mode = def("mode", ParameterType::Enum);
    mode.values = vec!["fast".to_string(), "slow".to_string()];
    mode.visible = false;
    let master = make_master(&[mode]);
    validate_instance_parameters(&instance_with(&[("mode", "fast")]), &master).unwrap();
    let error =
        validate_instance_parameters(&instance_with(&[("mode", "medium")]), &master).unwrap_err();
    assert!(error.0.contains("X1"), "{error}");
    assert!(error.0.contains("mode"), "{error}");
    assert!(error.0.contains("fast"), "{error}");
    assert!(error.0.contains("slow"), "{error}");

    // Hidden numeric definitions are still range-checked.
    let mut hidden = ranged("n", ParameterType::Integer, Some("0"), Some("10"));
    hidden.visible = false;
    let hidden_master = make_master(&[hidden]);
    assert!(validate_instance_parameters(&instance_with(&[("n", "99")]), &hidden_master).is_err());
}

#[test]
fn validator_undefined_parameters_pass_through() {
    let master = make_master(&[ranged("w", ParameterType::Number, Some("1n"), Some("10u"))]);
    // No definition for `other`: untouched, whatever the token.
    validate_instance_parameters(&instance_with(&[("other", "banana")]), &master).unwrap();
    validate_instance_parameters(&instance_with(&[("other", "1k"), ("w", "2u")]), &master).unwrap();
    // One bad defined parameter among good ones is named.
    let error = validate_instance_parameters(
        &instance_with(&[("other", "banana"), ("w", "99u")]),
        &master,
    )
    .unwrap_err();
    assert!(error.0.contains("w"), "{error}");
}

#[test]
fn overridden_parameters_preserve_defs() {
    let original = cell_with_defs();
    let overrides: BTreeMap<String, String> =
        [("w".to_string(), "5u".to_string())].into_iter().collect();
    let overridden = original.with_overridden_parameters(&overrides).unwrap();
    assert_eq!(
        overridden.parameters().get("w").map(String::as_str),
        Some("5u")
    );
    // Regression: the rebuild path must copy the definitions, not
    // silently drop them.
    assert_eq!(overridden.parameter_defs(), original.parameter_defs());
    let text = SchematicCodec::serialize(&overridden).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t3\n"), "{text}");
}

#[test]
fn patch_set_and_remove_parameter_def() {
    let base = Schematic::new("cell")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap();

    // Set inserts; serialization becomes v3.
    let patch = SchematicPatch::new(vec![
        PatchOp::set_parameter_def(ranged("w", ParameterType::Number, Some("1n"), Some("10u")))
            .unwrap(),
    ]);
    assert_eq!(patch.describe(), "1 operations: set_parameter_def x1");
    let set = patch.apply(&base).unwrap();
    assert_eq!(
        set.parameter_def("w"),
        Some(&ranged("w", ParameterType::Number, Some("1n"), Some("10u")))
    );
    assert!(
        SchematicCodec::serialize(&set)
            .unwrap()
            .starts_with("ICSTUDIO_SCHEMATIC\t3\n")
    );

    // Set replaces by name rather than duplicating.
    let replacement = SchematicPatch::new(vec![
        PatchOp::set_parameter_def(def("w", ParameterType::Token)).unwrap(),
    ])
    .apply(&set)
    .unwrap();
    assert_eq!(replacement.parameter_defs().len(), 1);
    assert_eq!(
        replacement.parameter_def("w").unwrap().param_type,
        ParameterType::Token
    );

    // Remove deletes the definition (and only the definition); the
    // schematic returns to byte-identical v1 serialization.
    let removed = SchematicPatch::new(vec![PatchOp::remove_parameter_def("w").unwrap()])
        .apply(&set)
        .unwrap();
    assert!(removed.parameter_defs().is_empty());
    assert_eq!(
        removed.parameters().get("w").map(String::as_str),
        Some("1u")
    );
    assert_eq!(
        SchematicCodec::serialize(&removed).unwrap(),
        SchematicCodec::serialize(&base).unwrap()
    );

    // Removing a missing definition errors, discarding the patch.
    let patch = SchematicPatch::new(vec![
        PatchOp::set_parameter_def(def("w", ParameterType::Token)).unwrap(),
        PatchOp::remove_parameter_def("ghost").unwrap(),
    ]);
    let error = patch.apply(&base).unwrap_err();
    assert!(error.0.contains("ghost"), "{error}");
    assert!(base.parameter_defs().is_empty());

    // A definition for an undeclared parameter fails the whole
    // patch at re-validation.
    let patch = SchematicPatch::new(vec![
        PatchOp::set_parameter_def(def("ghost", ParameterType::Token)).unwrap(),
    ]);
    let error = patch.apply(&base).unwrap_err();
    assert!(error.0.contains("ghost"), "{error}");
}
