//! Acceptance tests for deterministic PCell execution: the [`PcellAbi`]
//! contract, the built-in device cells, the registry, and the cache path.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use icstudio_models::{MosPcell, PcellAbi, PcellCache, PcellError, PcellRegistry, layout_digest};
use icstudio_pdk::DevicePackage;
use icstudio_project::{Geometry, Layout, LayoutShape, Rect, read_gds, write_gds};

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

fn parameters(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

/// Sample parameters accepted by every built-in cell.
fn valid_parameters(name: &str) -> BTreeMap<String, String> {
    match name {
        "nmos" | "pmos" => parameters(&[("w", "1u"), ("l", "0.15u"), ("fingers", "2")]),
        "resistor" => parameters(&[("w", "0.5u"), ("l", "2u"), ("segments", "3")]),
        "capacitor" => parameters(&[("w", "2u"), ("l", "4u")]),
        other => panic!("no sample parameters for built-in '{other}'"),
    }
}

fn registry() -> PcellRegistry {
    PcellRegistry::from_device_package(&DevicePackage::sky130_style()).unwrap()
}

fn digest(registry: &PcellRegistry, name: &str, entries: &[(&str, &str)]) -> String {
    let layout = registry.evaluate(name, &parameters(entries)).unwrap();
    layout_digest(&layout).unwrap()
}

/// A cell that counts how often its generator runs.
struct CountingPcell {
    inner: MosPcell,
    calls: Cell<usize>,
}

impl CountingPcell {
    fn new(package: &DevicePackage) -> Self {
        CountingPcell {
            inner: MosPcell::nmos(package).unwrap(),
            calls: Cell::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.get()
    }
}

impl PcellAbi for CountingPcell {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn evaluate(&self, parameters: &BTreeMap<String, String>) -> Result<Layout, PcellError> {
        self.calls.set(self.calls.get() + 1);
        self.inner.evaluate(parameters)
    }
}

fn rectangle(layer: u16, datatype: u16, x0: i64, y0: i64, x1: i64, y1: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(x0, y0, x1, y1).unwrap()),
    }
}

#[test]
fn built_in_registry_lists_the_four_device_cells() {
    let registry = registry();
    assert_eq!(registry.names(), ["capacitor", "nmos", "pmos", "resistor"]);
    assert_eq!(registry.len(), 4);
    assert!(!registry.is_empty());
    assert!(registry.get("nmos").is_some());
    assert!(registry.get("nope").is_none());
}

#[test]
fn unknown_cells_are_rejected_by_name() {
    let registry = registry();
    let error = registry
        .evaluate("nope", &parameters(&[("w", "1u")]))
        .unwrap_err();
    assert_eq!(error.parameter, None);
    assert_eq!(error.pcell, "nope");
    assert!(error.message.contains("nmos"), "{error}");
    assert!(error.message.contains("resistor"), "{error}");
}

#[test]
fn nmos_topology_is_exact() {
    // w = 2 um, l = 1 um at 1000 dbu/um, two fingers:
    // sd = 2000, ext = 1000, contact = 1000, pitch = 3000.
    let registry = registry();
    let layout = registry
        .evaluate(
            "nmos",
            &parameters(&[("w", "2u"), ("l", "1u"), ("fingers", "2")]),
        )
        .unwrap();
    let shapes = &layout.cells["nmos"].shapes;
    let expected = vec![
        // Diffusion spans every source/drain region and finger.
        rectangle(900, 0, 0, 1000, 8000, 3000),
        // Poly fingers.
        rectangle(901, 0, 2000, 0, 3000, 4000),
        rectangle(901, 0, 5000, 0, 6000, 4000),
        // Source/drain region 0: contact then metal.
        rectangle(68, 16, 500, 1500, 1500, 2500),
        rectangle(68, 20, 0, 1000, 2000, 3000),
        // Region 1.
        rectangle(68, 16, 3500, 1500, 4500, 2500),
        rectangle(68, 20, 3000, 1000, 5000, 3000),
        // Region 2.
        rectangle(68, 16, 6500, 1500, 7500, 2500),
        rectangle(68, 20, 6000, 1000, 8000, 3000),
        // Gate contact and pad of each finger.
        rectangle(68, 16, 2000, 3000, 3000, 4000),
        rectangle(68, 20, 2000, 3000, 3000, 4000),
        rectangle(68, 16, 5000, 3000, 6000, 4000),
        rectangle(68, 20, 5000, 3000, 6000, 4000),
    ];
    assert_eq!(shapes, &expected);
}

#[test]
fn golden_geometry_digests() {
    // FNV-1a-64 over the canonical GDSII encoding. Changing any rectangle,
    // layer, or coordinate changes these values.
    let registry = registry();
    assert_eq!(
        digest(
            &registry,
            "nmos",
            &[("w", "1u"), ("l", "0.15u"), ("fingers", "2")]
        ),
        "4c13f2c6945964f0",
        "nmos w=1u l=0.15u fingers=2"
    );
    assert_eq!(
        digest(
            &registry,
            "pmos",
            &[("w", "1u"), ("l", "0.15u"), ("fingers", "2")]
        ),
        "843f8e707a28ea34",
        "pmos w=1u l=0.15u fingers=2"
    );
    assert_eq!(
        digest(
            &registry,
            "resistor",
            &[("w", "0.5u"), ("l", "2u"), ("segments", "3")]
        ),
        "bf30bd7cf3b4fda1",
        "resistor w=0.5u l=2u segments=3"
    );
    assert_eq!(
        digest(&registry, "capacitor", &[("w", "2u"), ("l", "4u")]),
        "d1f54c72888b9f14",
        "capacitor w=2u l=4u"
    );
}

#[test]
fn geometry_depends_only_on_layers_not_package_identity() {
    // Both structural packages declare identical layer numbers, so the same
    // parameters must produce identical geometry.
    let sky130 = PcellRegistry::from_device_package(&DevicePackage::sky130_style()).unwrap();
    let gf180 = PcellRegistry::from_device_package(&DevicePackage::gf180_style()).unwrap();
    for name in sky130.names() {
        let parameters = valid_parameters(name);
        assert_eq!(
            sky130.evaluate(name, &parameters).unwrap(),
            gf180.evaluate(name, &parameters).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn a_parameter_change_alters_the_geometry() {
    let registry = registry();
    assert_ne!(
        digest(
            &registry,
            "nmos",
            &[("w", "1u"), ("l", "0.15u"), ("fingers", "1")]
        ),
        digest(
            &registry,
            "nmos",
            &[("w", "2u"), ("l", "0.15u"), ("fingers", "1")]
        ),
        "width must change the geometry"
    );
    assert_ne!(
        digest(
            &registry,
            "nmos",
            &[("w", "1u"), ("l", "0.15u"), ("fingers", "1")]
        ),
        digest(
            &registry,
            "nmos",
            &[("w", "1u"), ("l", "0.15u"), ("fingers", "2")]
        ),
        "fingers must change the geometry"
    );
    assert_ne!(
        digest(
            &registry,
            "resistor",
            &[("w", "1u"), ("l", "2u"), ("segments", "1")]
        ),
        digest(
            &registry,
            "resistor",
            &[("w", "1u"), ("l", "2u"), ("segments", "2")]
        ),
        "segments must change the geometry"
    );
    assert_ne!(
        digest(&registry, "capacitor", &[("w", "2u"), ("l", "4u")]),
        digest(&registry, "capacitor", &[("w", "2u"), ("l", "6u")]),
        "length must change the geometry"
    );
}

#[test]
fn missing_parameters_are_rejected_by_name() {
    let registry = registry();
    let error = registry.evaluate("nmos", &BTreeMap::new()).unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("w"));
    assert!(error.message.contains("w"), "{error}");

    let error = registry
        .evaluate("nmos", &parameters(&[("w", "1u")]))
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("l"));

    let error = registry
        .evaluate("nmos", &parameters(&[("w", "1u"), ("l", "1u")]))
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("fingers"));

    let error = registry
        .evaluate("capacitor", &parameters(&[("w", "1u")]))
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("l"));
}

#[test]
fn invalid_parameters_are_rejected_by_name() {
    let registry = registry();
    for (entries, named) in [
        (vec![("w", "abc"), ("l", "1u"), ("fingers", "1")], "w"),
        (vec![("w", "0u"), ("l", "1u"), ("fingers", "1")], "w"),
        (vec![("w", "1u"), ("l", "-1u"), ("fingers", "1")], "l"),
        (vec![("w", "1u"), ("l", "1u"), ("fingers", "0")], "fingers"),
        (vec![("w", "1u"), ("l", "1u"), ("fingers", "65")], "fingers"),
        (
            vec![("w", "1u"), ("l", "1u"), ("fingers", "1"), ("bogus", "1")],
            "bogus",
        ),
    ] {
        let error = registry
            .evaluate("nmos", &parameters(&entries))
            .unwrap_err();
        assert_eq!(error.parameter.as_deref(), Some(named), "{entries:?}");
        assert!(error.to_string().contains(named), "{error}");
    }

    let error = registry
        .evaluate(
            "resistor",
            &parameters(&[("w", "1u"), ("l", "1u"), ("segments", "x")]),
        )
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("segments"));

    let error = registry
        .evaluate("capacitor", &parameters(&[("w", "1u"), ("l", "1n")]))
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("l"));
    assert!(error.message.contains("at least 2"), "{error}");
}

#[test]
fn cache_hits_do_not_reevaluate() {
    let directory = TempDir::new("pcell-evaluate");
    let package = DevicePackage::sky130_style();
    let cell = CountingPcell::new(&package);
    let gate = parameters(&[("w", "1u"), ("l", "0.15u"), ("fingers", "2")]);
    let mut cache = PcellCache::new(directory.path());

    let (first, cached) = cache.evaluate(&cell, &gate).unwrap();
    assert!(!cached, "the first evaluation must generate");
    assert_eq!(cell.calls(), 1);

    let (second, cached) = cache.evaluate(&cell, &gate).unwrap();
    assert!(cached, "the second evaluation must hit the cache");
    assert_eq!(cell.calls(), 1, "a cache hit must not re-evaluate");
    assert_eq!(first, second);
    assert_eq!(cache.len(), 1);

    // A fresh cache on the same root also hits, from disk.
    let mut reopened = PcellCache::new(directory.path());
    let (from_disk, cached) = reopened.evaluate(&cell, &gate).unwrap();
    assert!(cached);
    assert_eq!(cell.calls(), 1, "a disk hit must not re-evaluate");
    assert_eq!(from_disk, first);

    // A changed parameter is a new key and must generate again.
    let wider = parameters(&[("w", "2u"), ("l", "0.15u"), ("fingers", "2")]);
    let (_, cached) = cache.evaluate(&cell, &wider).unwrap();
    assert!(!cached);
    assert_eq!(cell.calls(), 2);
}

#[test]
fn cache_propagates_parameter_errors_unchanged() {
    let directory = TempDir::new("pcell-evaluate-error");
    let cell = CountingPcell::new(&DevicePackage::sky130_style());
    let mut cache = PcellCache::new(directory.path());
    let error = cache
        .evaluate(
            &cell,
            &parameters(&[("w", "bad"), ("l", "1u"), ("fingers", "1")]),
        )
        .unwrap_err();
    assert_eq!(error.parameter.as_deref(), Some("w"));
    assert_eq!(cell.calls(), 1);
    assert!(cache.is_empty(), "a failed evaluation must not be cached");
}

#[test]
fn evaluation_is_deterministic_across_two_runs() {
    let registry = registry();
    for name in registry.names() {
        let parameters = valid_parameters(name);
        let first = registry.evaluate(name, &parameters).unwrap();
        let second = registry.evaluate(name, &parameters).unwrap();
        assert_eq!(first, second, "{name}");
        assert_eq!(
            layout_digest(&first).unwrap(),
            layout_digest(&second).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn every_builtin_validates_and_round_trips_through_gds() {
    let registry = registry();
    for name in registry.names() {
        let layout = registry.evaluate(name, &valid_parameters(name)).unwrap();
        layout.validate().unwrap();
        let bytes = write_gds(&layout).unwrap();
        assert_eq!(read_gds(&bytes).unwrap(), layout, "{name}");
    }
}
