//! `pdk symbols`: imports device symbols into the project symbol store.
//!
//! Covers the scaffold fallback (no registry options), the
//! identical-existing skip on re-run, the both-or-neither
//! `--pdk-registry`/`--pack` usage rules, a registry pack imported by
//! name, the unknown-pack and unreadable-registry named failures, and
//! the hand-modified stored-symbol conflict aborting with nothing else
//! written.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_pdk::{DevicePackage, PdkPack};
use icstudio_schematic::{PinDirection, SymbolStore, symbol_from_pins};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "icstudio-cli-pdk-symbols-{label}-{}-{}-{sequence}",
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

fn project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    let path = root.to_string_lossy().to_string();
    run_ok(&["project", "create", "--path", &path, "--name", "demo"]);
    root
}

fn symbol_file(root: &Path, name: &str) -> PathBuf {
    root.join(".icstudio/symbols").join(format!("{name}.icsym"))
}

fn names(out: &str, key: &str) -> Vec<String> {
    let value = icstudio_platform::json::parse(out.trim()).expect("symbols JSON");
    value
        .get(key)
        .and_then(|entry| entry.as_array())
        .expect("name array")
        .iter()
        .map(|entry| entry.as_str().expect("device name string").to_string())
        .collect()
}

/// The scaffold devices in pack (sorted) order: the `sky130_style`
/// structural scaffold exported through `PdkPack::from_device_package`.
const SCAFFOLD_DEVICES: [&str; 5] = ["cap", "diode", "nmos", "pmos", "res"];

/// Saves a hand-built registry pack named `custom_pack` under
/// `registry/custom_pack`: the scaffold pack with the `res` device
/// renamed `custom_res`, so a registry import is distinguishable from
/// the scaffold fallback by the file it writes.
fn save_custom_pack(registry: &Path) {
    let mut pack = PdkPack::from_device_package(&DevicePackage::sky130_style())
        .expect("scaffold exports to a pack");
    pack.name = "custom_pack".to_string();
    for device in &mut pack.devices {
        if device.name == "res" {
            device.name = "custom_res".to_string();
        }
    }
    pack.validate().expect("custom pack is valid");
    PdkPack::save(&registry.join("custom_pack"), &pack).expect("custom pack saves");
}

#[test]
fn scaffold_fallback_imports_then_rerun_skips_everything() {
    let root = project("scaffold");
    let path = root.to_string_lossy().to_string();

    let out = run_ok(&["pdk", "symbols", "--path", &path]);
    assert_eq!(names(&out, "imported"), SCAFFOLD_DEVICES.to_vec(), "{out}");
    assert!(names(&out, "skipped").is_empty(), "{out}");
    for name in SCAFFOLD_DEVICES {
        let file = symbol_file(&root, name);
        assert!(file.is_file(), "{}", file.display());
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }
    let bytes: Vec<Vec<u8>> = SCAFFOLD_DEVICES
        .iter()
        .map(|name| std::fs::read(symbol_file(&root, name)).unwrap())
        .collect();

    // Re-run: every symbol is identical-existing, so nothing is
    // imported, everything is skipped, and the bytes are unchanged.
    let out = run_ok(&["pdk", "symbols", "--path", &path]);
    assert!(names(&out, "imported").is_empty(), "{out}");
    assert_eq!(names(&out, "skipped"), SCAFFOLD_DEVICES.to_vec(), "{out}");
    for (name, before) in SCAFFOLD_DEVICES.iter().zip(&bytes) {
        assert_eq!(&std::fs::read(symbol_file(&root, name)).unwrap(), before);
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pack_and_registry_options_are_both_or_neither() {
    let root = project("usage");
    let path = root.to_string_lossy().to_string();
    let registry = unique_temp("usage-registry");

    // --pack without --pdk-registry: named usage error, nothing written.
    let registry_arg = registry.to_string_lossy().to_string();
    let (status, out, err) = run(&["pdk", "symbols", "--path", &path, "--pack", "sky130_style"]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.starts_with("icstudio: pdk symbols --pack requires --pdk-registry\n"),
        "{err}"
    );
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    // --pdk-registry without --pack: the symmetric usage error, and
    // nothing written (importing every discovered pack is not implicit).
    let (status, out, err) = run(&[
        "pdk",
        "symbols",
        "--path",
        &path,
        "--pdk-registry",
        &registry_arg,
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.starts_with("icstudio: pdk symbols --pdk-registry requires --pack\n"),
        "{err}"
    );
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(registry);
}

#[test]
fn registry_pack_imports_its_devices() {
    let root = project("registry");
    let path = root.to_string_lossy().to_string();
    let registry = unique_temp("registrydir");
    save_custom_pack(&registry);
    let registry_arg = registry.to_string_lossy().to_string();

    let out = run_ok(&[
        "pdk",
        "symbols",
        "--path",
        &path,
        "--pdk-registry",
        &registry_arg,
        "--pack",
        "custom_pack",
    ]);
    // The renamed device proves the symbols came from the registry
    // pack, not the scaffold fallback.
    assert_eq!(
        names(&out, "imported"),
        ["cap", "custom_res", "diode", "nmos", "pmos"].to_vec(),
        "{out}"
    );
    assert!(names(&out, "skipped").is_empty(), "{out}");
    assert!(symbol_file(&root, "custom_res").is_file());
    assert!(!symbol_file(&root, "res").exists());
    assert_eq!(
        SymbolStore::open(&root, "custom_res").unwrap().revision(),
        1
    );

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(registry);
}

#[test]
fn unknown_pack_and_missing_registry_are_named_and_write_nothing() {
    let root = project("unknown");
    let path = root.to_string_lossy().to_string();
    let registry = unique_temp("unknown-registry");
    save_custom_pack(&registry);
    let registry_arg = registry.to_string_lossy().to_string();

    // Unknown pack: the registry wording verbatim, nothing written.
    let (status, out, err) = run(&[
        "pdk",
        "symbols",
        "--path",
        &path,
        "--pdk-registry",
        &registry_arg,
        "--pack",
        "nope",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert_eq!(err, "icstudio: PDK pack 'nope' is not registered\n");
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    // Missing registry directory: the cannot-read wording verbatim.
    let missing = registry.join("missing");
    let missing_arg = missing.to_string_lossy().to_string();
    let (status, out, err) = run(&[
        "pdk",
        "symbols",
        "--path",
        &path,
        "--pdk-registry",
        &missing_arg,
        "--pack",
        "custom_pack",
    ]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains(&format!(
            "cannot read PDK pack registry directory '{}'",
            missing.display()
        )),
        "{err}"
    );
    assert!(SymbolStore::list(&root).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(registry);
}

#[test]
fn hand_modified_symbol_conflict_aborts_and_writes_nothing_else() {
    let root = project("conflict");
    let path = root.to_string_lossy().to_string();

    // Hand-store a `cap` symbol that differs from the generated one
    // (pin `q` where the scaffold device's second terminal is `n`).
    let modified = symbol_from_pins(
        "cap",
        &[("p", PinDirection::Passive), ("q", PinDirection::Passive)],
    )
    .unwrap();
    SymbolStore::save(&root, 0, &modified).unwrap();
    let before = std::fs::read(symbol_file(&root, "cap")).unwrap();

    let (status, out, err) = run(&["pdk", "symbols", "--path", &path]);
    assert_eq!(status, 1);
    assert!(out.is_empty(), "{out}");
    assert_eq!(
        err,
        "icstudio: device symbols conflict with existing symbols in store: cap\n"
    );
    // The core pre-check aborted the whole import: the conflicting
    // file is byte-identical and no other device symbol was written.
    assert_eq!(std::fs::read(symbol_file(&root, "cap")).unwrap(), before);
    assert_eq!(SymbolStore::list(&root).unwrap(), ["cap"]);
    for name in ["diode", "nmos", "pmos", "res"] {
        assert!(!symbol_file(&root, name).exists(), "{name}");
    }

    let _ = std::fs::remove_dir_all(root);
}
