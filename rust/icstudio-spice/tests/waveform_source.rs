//! Time-varying sources through the schematic surface (issue #15).
//!
//! A `voltage_source` instance carries its waveform in the `waveform`
//! parameter, so a stored schematic can express a pulse or sine input instead
//! of a single DC value. The transient must actually see it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{SimulationRequest, parse_waveform, run_simulation};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-waveform-source-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// An inverter whose input is a pulse source.
fn pulsed_inverter() -> Schematic {
    Schematic::new("inverter")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,1.8,1n,0.1n,0.1n,2n,4n")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap()
            .with_parameter("w", "1u")
            .unwrap()
            .with_parameter("l", "0.15u")
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap()
            .with_parameter("w", "2u")
            .unwrap()
            .with_parameter("l", "0.15u")
            .unwrap(),
        )
        .unwrap()
}

#[test]
fn waveform_parameter_parses_both_source_kinds() {
    assert!(matches!(
        parse_waveform("pulse:0,1.8,1n,0.1n,0.2n,2n,4n").unwrap(),
        icstudio_spice::Waveform::Pulse { fall, .. } if (fall - 0.2e-9).abs() < 1e-22
    ));
    // Six pulse values: fall time defaults to the rise time.
    assert!(matches!(
        parse_waveform("pulse:0,1.8,1n,0.1n,2n,4n").unwrap(),
        icstudio_spice::Waveform::Pulse { rise, fall, .. } if rise == fall
    ));
    assert!(matches!(
        parse_waveform("sine:0.9,0.9,1meg,0,0").unwrap(),
        icstudio_spice::Waveform::Sine { frequency, .. } if frequency == 1e6
    ));
    assert!(matches!(
        parse_waveform("pwl:0,0,1n,1.8").unwrap(),
        icstudio_spice::Waveform::Pwl { points }
        if points == [(0.0, 0.0), (1e-9, 1.8)]
    ));
    assert!(parse_waveform("pwl:0,0,1n").is_err());
    assert!(parse_waveform("pulse:1,2").is_err());
}

#[test]
fn a_pulsed_source_drives_the_transient() {
    let root = unique_temp();
    SchematicStore::save(&root, 0, &pulsed_inverter()).unwrap();
    let summary = run_simulation(&root, &SimulationRequest::tran("inverter", 1e-11, 8e-9)).unwrap();
    let sweep = summary.sweep().expect("a transient summary");
    let out = sweep
        .signals
        .iter()
        .find(|signal| signal.name == "out")
        .expect("the output node is summarized");
    // The inverter output swings between the rails as the pulse toggles.
    assert!(out.minimum < 0.2, "output never went low: {}", out.minimum);
    assert!(out.maximum > 1.6, "output never went high: {}", out.maximum);
    // Issue #15 also noted that a transient reported zero Newton iterations.
    assert!(summary.iterations() > 0, "iterations = 0");
}
