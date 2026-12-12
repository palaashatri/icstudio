//! Acceptance tests for the deterministic PCell cache and device-model
//! package manager.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use icstudio_models::{
    DeviceModel, DeviceModelPackage, DiodeModel, PackageManager, PcellCache, PcellKey,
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
