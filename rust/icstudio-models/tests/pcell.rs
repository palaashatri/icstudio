//! Acceptance tests for the deterministic PCell cache and device-model
//! package manager.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use icstudio_models::{
    Bsim4Subset, DeviceModel, DeviceModelPackage, DiodeModel, MosfetModel, PackageManager,
    PackageManifest, PcellCache, PcellKey,
};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect, read_gds};

/// Self-cleaning unique temporary directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn key(name: &str, parameters: &[(&str, &str)]) -> PcellKey {
    PcellKey {
        name: name.to_string(),
        parameters: parameters
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
    }
}

fn sample_layout(name: &str, width: i64) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: name.to_string(),
        shapes: vec![LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(0, 0, width, 100).unwrap()),
        }],
        instances: vec![],
    };
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1.0e-9,
        top: name.to_string(),
        cells: BTreeMap::from([(name.to_string(), cell)]),
    }
}

/// Deterministic generator whose geometry depends on the `w` parameter.
fn generated(key: &PcellKey) -> Layout {
    let width = key
        .parameters
        .get("w")
        .and_then(|value| value.strip_suffix('u'))
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(100);
    sample_layout(&key.name, width)
}

/// Installs `package` under `root` and returns the manifest plus the
/// installed text of the model file for `model_name`.
fn install_and_read_model(
    root: &Path,
    package: &DeviceModelPackage,
    model_name: &str,
) -> (PackageManifest, String) {
    let manager = PackageManager::new(root);
    let manifest = manager.install(package);
    manager.verify(&manifest).unwrap();
    let file = manifest
        .files
        .iter()
        .find(|file| file.path.contains(&format!("-{model_name}.model")))
        .unwrap_or_else(|| panic!("no installed model file for '{model_name}'"));
    let text = fs::read_to_string(root.join(&manifest.package).join(&file.path)).unwrap();
    (manifest, text)
}

fn model_file_hash<'a>(manifest: &'a PackageManifest, model_name: &str) -> &'a str {
    manifest
        .files
        .iter()
        .find(|file| file.path.contains(&format!("-{model_name}.model")))
        .unwrap_or_else(|| panic!("no manifest file for '{model_name}'"))
        .hash
        .as_str()
}

#[test]
fn same_key_returns_cached_without_regenerating() {
    let directory = TempDir::new("pcell-cache");
    let mut cache = PcellCache::new(directory.path());
    let key = key("inv", &[("w", "2u"), ("l", "1u")]);
    let calls = Cell::new(0usize);

    let (first, cached) = cache
        .get_or_generate(&key, |key| {
            calls.set(calls.get() + 1);
            Ok(generated(key))
        })
        .unwrap();
    assert!(!cached);
    assert_eq!(calls.get(), 1);

    let (second, cached) = cache
        .get_or_generate(&key, |key| {
            calls.set(calls.get() + 1);
            Ok(generated(key))
        })
        .unwrap();
    assert!(cached);
    assert_eq!(calls.get(), 1, "the generator must not run again");
    assert_eq!(first, second);
    assert_eq!(cache.len(), 1);

    let hash = key.content_hash();
    assert!(
        directory
            .path()
            .join("inv")
            .join(format!("{hash}.gds"))
            .is_file()
    );
    assert!(
        directory
            .path()
            .join("inv")
            .join(format!("{hash}.meta"))
            .is_file()
    );

    // A fresh cache reads the same entry back from disk.
    let mut reopened = PcellCache::new(directory.path());
    let (from_disk, cached) = reopened
        .get_or_generate(&key, |_| panic!("must not regenerate"))
        .unwrap();
    assert!(cached);
    assert_eq!(from_disk, first);
}

#[test]
fn parameters_change_the_hash_and_the_generated_layout() {
    let directory = TempDir::new("pcell-parameters");
    let mut cache = PcellCache::new(directory.path());
    let calls = Cell::new(0usize);
    let generate = |cache: &mut PcellCache, key: &PcellKey| {
        cache
            .get_or_generate(key, |key| {
                calls.set(calls.get() + 1);
                Ok(generated(key))
            })
            .unwrap()
    };

    let wide = key("inv", &[("w", "2u")]);
    let narrow = key("inv", &[("w", "1u")]);
    let (wide_layout, wide_cached) = generate(&mut cache, &wide);
    let (narrow_layout, narrow_cached) = generate(&mut cache, &narrow);
    assert!(!wide_cached && !narrow_cached);
    assert_ne!(wide.content_hash(), narrow.content_hash());
    assert_ne!(wide_layout, narrow_layout);
    assert_eq!(calls.get(), 2);

    // Parameter insertion order does not change the identity.
    let ordered = key("inv", &[("w", "2u")]);
    let mut reversed = PcellKey::new("inv");
    reversed
        .parameters
        .insert("w".to_string(), "2u".to_string());
    assert_eq!(ordered.content_hash(), reversed.content_hash());
}

#[test]
fn corrupt_cache_entries_are_regenerated() {
    let directory = TempDir::new("pcell-corrupt");
    let cache_key = key("inv", &[("w", "3u")]);
    let hash = cache_key.content_hash();
    let gds_path = directory.path().join("inv").join(format!("{hash}.gds"));
    let meta_path = directory.path().join("inv").join(format!("{hash}.meta"));

    PcellCache::new(directory.path())
        .get_or_generate(&cache_key, |key| Ok(generated(key)))
        .unwrap();
    let meta = fs::read_to_string(&meta_path).unwrap();
    assert_eq!(
        meta,
        format!("{{\"hash\":\"{hash}\",\"name\":\"inv\",\"parameters\":{{\"w\":\"3u\"}}}}"),
        "metadata must be canonical and timestamp-free"
    );

    // Corrupt GDS bytes: a fresh cache treats the entry as a miss.
    fs::write(&gds_path, b"not a GDS stream").unwrap();
    let calls = Cell::new(0usize);
    let mut cache = PcellCache::new(directory.path());
    let (layout, cached) = cache
        .get_or_generate(&cache_key, |key| {
            calls.set(calls.get() + 1);
            Ok(generated(key))
        })
        .unwrap();
    assert!(!cached, "a corrupt entry must be regenerated");
    assert_eq!(calls.get(), 1);
    assert_eq!(layout, generated(&cache_key));
    assert_eq!(read_gds(&fs::read(&gds_path).unwrap()).unwrap(), layout);

    // Corrupt metadata: also a miss.
    fs::write(&meta_path, b"{").unwrap();
    let mut cache = PcellCache::new(directory.path());
    let (_, cached) = cache
        .get_or_generate(&cache_key, |key| Ok(generated(key)))
        .unwrap();
    assert!(!cached, "a corrupt metadata record must be regenerated");

    // A generator error is returned unchanged and nothing is cached.
    let failing = key("inv", &[("w", "4u")]);
    let mut cache = PcellCache::new(directory.path());
    let error = cache
        .get_or_generate(&failing, |_| Err("generator failed".to_string()))
        .unwrap_err();
    assert_eq!(error, "generator failed");
    assert!(cache.is_empty());
}

#[test]
fn package_install_verify_list_round_trip() {
    let directory = TempDir::new("package");
    let manager = PackageManager::new(directory.path());
    let package = DeviceModelPackage::open_demo_bsim4();
    let manifest = manager.install(&package);

    assert_eq!(manifest.package, package.name);
    assert!(!manifest.files.is_empty());
    let paths: Vec<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "manifest files are sorted by path");

    manager.verify(&manifest).unwrap();
    assert_eq!(manager.list(), vec![manifest.clone()]);

    manager.install(&DeviceModelPackage::open_demo_level1());
    let listed = manager.list();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].package, "open_demo_bsim4");
    assert_eq!(listed[1].package, "open_demo_level1");
}

#[test]
fn diode_package_install_verifies_and_serializes_the_diode_card() {
    // The installed-tree text codec (`model_text`) enumerates every
    // family; a diode card serializes with `family diode` and its four
    // fields, and the install verifies/lists like the other families.
    // (No family has a text *decode* back into a card: installation is
    // write-only and verification is manifest-hash based.)
    let directory = TempDir::new("package-diode");
    let manager = PackageManager::new(directory.path());
    let card = DiodeModel {
        saturation_current: 2.0e-14,
        emission: 1.5,
        xti: 2.0,
        ..DiodeModel::default()
    };
    let package = DeviceModelPackage::new(
        "diode_pkg",
        false,
        vec![("dmod".to_string(), DeviceModel::Diode(card))],
    )
    .unwrap();
    let manifest = manager.install(&package);
    manager.verify(&manifest).unwrap();
    assert_eq!(manager.list(), vec![manifest.clone()]);

    let model_file = manifest
        .files
        .iter()
        .find(|file| file.path.contains("dmod"))
        .expect("installed diode model file");
    let text = fs::read_to_string(
        directory
            .path()
            .join(&manifest.package)
            .join(&model_file.path),
    )
    .unwrap();
    assert!(text.contains("name\tdmod\n"), "{text}");
    assert!(text.contains("family\tdiode\n"), "{text}");
    for line in [
        format!("saturation_current\t{}\n", card.saturation_current),
        format!("emission\t{}\n", card.emission),
        format!("thermal_voltage\t{}\n", card.thermal_voltage),
        format!("xti\t{}\n", card.xti),
    ] {
        assert!(text.contains(&line), "missing {line:?} in {text}");
    }
}

#[test]
fn diode_completeness_fields_are_presence_keyed_in_install_text() {
    // Default cards keep the historical 4-field text byte-identically;
    // non-default completeness fields appear only when non-zero.
    let dir = TempDir::new("package-diode-full");
    let manager = PackageManager::new(dir.path());
    let card = DiodeModel {
        rs: 12.5,
        bv: 40.0,
        ibv: 1.0e-3,
        ..DiodeModel::default()
    };
    let package = DeviceModelPackage::new(
        "diode_full",
        false,
        vec![("dfull".to_string(), DeviceModel::Diode(card))],
    )
    .unwrap();
    let manifest = manager.install(&package);
    manager.verify(&manifest).unwrap();
    let model_file = manifest
        .files
        .iter()
        .find(|file| file.path.contains("dfull"))
        .expect("installed diode model file");
    let text =
        fs::read_to_string(dir.path().join(&manifest.package).join(&model_file.path)).unwrap();
    assert!(text.contains("rs\t12.5\n"), "{text}");
    assert!(text.contains("bv\t40\n"), "{text}");
    assert!(text.contains("ibv\t0.001\n"), "{text}");
    for absent in ["cjo\t", "pb\t", "tt\t"] {
        assert!(
            !text.contains(absent),
            "default field {absent:?} emitted: {text}"
        );
    }
}

#[test]
fn tampered_package_file_fails_verification() {
    let directory = TempDir::new("package-tamper");
    let manager = PackageManager::new(directory.path());
    let manifest = manager.install(&DeviceModelPackage::open_demo_level1());
    let victim = &manifest.files[0];
    let path = directory.path().join(&manifest.package).join(&victim.path);
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(b' ');
    fs::write(&path, bytes).unwrap();
    assert!(manager.verify(&manifest).is_err());
}

#[test]
fn install_bytes_are_deterministic_across_roots() {
    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, directory: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, files);
                } else {
                    let relative = path
                        .strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    files.insert(relative, fs::read(&path).unwrap());
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(root, root, &mut files);
        files
    }

    let first = TempDir::new("package-a");
    let second = TempDir::new("package-b");
    let package = DeviceModelPackage::open_demo_level1();
    let a = PackageManager::new(first.path()).install(&package);
    let b = PackageManager::new(second.path()).install(&package);
    assert_eq!(a, b, "manifests must not depend on the root");
    assert_eq!(
        tree(first.path()),
        tree(second.path()),
        "installed bytes must be identical"
    );
}

#[test]
fn cards_differing_only_in_cox_install_different_text_and_hash() {
    // Regression: `model_text` used to omit `cox` (and the other charge /
    // temperature fields), so two demo-like Level-1 cards differing only
    // in `cox` installed byte-identical trees.
    let base = MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances();
    let mut altered = base;
    altered.cox *= 2.0;
    let package = |card: MosfetModel| {
        DeviceModelPackage::new(
            "cox_probe",
            false,
            vec![("nmos".to_string(), DeviceModel::Level1(card))],
        )
        .unwrap()
    };

    let first = TempDir::new("package-cox-a");
    let second = TempDir::new("package-cox-b");
    let (manifest_a, text_a) = install_and_read_model(first.path(), &package(base), "nmos");
    let (manifest_b, text_b) = install_and_read_model(second.path(), &package(altered), "nmos");

    assert_ne!(
        text_a, text_b,
        "model text must differ:\n{text_a}\n{text_b}"
    );
    assert_ne!(
        model_file_hash(&manifest_a, "nmos"),
        model_file_hash(&manifest_b, "nmos"),
        "installed model file hash must differ"
    );
    assert_ne!(manifest_a, manifest_b, "installed tree must differ");
    assert!(text_a.contains(&format!("cox\t{}\n", base.cox)), "{text_a}");
    assert!(
        text_b.contains(&format!("cox\t{}\n", altered.cox)),
        "{text_b}"
    );

    // The cards differ only in `cox`, so exactly one line may differ.
    let differing: Vec<(&str, &str)> = text_a
        .lines()
        .zip(text_b.lines())
        .filter(|(left, right)| left != right)
        .collect();
    assert_eq!(differing.len(), 1, "{differing:?}");
    assert!(
        differing[0].0.starts_with("cox\t"),
        "the only differing line must be cox: {:?}",
        differing[0]
    );
}

#[test]
fn flicker_overrides_are_presence_keyed_for_both_families() {
    // `None` falls back to the analysis-global flicker value independently
    // per coefficient, so it emits no line; `Some(v)` (including
    // `Some(0.0)`, which disables this device's flicker) emits its line.
    let level1_package = |card: MosfetModel| {
        DeviceModelPackage::new(
            "flicker_level1",
            false,
            vec![("nmos".to_string(), DeviceModel::Level1(card))],
        )
        .unwrap()
    };
    let mut level1_some = MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances();
    level1_some.flicker_kf = Some(1.5);
    level1_some.flicker_af = Some(2.0);

    let none_root = TempDir::new("flicker-level1-none");
    let some_root = TempDir::new("flicker-level1-some");
    let level1_none = MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances();
    let (_, none_text) =
        install_and_read_model(none_root.path(), &level1_package(level1_none), "nmos");
    let (_, some_text) =
        install_and_read_model(some_root.path(), &level1_package(level1_some), "nmos");
    assert_ne!(none_text, some_text);
    assert!(
        !none_text
            .lines()
            .any(|line| line.starts_with("kf\t") || line.starts_with("af\t")),
        "None flicker must emit no kf/af line:\n{none_text}"
    );
    assert!(some_text.contains("kf\t1.5\n"), "{some_text}");
    assert!(some_text.contains("af\t2\n"), "{some_text}");
    // Apart from the two presence-keyed lines the texts are identical.
    let some_without_flicker: Vec<&str> = some_text
        .lines()
        .filter(|line| !line.starts_with("kf\t") && !line.starts_with("af\t"))
        .collect();
    let none_lines: Vec<&str> = none_text.lines().collect();
    assert_eq!(some_without_flicker, none_lines);

    let bsim4_package = |card: Bsim4Subset| {
        DeviceModelPackage::new(
            "flicker_bsim4",
            false,
            vec![("nmos".to_string(), DeviceModel::Bsim4(card))],
        )
        .unwrap()
    };
    let bsim4_some_zero = Bsim4Subset {
        flicker_kf: Some(0.0),
        ..Bsim4Subset::default()
    };

    let none_root = TempDir::new("flicker-bsim4-none");
    let some_root = TempDir::new("flicker-bsim4-some");
    let (_, none_text) = install_and_read_model(
        none_root.path(),
        &bsim4_package(Bsim4Subset::default()),
        "nmos",
    );
    let (_, some_text) =
        install_and_read_model(some_root.path(), &bsim4_package(bsim4_some_zero), "nmos");
    assert_ne!(none_text, some_text);
    assert!(
        !none_text
            .lines()
            .any(|line| line.starts_with("kf\t") || line.starts_with("af\t")),
        "None flicker must emit no kf/af line:\n{none_text}"
    );
    assert!(some_text.contains("kf\t0\n"), "{some_text}");
    assert!(
        !some_text.lines().any(|line| line.starts_with("af\t")),
        "{some_text}"
    );
}

#[test]
fn demo_package_install_text_carries_the_previously_omitted_fields() {
    let level1_root = TempDir::new("demo-text-level1");
    let level1_package = DeviceModelPackage::open_demo_level1();
    let (_, text) = install_and_read_model(level1_root.path(), &level1_package, "nmos");
    let Some(DeviceModel::Level1(card)) = level1_package.device("nmos") else {
        panic!("open_demo_level1 nmos card missing");
    };
    for line in [
        format!("cox\t{}\n", card.cox),
        format!("cgso\t{}\n", card.cgso),
        format!("cgdo\t{}\n", card.cgdo),
        format!("cj\t{}\n", card.cj),
        format!("pb\t{}\n", card.pb),
        format!("junction_length\t{}\n", card.junction_length),
        format!("kt1\t{}\n", card.kt1),
        format!("ute\t{}\n", card.ute),
    ] {
        assert!(text.contains(&line), "missing {line:?} in:\n{text}");
    }
    assert!(
        !text
            .lines()
            .any(|line| line.starts_with("kf\t") || line.starts_with("af\t")),
        "demo flicker is None and must emit no kf/af line:\n{text}"
    );

    let bsim4_root = TempDir::new("demo-text-bsim4");
    let bsim4_package = DeviceModelPackage::open_demo_bsim4();
    let (_, text) = install_and_read_model(bsim4_root.path(), &bsim4_package, "nmos");
    let Some(DeviceModel::Bsim4(card)) = bsim4_package.device("nmos") else {
        panic!("open_demo_bsim4 nmos card missing");
    };
    for line in [
        format!("kt1\t{}\n", card.kt1),
        format!("ute\t{}\n", card.ute),
        format!("ua\t{}\n", card.ua),
        format!("rds\t{}\n", card.rds),
        format!("cgso\t{}\n", card.cgso),
        format!("cgdo\t{}\n", card.cgdo),
        format!("cj\t{}\n", card.cj),
        format!("pb\t{}\n", card.pb),
        format!("junction_length\t{}\n", card.junction_length),
    ] {
        assert!(text.contains(&line), "missing {line:?} in:\n{text}");
    }
}
