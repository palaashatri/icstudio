//! Differential conformance vs the `rust-oracle` corpus recorded from the Java
//! M1 kernel (ADR-0001) and `schemas/project-v1.txt`. Clean-room: these fixtures
//! are recorded format contracts, not proprietary content.

use std::path::PathBuf;

use icstudio_project::{ObjectId, ProjectCodec, ProjectIds};

fn oracle(relative: &str) -> String {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("java/icstudio-conformance/src/test/resources/rust-oracle");
    std::fs::read_to_string(base.join(relative)).expect("read oracle fixture")
}

const ORACLE_PROJECT_ID: ObjectId = ObjectId::new(0x8edcffed14f32d0a, 0x3b5c7ce748f49995);

#[test]
fn base_decodes_and_reencodes_byte_identical() {
    let base = oracle("project/base.icst");
    let project = ProjectCodec::decode(&base).expect("decode base");
    assert_eq!(project.name, "oracle-demo");
    assert_eq!(project.id, ORACLE_PROJECT_ID);
    assert_eq!(project.revision.0, 0);
    assert!(project.libraries.is_empty());
    assert_eq!(ProjectCodec::encode(&project), base);
}

#[test]
fn expected_final_decodes_and_reencodes_byte_identical() {
    let expected = oracle("project/expected-final.icst");
    let project = ProjectCodec::decode(&expected).expect("decode expected-final");
    assert_eq!(project.revision.0, 8);
    assert_eq!(ProjectCodec::encode(&project), expected);

    let snap = project.snapshot();
    assert_eq!(
        snap.summary_json(),
        "{\"schemaVersion\":1,\"projectId\":\"8edcffed14f32d0a3b5c7ce748f49995\",\"name\":\"oracle-demo\",\"revision\":8,\"libraries\":2,\"cells\":3,\"views\":3}"
    );
    let c = snap.hierarchy_counts();
    assert_eq!((c.libraries, c.cells, c.views), (2, 3, 3));
}

/// Java `ProjectIds.derive` outputs, as recorded in `expected-final.icst`.
#[test]
fn project_ids_match_java_fnv1a_derivation() {
    let project = ProjectCodec::decode(&oracle("project/base.icst")).unwrap();

    let analog = ProjectIds::derive(project.id, "library/analog").to_hex();
    assert_eq!(analog, "34fbe9c2a0cda9921e7cfc45227b71e1");

    let analog_id = ObjectId::parse_hex(&analog).unwrap();
    let inverter = ProjectIds::derive(analog_id, "cell/inverter").to_hex();
    assert_eq!(inverter, "6f8e78980f670d152c7829dd35204834");

    let inverter_id = ObjectId::parse_hex(&inverter).unwrap();
    let schematic = ProjectIds::derive(inverter_id, "view/schematic/schematic").to_hex();
    assert_eq!(schematic, "2564bddb649e9612b3afe2a6b88dc9bd");
}

/// Rebuild `expected-final` from `base` using `Project` editing ops; byte-identical
/// ordering + derived ids + revision handling.
#[test]
fn editing_ops_reproduce_expected_final_modulo_revision() {
    let base = ProjectCodec::decode(&oracle("project/base.icst")).unwrap();
    let expected = ProjectCodec::decode(&oracle("project/expected-final.icst")).unwrap();

    let p = base
        .with_library_added("analog")
        .unwrap()
        .with_library_added("digital")
        .unwrap()
        .with_cell_added("analog", "buffer")
        .unwrap()
        .with_cell_added("analog", "inverter")
        .unwrap()
        .with_view_added("analog", "inverter", "schematic", "schematic")
        .unwrap()
        .with_view_added("analog", "inverter", "symbol", "symbol")
        .unwrap()
        .with_cell_added("digital", "nand2")
        .unwrap()
        .with_view_added("digital", "nand2", "layout", "layout")
        .unwrap()
        .with_revision(expected.revision);

    assert_eq!(p, expected, "structure + ids match; ordering deterministic");
    assert_eq!(
        ProjectCodec::encode(&p),
        oracle("project/expected-final.icst")
    );
}

#[test]
fn names_are_validated_like_java() {
    let base = ProjectCodec::decode(&oracle("project/base.icst")).unwrap();
    assert!(base.with_library_added("bad name").is_err()); // space
    assert!(base.with_library_added("").is_err());
    assert!(base.with_library_added("a/b").is_err());
    assert!(base.with_library_added("ok-name_1.2").is_ok());
    assert!(base.with_cell_added("nope", "x").is_err()); // missing library
    // decode rejects names with unsupported chars
    assert!(
        ProjectCodec::decode(
            "ICSTUDIO_PROJECT\t1\nproject\t8edcffed14f32d0a3b5c7ce748f49995\t0\tbad name\n"
        )
        .is_err()
    );
}
