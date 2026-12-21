//! `symbol generate`: generates a stored symbol from a stored schematic
//! through the CLI, with the refuse / overwrite / dry-run contract.
//!
//! The fixture schematic carries mixed pin directions plus a bus port
//! (`data[3:0]`, deliberately with no direction record, so it generates
//! as the absent = bidirectional default), mirroring the generation
//! fixture in `icstudio-schematic`'s own tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_project::ViewLinks;
use icstudio_schematic::{
    PinDirection, Schematic, SchematicStore, SymbolCodec, SymbolStore, generate_symbol,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "icstudio-cli-symbol-generate-{label}-{}-{}-{sequence}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn run(arguments: &[&str]) -> (i32, String, String) {
    let arguments: Vec<String> = arguments.iter().map(|arg| arg.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = icstudio_cli::run(&arguments, &mut out, &mut err);
    (
        status,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn run_ok(arguments: &[&str]) -> String {
    let (status, out, err) = run(arguments);
    assert_eq!(status, 0, "{arguments:?}: {err}");
    assert!(err.is_empty(), "{err}");
    out
}

/// Mixed-direction fixture: `a` in, bus `data[3:0]` (absent direction),
/// `out` out, `mode` passive, `vdd` power, `en` in.
fn fixture() -> Schematic {
    Schematic::new("amp")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("mode")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("en")
        .unwrap()
        .with_port_direction("a", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
        .with_port_direction("mode", PinDirection::Passive)
        .unwrap()
        .with_port_direction("vdd", PinDirection::Power)
        .unwrap()
        .with_port_direction("en", PinDirection::Input)
        .unwrap()
}

/// Expected `(pin name, direction text)` pairs, in declaration order.
const EXPECTED_PINS: [(&str, &str); 6] = [
    ("a", "input"),
    ("data[3:0]", "bidirectional"),
    ("out", "output"),
    ("mode", "passive"),
    ("vdd", "power"),
    ("en", "input"),
];

/// A temp project (created through the CLI) holding the stored `amp`
/// fixture schematic (stored through `SchematicStore`, since the CLI has
/// no direction-setting schematic command).
fn project_with_amp(label: &str) -> PathBuf {
    let root = unique_temp(label);
    let path = root.to_string_lossy().to_string();
    run_ok(&["project", "create", "--path", &path, "--name", "demo"]);
    SchematicStore::save(&root, 0, &fixture()).unwrap();
    root
}

fn symbol_file(root: &Path, name: &str) -> PathBuf {
    root.join(".icstudio/symbols").join(format!("{name}.icsym"))
}

fn assert_pins_json(out: &str, revision: i64) {
    let value = icstudio_platform::json::parse(out.trim()).expect("generate JSON");
    assert_eq!(
        value.get("name").and_then(|name| name.as_str()),
        Some("amp"),
        "{out}"
    );
    assert_eq!(
        value.get("revision").and_then(|revision| revision.as_i64()),
        Some(revision),
        "{out}"
    );
    let pins = value
        .get("pins")
        .and_then(|pins| pins.as_array())
        .expect("pins array")
        .to_vec();
    assert_eq!(pins.len(), EXPECTED_PINS.len(), "{out}");
    for (pin, (expected_name, expected_direction)) in pins.iter().zip(EXPECTED_PINS) {
        assert_eq!(
            pin.get("name").and_then(|name| name.as_str()),
            Some(expected_name),
            "{out}"
        );
        assert_eq!(
            pin.get("direction")
                .and_then(|direction| direction.as_str()),
            Some(expected_direction),
            "{out}"
        );
    }
}

#[test]
fn generate_dry_run_refusal_and_overwrite() {
    let root = project_with_amp("generate");
    let path = root.to_string_lossy().to_string();
    let file = symbol_file(&root, "amp");
    let generated = generate_symbol(&fixture()).unwrap();
    assert_eq!(generated.revision(), 0);

    // Fresh dry-run: raw serialized text only (the would-be rev-1 store
    // bytes), no JSON, nothing written.
    let (status, dry_out, err) = run(&[
        "symbol",
        "generate",
        "--path",
        &path,
        "--schematic",
        "amp",
        "--dry-run",
    ]);
    assert_eq!(status, 0, "{err}");
    assert!(err.is_empty(), "{err}");
    let fresh_preview = SymbolCodec::serialize(&generated.clone().with_revision(1)).unwrap();
    assert_eq!(dry_out, fresh_preview);
    assert!(dry_out.ends_with('\n'));
    assert!(!file.exists());
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    // Real generate: rev-1 JSON, the file holds exactly the dry-run bytes,
    // and the stored symbol equals the generated symbol at revision 1.
    let out = run_ok(&["symbol", "generate", "--path", &path, "--schematic", "amp"]);
    assert_pins_json(&out, 1);
    assert!(file.is_file());
    let stored_bytes = std::fs::read_to_string(&file).unwrap();
    assert_eq!(stored_bytes, dry_out);
    assert_eq!(
        SymbolStore::open(&root, "amp").unwrap(),
        generated.clone().with_revision(1)
    );
    // Artifact-only: no view link (or any link record) was created.
    assert!(ViewLinks::load(&root).unwrap().is_empty());

    // Second generate without --overwrite: the exact named refusal
    // (mirroring `schematic create`), file bytes unchanged.
    let (status, out, err) = run(&["symbol", "generate", "--path", &path, "--schematic", "amp"]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert_eq!(
        err,
        "icstudio: symbol 'amp' already exists; available: amp\n"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), stored_bytes);

    // Dry-run when the symbol exists: the collision refusal is ignored
    // (preview only, even without --overwrite), the preview is the
    // would-be rev-2 bytes, and the stored file is unchanged.
    let (status, dry_out, err) = run(&[
        "symbol",
        "generate",
        "--path",
        &path,
        "--schematic",
        "amp",
        "--dry-run",
    ]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        dry_out,
        SymbolCodec::serialize(&generated.clone().with_revision(2)).unwrap()
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), stored_bytes);

    // --overwrite: rev+1 JSON, and the file now holds the preview bytes.
    let out = run_ok(&[
        "symbol",
        "generate",
        "--path",
        &path,
        "--schematic",
        "amp",
        "--overwrite",
    ]);
    assert_pins_json(&out, 2);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), dry_out);
    assert_eq!(
        SymbolStore::open(&root, "amp").unwrap(),
        generated.with_revision(2)
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn zero_port_and_unknown_schematic_are_named_and_write_nothing() {
    let root = project_with_amp("failures");
    let path = root.to_string_lossy().to_string();
    SchematicStore::save(&root, 0, &Schematic::new("emptycell").unwrap()).unwrap();

    // Zero-port schematic: the generation error verbatim, dry-run too,
    // and no symbol is written either way.
    for extra in [&[][..], &["--dry-run"][..]] {
        let mut arguments = vec![
            "symbol",
            "generate",
            "--path",
            path.as_str(),
            "--schematic",
            "emptycell",
        ];
        arguments.extend(extra.iter().copied());
        let (status, out, err) = run(&arguments);
        assert_eq!(status, 1, "{arguments:?}");
        assert!(out.is_empty(), "{out}");
        assert_eq!(
            err, "icstudio: schematic 'emptycell' has no ports\n",
            "{arguments:?}"
        );
        assert!(!symbol_file(&root, "emptycell").exists());
    }
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    // Unknown schematic: the `schematic show` store wording (named, with
    // the available list), dry-run too, nothing written.
    for extra in [&[][..], &["--dry-run"][..]] {
        let mut arguments = vec![
            "symbol",
            "generate",
            "--path",
            path.as_str(),
            "--schematic",
            "missing_cell",
        ];
        arguments.extend(extra.iter().copied());
        let (status, out, err) = run(&arguments);
        assert_eq!(status, 1, "{arguments:?}");
        assert!(out.is_empty(), "{out}");
        assert!(err.contains("unknown schematic 'missing_cell'"), "{err}");
        assert!(err.contains("amp"), "{err}");
        assert!(!symbol_file(&root, "missing_cell").exists());
    }
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(root);
}
