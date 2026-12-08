//! Composition 2: PDK pack -> DevicePackage -> PCell.
//!
//! A structural device package is exported to a [`PdkPack`], saved on disk,
//! rediscovered through the pack registry, and rebuilt into a device package
//! that drives the PCell generator. Every layer the generated MOSFET draws on
//! is one the pack declares, and a pack-declared contact layer replaces the
//! documented metal1/pin fallback.
//!
//! Bounded: [`PdkPack::to_device_package`] drops pack-level model cards that
//! the technology does not declare (a `DevicePackage` has no slot for them),
//! so the round trip is exact for packs produced by
//! [`PdkPack::from_device_package`], which is what this test uses.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_models::{LayerPair, MosPcell, PcellAbi, PcellRegistry, layout_digest};
use icstudio_pdk::{DevicePackage, Layer, PdkPack, PdkPackRegistry};

/// A unique temporary directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-parity-pdk-pcell-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temporary directory");
        TempDir(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn parameters() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("w".to_string(), "1u".to_string()),
        ("l".to_string(), "0.15u".to_string()),
        ("fingers".to_string(), "2".to_string()),
    ])
}

/// Layer pairs used by a layout, one entry per shape.
fn used_layers(layout: &icstudio_project::Layout, cell: &str) -> BTreeSet<(u16, u16)> {
    layout.cells[cell]
        .shapes
        .iter()
        .map(|shape| (shape.layer, shape.datatype))
        .collect()
}

#[test]
fn a_saved_pack_round_trips_into_the_pcell_generator() {
    let dir = TempDir::new("round-trip");
    let package = DevicePackage::sky130_style();
    let pack = PdkPack::from_device_package(&package).expect("device package exports to a pack");
    assert_eq!(pack.name, "sky130_style");
    assert_eq!(pack.devices.len(), 4);
    assert_eq!(pack.models.len(), 4);
    assert!(!pack.qualified);

    let registry_root = dir.path().join("registry");
    PdkPack::save(&registry_root.join("sky130_style"), &pack).expect("pack saves");

    let registry = PdkPackRegistry::discover(&registry_root).expect("registry discovers the pack");
    assert_eq!(registry.len(), 1);
    assert_eq!(registry.names().collect::<Vec<_>>(), ["sky130_style"]);
    let loaded = registry.open("sky130_style").expect("pack loads by name");
    assert_eq!(loaded, pack);

    let rebuilt = loaded
        .to_device_package()
        .expect("pack rebuilds a device package");
    assert_eq!(rebuilt, package);
    assert_eq!(rebuilt.technology().layers(), loaded.technology.layers());

    // The layer mapping comes from the pack file, not from a PCell constant.
    let layer = |name: &str, purpose: &str| {
        let entry = loaded
            .technology
            .layer(name, purpose)
            .unwrap_or_else(|| panic!("pack declares no {name}/{purpose}"));
        (entry.gds_layer, entry.gds_datatype)
    };
    let diff = layer("diff", "drawing");
    let poly = layer("poly", "drawing");
    let metal = layer("metal1", "drawing");
    let contact_fallback = layer("metal1", "pin");
    assert_eq!(
        (diff, poly, metal, contact_fallback),
        ((900, 0), (901, 0), (68, 20), (68, 16))
    );

    let cells = PcellRegistry::from_device_package(&rebuilt).expect("every PCell registers");
    assert_eq!(cells.names(), ["capacitor", "nmos", "pmos", "resistor"]);
    let layout = cells
        .evaluate("nmos", &parameters())
        .expect("nmos evaluates over the rebuilt package");

    // Every drawn layer is a declared pack layer, and each shape category
    // lands on its resolved layer pair.
    assert_eq!(
        used_layers(&layout, "nmos"),
        BTreeSet::from([diff, poly, metal, contact_fallback])
    );
    let resolved = *MosPcell::nmos(&rebuilt).expect("nmos PCell").layers();
    assert_eq!(
        resolved,
        icstudio_models::PcellLayers {
            diff: LayerPair {
                layer: diff.0,
                datatype: diff.1
            },
            poly: LayerPair {
                layer: poly.0,
                datatype: poly.1
            },
            contact: LayerPair {
                layer: contact_fallback.0,
                datatype: contact_fallback.1
            },
            metal: LayerPair {
                layer: metal.0,
                datatype: metal.1
            },
        }
    );
    let shapes = &layout.cells["nmos"].shapes;
    let count = |pair: (u16, u16)| {
        shapes
            .iter()
            .filter(|shape| (shape.layer, shape.datatype) == pair)
            .count()
    };
    assert_eq!(count(diff), 1);
    assert_eq!(count(poly), 2);
    assert_eq!(count(metal), 5);
    assert_eq!(count(contact_fallback), 5);

    // The pack-loaded package generates byte-identical geometry.
    let reference = MosPcell::nmos(&package)
        .expect("nmos PCell over the source package")
        .evaluate(&parameters())
        .expect("nmos layout");
    assert_eq!(layout, reference);
    assert_eq!(
        layout_digest(&layout).expect("digest"),
        layout_digest(&reference).expect("digest")
    );
}

#[test]
fn a_pack_declared_contact_layer_replaces_the_metal1_pin_fallback() {
    let dir = TempDir::new("contact");
    let package = DevicePackage::sky130_style();
    let mut pack = PdkPack::from_device_package(&package).expect("export");
    pack.technology
        .add_layer(Layer::new("contact", "drawing", 66, 44))
        .expect("contact layer is valid");
    pack.validate().expect("pack with a contact layer is valid");

    let registry_root = dir.path().join("registry");
    PdkPack::save(&registry_root.join("sky130_style"), &pack).expect("save");
    let loaded = PdkPackRegistry::discover(&registry_root)
        .expect("discover")
        .open("sky130_style")
        .expect("open");
    let rebuilt = loaded.to_device_package().expect("rebuild");

    let pcell = MosPcell::nmos(&rebuilt).expect("nmos PCell");
    assert_eq!(
        pcell.layers().contact,
        LayerPair {
            layer: 66,
            datatype: 44
        }
    );
    let layout = pcell.evaluate(&parameters()).expect("layout");
    let layers = used_layers(&layout, "nmos");
    assert!(layers.contains(&(66, 44)), "{layers:?}");
    assert!(!layers.contains(&(68, 16)), "{layers:?}");
}
