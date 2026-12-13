//! MCP structural `DevicePackage` threading: the resolved package is
//! threaded through `simulate` (schematic, netlist, and
//! parameters-override branches) and the `experiment.*` measure
//! paths, so primitive parameter validation fires from MCP with the
//! shared validator's verbatim message and nothing is persisted on
//! failure. Passing designs keep byte-identical legacy output.
//!
//! Documented bound (asserted below): the `sky130_style`/
//! `gf180_style` scaffolds define MOSFET `w`/`l` as unbounded numbers
//! and carry no resistor/capacitor definitions, so through a
//! scaffold alone what fires is each definition's type clause,
//! exercised here with a non-number `w`. Min/max bounds enforcement
//! is reachable through the pack selection (`devicePackage` with
//! `pdkRegistry`) on `simulate` and on the `experiment.*` arms, as
//! the bounded-pack tests at the end of this file pin for
//! `experiment.corners` (direct and saved).

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::device_package;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-device-package-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn serve(server: &McpServer, requests: &[String]) -> Vec<JsonValue> {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| parse(line).expect("response is JSON"))
        .collect()
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

fn structured(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful result: {response:?}"))
        .get("structuredContent")
        .expect("structured content")
}

fn error_code(response: &JsonValue) -> i64 {
    response
        .get("error")
        .expect("error response")
        .get("code")
        .expect("error code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

/// Resistor-load NMOS stage: `M1` (`nmos`, gate pulled to ground
/// through `R1`, so the FET is off and `vdd` sits at the 1.8 V rail)
/// with its width taken from the schematic parameter `pw`, whose
/// default the caller chooses. A resolving `pw` exercises the
/// package validator on the *resolved* `w` value.
fn fetdev(pw_value: &str) -> Schematic {
    Schematic::new("fetdev")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("g")
        .unwrap()
        .with_parameter("pw", pw_value)
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                nets(&["vdd", "g", "0", "0"]),
                "nmos",
            )
            .unwrap()
            .with_parameter("w", "pw")
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["g", "0"]), "1k").unwrap(),
        )
        .unwrap()
}

fn fetdev_project(pw_value: &str) -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "device-package-fetdev-demo",
        icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &fetdev(pw_value)).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn builtin_scaffold_packages_carry_no_parameter_bounds() {
    // The documented bound: every MCP-reachable structural package
    // defines `w`/`l` as unbounded numbers and declares no
    // resistor/capacitor definitions, so no min/max enforcement can
    // fire via MCP today (pack-sourced packages are a later phase).
    for name in ["sky130_style", "gf180_style"] {
        let package = device_package(name).unwrap_or_else(|| panic!("{name} resolves"));
        for device_name in ["nmos", "pmos"] {
            let device = package.device(device_name).expect("mosfet device");
            for parameter in ["w", "l"] {
                let definition = device
                    .parameter_defs
                    .iter()
                    .find(|definition| definition.name == parameter)
                    .unwrap_or_else(|| panic!("{device_name} defines {parameter}"));
                assert_eq!(definition.min, None, "{name} {device_name} {parameter} min");
                assert_eq!(definition.max, None, "{name} {device_name} {parameter} max");
            }
        }
        for device_name in ["res", "cap"] {
            assert!(
                package
                    .device(device_name)
                    .expect("two-terminal device")
                    .parameter_defs
                    .is_empty(),
                "{name} {device_name} carries no definitions"
            );
        }
    }
}

#[test]
fn simulate_schematic_mode_validation_fires_and_persists_nothing() {
    // `w` resolves to `banana`, which violates the scaffold `nmos`
    // definition's number clause: the threaded package validation
    // rejects it by name at `-32001` before any run, so the
    // `persist:true` request stores nothing.
    let root = fetdev_project("banana");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("'M1'"), "{message}");
    assert!(message.contains("parameter 'w'"), "{message}");
    assert!(
        message.contains("a finite number (SPICE value)"),
        "{message}"
    );
    assert!(message.contains("found 'banana'"), "{message}");
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_parameters_branch_validation_fires_and_persists_nothing() {
    // The run-only override resolves `w` to `banana`: the
    // parameters branch threads the same package through its
    // flatten and its netlist run, so it rejects by name at
    // `-32001` and persists nothing.
    let root = fetdev_project("2u");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"name\":\"fetdev\",\"analysis\":\"op\",\"persist\":true,\
             \"parameters\":{\"pw\":\"banana\"}}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("parameter 'w'"), "{message}");
    assert!(message.contains("found 'banana'"), "{message}");
    assert!(!root.join(".icstudio/results").exists());
    let stored = SchematicStore::open(&root, "fetdev").unwrap();
    assert_eq!(
        stored.parameters().get("pw").map(String::as_str),
        Some("2u"),
        "the stored schematic is never modified"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_netlist_mode_validation_fires_by_name() {
    // A raw netlist whose `M1` carries a non-number `w`: the
    // netlist branch threads the request package into the
    // package-aware netlist entry, which rejects it by name.
    let root = fetdev_project("2u");
    std::fs::write(
        root.join("fet.spice"),
        "FetDev\n\
         .subckt fetdev vdd g 0\n\
         V1 vdd 0 1.8\n\
         M1 vdd g 0 0 nmos w=banana l=0.15u\n\
         R1 g 0 1k\n\
         .ends fetdev\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"netlist\":\"fet.spice\",\"analysis\":\"op\",\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("'M1'"), "{message}");
    assert!(message.contains("parameter 'w'"), "{message}");
    assert!(message.contains("found 'banana'"), "{message}");
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_passing_package_threading_is_byte_identical_and_unbounded_w_passes() {
    let root = fetdev_project("2u");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let run = |arguments: &str| {
        let responses = serve(&server, &[tool_call(1, "simulate", arguments)]);
        structured(&responses[0]).clone()
    };
    let absent = run("{\"name\":\"fetdev\",\"analysis\":\"op\"}");
    let explicit_default =
        run("{\"name\":\"fetdev\",\"analysis\":\"op\",\"package\":\"sky130_style\"}");
    let explicit_other =
        run("{\"name\":\"fetdev\",\"analysis\":\"op\",\"package\":\"gf180_style\"}");
    // Validation-only threading: absent, explicit-default, and the
    // other scaffold all produce the identical summary (run id
    // included) -- the package is not folded into run identity.
    assert_eq!(absent, explicit_default);
    assert_eq!(absent, explicit_other);
    // The scaffold `w` definition is unbounded, so an arbitrarily
    // large width passes validation (no min/max enforcement is
    // reachable via MCP -- see the bounds assertion above) and the
    // run succeeds.
    let huge = run("{\"name\":\"fetdev\",\"analysis\":\"op\",\
         \"parameters\":{\"pw\":\"999u\"}}");
    assert_eq!(huge.get("analysis").and_then(JsonValue::as_str), Some("op"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_thread_package_validation_and_persist_nothing_for_the_failing_corner() {
    // Sweeping `pw` over a valid and a non-number value: the valid
    // corner measures and persists (measure-first); the invalid
    // corner's error slot carries the verbatim validation message
    // and its `persistedRuns` entry is null, with only the valid
    // corner's run stored.
    let root = fetdev_project("2u");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"fetdev\",\"param\":\"pw\",\
             \"values\":[\"2u\",\"banana\"],\"measure\":\"vdd\",\"persist\":true}",
        )],
    );
    let body = structured(&responses[0]).clone();
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(1));
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 2);
    assert_eq!(corners[0].get("error"), Some(&JsonValue::Null));
    let voltage = corners[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("valid corner value");
    assert!((voltage - 1.8).abs() < 1e-6, "corner value {voltage}");
    assert_eq!(corners[1].get("value"), Some(&JsonValue::Null));
    let error = corners[1]
        .get("error")
        .and_then(JsonValue::as_str)
        .expect("failing corner error");
    assert!(error.contains("parameter 'w'"), "{error}");
    assert!(error.contains("found 'banana'"), "{error}");
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 2);
    let run_id = persisted[0].as_str().expect("valid corner persisted run");
    assert_eq!(persisted[1], JsonValue::Null);
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(
        listed,
        [run_id.to_string()],
        "only the valid corner stored a run"
    );
    let stored = SchematicStore::open(&root, "fetdev").unwrap();
    assert_eq!(stored.revision(), 1);
    assert_eq!(
        stored.parameters().get("pw").map(String::as_str),
        Some("2u")
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Saves the bounded pack (`nmos.w` in `[100n, 10u]`) under
/// `<root>/pdk-registry/bounded_pack` and returns the registry
/// argument, relative to the active project as the tools require.
fn save_bounded_pack(root: &std::path::Path) -> String {
    let mut pack =
        icstudio_pdk::PdkPack::from_device_package(&icstudio_pdk::DevicePackage::sky130_style())
            .expect("scaffold pack");
    pack.name = "bounded_pack".to_string();
    for device in &mut pack.devices {
        if device.name == "nmos" {
            for definition in &mut device.parameter_defs {
                if definition.name == "w" {
                    definition.min = Some("100n".to_string());
                    definition.max = Some("10u".to_string());
                }
            }
        }
    }
    pack.validate().expect("bounded pack is valid");
    icstudio_pdk::PdkPack::save(&root.join("pdk-registry").join("bounded_pack"), &pack)
        .expect("bounded pack saves");
    "pdk-registry".to_string()
}

#[test]
fn experiment_corners_bounded_pack_rejects_999u_per_corner_and_stores_nothing() {
    // The structural selection on `experiment.corners` mirrors
    // `simulate`: a bounded registry pack makes the `w` max bound
    // fire in the corner's error slot (the arm's usual checked
    // channel), and `persist:true` stores nothing for the failed
    // corner. Without the selection `999u` passes unbounded.
    let root = fetdev_project("2u");
    let registry = save_bounded_pack(&root);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"fetdev\",\"param\":\"pw\",\
             \"values\":[\"999u\"],\"measure\":\"vdd\"}",
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            &format!(
                "{{\"schematic\":\"fetdev\",\"param\":\"pw\",\
                 \"values\":[\"999u\"],\"measure\":\"vdd\",\"persist\":true,\
                 \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"{registry}\"}}"
            ),
        )],
    );
    let body = structured(&responses[0]).clone();
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(1));
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 1);
    assert_eq!(corners[0].get("value"), Some(&JsonValue::Null));
    let error = corners[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .expect("corner error");
    assert!(
        error.contains(
            "instance 'M1' parameter 'w': expected a number <= '10u' \
             (max bound of parameter definition 'w'), found '999u'"
        ),
        "{error}"
    );
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0], JsonValue::Null);
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_corners_device_package_arguments_and_byte_identical_scaffold() {
    // Argument discipline mirrors `simulate`: wrong-typed, empty,
    // unknown-scaffold, unpaired-registry, and escaping-registry
    // shapes are `-32602` before the active-project `-32003`, and a
    // well-formed selection without an active project is `-32003`.
    let unconfigured = McpServer::new(unique_temp(), None);
    for arguments in [
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"acme\"}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"pdkRegistry\":\"pdk-registry\"}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":42}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":null}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"bounded_pack\",\"pdkRegistry\":42}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"\"}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"bounded_pack\",\
         \"pdkRegistry\":\"../outside\"}",
    ] {
        let responses = serve(
            &unconfigured,
            &[tool_call(1, "experiment.corners", arguments)],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32602,
            "{arguments}: {:?}",
            responses[0]
        );
    }
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
             \"measure\":\"vdd\",\"devicePackage\":\"acme\"}",
        )],
    );
    assert!(error_message(&responses[0]).contains(
        "invalid 'devicePackage': unknown device package 'acme'; \
         expected 'sky130_style' or 'gf180_style'"
    ));
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
             \"measure\":\"vdd\",\"pdkRegistry\":\"pdk-registry\"}",
        )],
    );
    let message = error_message(&responses[0]);
    assert!(
        message.contains("pdkRegistry") && message.contains("requires devicePackage"),
        "{message}"
    );
    for arguments in [
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"gf180_style\"}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"bounded_pack\",\
         \"pdkRegistry\":\"pdk-registry\"}",
    ] {
        let responses = serve(
            &unconfigured,
            &[tool_call(1, "experiment.corners", arguments)],
        );
        assert_eq!(error_code(&responses[0]), -32003, "{arguments}");
    }

    // Absent and explicit scaffolds are byte-identical (validation-only).
    let root = fetdev_project("2u");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let run = |arguments: &str| {
        let responses = serve(&server, &[tool_call(1, "experiment.corners", arguments)]);
        structured(&responses[0]).clone()
    };
    let absent =
        run("{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\"measure\":\"vdd\"}");
    for arguments in [
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"sky130_style\"}",
        "{\"schematic\":\"fetdev\",\"param\":\"pw\",\"values\":[\"2u\"],\
         \"measure\":\"vdd\",\"devicePackage\":\"gf180_style\"}",
    ] {
        assert_eq!(run(arguments), absent, "{arguments}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_run_saved_device_package_synthesis_validates_and_refuses_unpaired() {
    // A hand-written saved corners spec carrying the pair passes
    // both through `experiment_run_arguments`: the bound fires per
    // corner at run time and the spec's `persist:true` stores
    // nothing. An unpaired saved spec is refused at open by the
    // store validator, naming the missing partner.
    let root = fetdev_project("2u");
    let registry = save_bounded_pack(&root);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let experiments = root.join(".icstudio").join("experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("bounded-corners.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"fetdev\",\
             \"param\":\"pw\",\"values\":[\"999u\"],\"measure\":\"vdd\",\
             \"devicePackage\":\"bounded_pack\",\"pdkRegistry\":\"{registry}\",\
             \"persist\":true}}}}"
        ),
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.run",
            "{\"name\":\"bounded-corners\"}",
        )],
    );
    let body = structured(&responses[0]).clone();
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(1));
    let corners = body
        .get("corners")
        .and_then(|value| value.as_array())
        .expect("corners array");
    let error = corners[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .expect("corner error");
    assert!(
        error.contains("expected a number <= '10u' (max bound of parameter definition 'w')"),
        "{error}"
    );
    assert!(!root.join(".icstudio/results").exists());

    std::fs::write(
        experiments.join("unpaired.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"fetdev\",\
             \"param\":\"pw\",\"values\":[\"2u\"],\"measure\":\"vdd\",\
             \"pdkRegistry\":\"{registry}\"}}}}"
        ),
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.run", "{\"name\":\"unpaired\"}")],
    );
    // An unpaired stored spec is an invalid user spec (`-32602`, like
    // the direct `experiment.corners` refusal of the same pair).
    assert_eq!(error_code(&responses[0]), -32602, "{:?}", responses[0]);
    let message = error_message(&responses[0]);
    assert!(
        message.contains(
            "invalid experiment 'unpaired': invalid spec for kind 'corners': \
             'pdkRegistry' requires 'devicePackage'"
        ),
        "{message}"
    );
    let _ = std::fs::remove_dir_all(root);
}
