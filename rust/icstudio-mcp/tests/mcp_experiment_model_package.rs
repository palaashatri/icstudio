//! MCP experiment tools: the optional `modelPackage` argument on
//! `experiment.montecarlo|optimize|sensitivity|yield` (and its shared
//! validation/schema surface on all five experiment tools), exercised
//! on the BSIM4 NMOS fixture: direction-equality against `simulate`'s
//! Level-1 vs BSIM4 drain at the same bias, the BSIM4 card-derived
//! hot direction at 125 C, absent/explicit-Level-1 byte-identical
//! legacy, and bad values refused `-32602` before `-32003`.
//! (`experiment.corners`' electrical test lives in
//! `mcp_experiment_corners.rs` with its fixture; history descriptors
//! and saved-spec threading live in their own files.)

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-model-package-{}-{}",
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

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from
/// the schematic parameters `rval`/`r2val` (both `1k`).
fn parameterized_divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

/// A resistor-load NMOS stage: 1.8 V through `rval` (default 10k) to
/// drain `d`, gate biased at 0.6 V, source grounded (the fixture the
/// `experiment.corners` BSIM4 tests use).
fn bsim_divider() -> Schematic {
    Schematic::new("bsimnmos")
        .unwrap()
        .with_port("d")
        .unwrap()
        .with_parameter("rval", "10k")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VG", DeviceKind::VoltageSource, nets(&["g", "0"]), "0.6").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("RD", DeviceKind::Resistor, nets(&["vdd", "d"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["d", "g", "0", "0"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
}

fn project_with(schematic: &Schematic, label: &str, seed: u64) -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        label,
        icstudio_project::ObjectId::new(seed, seed ^ 0x5a5a_5a5a_5a5a_5a5a),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn simulate_node_voltage(summary: &JsonValue, node: &str) -> f64 {
    summary
        .get("nodeVoltages")
        .expect("node voltages")
        .as_array()
        .expect("node voltage array")
        .iter()
        .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some(node))
        .and_then(|entry| entry.get("voltage"))
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("node '{node}' has no voltage"))
}

/// The BSIM4 demo card's temperature direction, derived from its
/// fields (as in the `simulate`/`experiment.corners` tests): KT1 =
/// -1e-3 V/K lowers Vth by ~98 mV at 125 C, while UTE = -1.5 scales
/// mobility by (398.15/300.15)^-1.5 ~= 0.65; at this fixture's bias
/// the overdrive growth outweighs the mobility factor, so the drain
/// current rises and the drain node falls when hot.
fn assert_bsim4_card_hot_direction() {
    let package = icstudio_models::DeviceModelPackage::open_demo_bsim4();
    let card = match package.device("nmos") {
        Some(icstudio_models::DeviceModel::Bsim4(card)) => card,
        other => panic!("open_demo_bsim4 nmos must be a BSIM4 card: {other:?}"),
    };
    assert!(card.kt1 < 0.0, "KT1 {} must lower Vth when hot", card.kt1);
    assert!(
        card.ute < 0.0,
        "UTE {} must lower mobility when hot",
        card.ute
    );
    let hot_kelvin = 125.0 + 273.15;
    let vth_shift = card.kt1 * (hot_kelvin - card.temperature_k);
    assert!(
        (vth_shift + 0.098).abs() < 1e-6,
        "Vth shift at 125 C: {vth_shift}"
    );
    let mobility_factor = (hot_kelvin / card.temperature_k).powf(card.ute);
    assert!(
        (0.6..0.7).contains(&mobility_factor),
        "mobility factor at 125 C: {mobility_factor}"
    );
}

/// `simulate` drains at the fixture's default bias (rval=10k):
/// Level-1, BSIM4 nominal, and BSIM4 at 125 C. The Level-1 -> BSIM4
/// direction is a characterization of this fixture (asserted with a
/// margin); the hot fall is the card-derived direction above.
fn simulate_drains(server: &McpServer) -> (f64, f64, f64) {
    let responses = serve(
        server,
        &[
            tool_call(1, "simulate", "{\"name\":\"bsimnmos\",\"analysis\":\"op\"}"),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                3,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125}",
            ),
        ],
    );
    let level1 = simulate_node_voltage(structured(&responses[0]), "d");
    let bsim4 = simulate_node_voltage(structured(&responses[1]), "d");
    let hot = simulate_node_voltage(structured(&responses[2]), "d");
    assert!(
        bsim4 > level1 + 0.01,
        "BSIM4 drain {bsim4} must sit above the Level-1 drain {level1} at this bias"
    );
    assert!(
        hot < bsim4 - 0.05,
        "BSIM4 hot drain {hot} should fall well below nominal {bsim4} (card direction)"
    );
    (level1, bsim4, hot)
}

#[test]
fn montecarlo_model_package_bsim4_direction_equality_and_temperature_compose() {
    assert_bsim4_card_hot_direction();
    let root = project_with(&bsim_divider(), "mc-model-package-bsim", 0x1111);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (sim_level1, sim_bsim4, _sim_hot) = simulate_drains(&server);

    let base = |suffix: &str| {
        format!(
            "{{\"schematic\":\"bsimnmos\",\"measure\":\"d\",\"seed\":42,\"samples\":2,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":10000,\"stddev\":0}}}}]{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(10, "experiment.montecarlo", &base("")),
            tool_call(
                11,
                "experiment.montecarlo",
                &base(",\"modelPackage\":\"open_demo_level1\""),
            ),
            tool_call(
                12,
                "experiment.montecarlo",
                &base(",\"modelPackage\":\"open_demo_bsim4\""),
            ),
            tool_call(
                13,
                "experiment.montecarlo",
                &base(",\"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125"),
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let explicit = structured(&responses[1]).clone();
    let bsim4 = structured(&responses[2]).clone();
    let hot = structured(&responses[3]).clone();
    // Absent/explicit Level-1: byte-identical legacy structured result.
    assert_eq!(absent, explicit);
    for body in [&absent, &bsim4, &hot] {
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
        assert!(body.get("modelPackage").is_none(), "{body:?}");
    }
    let mean = |body: &JsonValue| {
        body.get("summary")
            .and_then(|summary| summary.get("mean"))
            .and_then(JsonValue::as_f64)
            .expect("summary mean")
    };
    let (level_mean, bsim_mean, hot_mean) = (mean(&absent), mean(&bsim4), mean(&hot));
    // Direction-equality with `simulate` at the same bias: the
    // Level-1 -> BSIM4 move in the samples is the simulate move.
    assert_eq!(
        bsim_mean > level_mean,
        sim_bsim4 > sim_level1,
        "montecarlo BSIM4 mean {bsim_mean} vs Level-1 mean {level_mean}; \
         simulate drains {sim_bsim4} vs {sim_level1}"
    );
    assert_ne!(bsim_mean, level_mean);
    // BSIM4 + 125 C: electrically real, in the card-derived direction.
    assert!(
        hot_mean < bsim_mean - 0.05,
        "hot BSIM4 mean {hot_mean} should fall well below nominal {bsim_mean}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_model_package_bsim4_direction_equality_and_temperature_compose() {
    assert_bsim4_card_hot_direction();
    let root = project_with(&bsim_divider(), "opt-model-package-bsim", 0x2222);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (_sim_level1, sim_bsim4, sim_hot) = simulate_drains(&server);
    // Monotonicity at this bias: BSIM4 drain falls as RD grows, so a
    // model whose drain sits higher at the same R needs a larger R
    // to reach the same target, and the hot model needs a smaller R
    // than nominal BSIM4.
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"parameters\":{\"rval\":\"5000\"}}",
            ),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"parameters\":{\"rval\":\"20000\"}}",
            ),
        ],
    );
    let drain_r5k = simulate_node_voltage(structured(&responses[0]), "d");
    let drain_r20k = simulate_node_voltage(structured(&responses[1]), "d");
    assert!(
        drain_r5k > drain_r20k,
        "BSIM4 drain must fall as RD grows: {drain_r5k} at 5k vs {drain_r20k} at 20k"
    );
    assert!(sim_hot < sim_bsim4, "hot drain below nominal BSIM4 drain");

    let base = |suffix: &str| {
        format!(
            "{{\"schematic\":\"bsimnmos\",\"measure\":\"d\",\"target\":1.0,\
             \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":30000,\"start\":10000}}],\
             \"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(10, "experiment.optimize", &base("")),
            tool_call(
                11,
                "experiment.optimize",
                &base(",\"modelPackage\":\"open_demo_level1\""),
            ),
            tool_call(
                12,
                "experiment.optimize",
                &base(",\"modelPackage\":\"open_demo_bsim4\""),
            ),
            tool_call(
                13,
                "experiment.optimize",
                &base(",\"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125"),
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let explicit = structured(&responses[1]).clone();
    let bsim4 = structured(&responses[2]).clone();
    let hot = structured(&responses[3]).clone();
    // Absent/explicit Level-1: byte-identical, persisted run included
    // (spice folds the model package into run identity).
    assert_eq!(absent, explicit);
    for body in [&absent, &bsim4, &hot] {
        assert!(body.get("modelPackage").is_none(), "{body:?}");
        assert_eq!(body.get("persistError"), None, "{body:?}");
        let objective = body
            .get("objective")
            .and_then(JsonValue::as_f64)
            .expect("finite objective");
        assert!(objective < 1e-6, "objective {objective} must converge");
    }
    let best_rval = |body: &JsonValue| {
        body.get("parameters")
            .and_then(|parameters| parameters.get("rval"))
            .and_then(JsonValue::as_f64)
            .expect("best rval")
    };
    let (level_best, bsim_best, hot_best) =
        (best_rval(&absent), best_rval(&bsim4), best_rval(&hot));
    assert!(
        bsim_best > level_best,
        "BSIM4 drain sits higher at every R, so reaching target 1.0 needs a larger \
         RD: BSIM4 best {bsim_best} vs Level-1 best {level_best}"
    );
    assert!(
        hot_best < bsim_best,
        "hot drain sits lower at every R, so reaching target 1.0 needs a smaller \
         RD than nominal BSIM4: hot best {hot_best} vs BSIM4 best {bsim_best}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_model_package_bsim4_direction_equality_and_temperature_compose() {
    assert_bsim4_card_hot_direction();
    let root = project_with(&bsim_divider(), "sens-model-package-bsim", 0x3333);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (sim_level1, sim_bsim4, _sim_hot) = simulate_drains(&server);

    let base = |suffix: &str| {
        format!(
            "{{\"schematic\":\"bsimnmos\",\"measure\":\"d\",\"parameters\":[\"rval\"],\
             \"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(10, "experiment.sensitivity", &base("")),
            tool_call(
                11,
                "experiment.sensitivity",
                &base(",\"modelPackage\":\"open_demo_level1\""),
            ),
            tool_call(
                12,
                "experiment.sensitivity",
                &base(",\"modelPackage\":\"open_demo_bsim4\""),
            ),
            tool_call(
                13,
                "experiment.sensitivity",
                &base(",\"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125"),
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let explicit = structured(&responses[1]).clone();
    let bsim4 = structured(&responses[2]).clone();
    let hot = structured(&responses[3]).clone();
    assert_eq!(absent, explicit);
    let nominal = |body: &JsonValue| {
        body.get("nominal")
            .and_then(JsonValue::as_f64)
            .expect("nominal output")
    };
    let value = |body: &JsonValue| {
        body.get("sensitivities")
            .and_then(JsonValue::as_array)
            .expect("sensitivities array")[0]
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sensitivity value")
    };
    let (level_nominal, bsim_nominal, hot_nominal) =
        (nominal(&absent), nominal(&bsim4), nominal(&hot));
    assert_eq!(
        bsim_nominal > level_nominal,
        sim_bsim4 > sim_level1,
        "sensitivity nominal BSIM4 {bsim_nominal} vs Level-1 {level_nominal}; \
         simulate drains {sim_bsim4} vs {sim_level1}"
    );
    assert_ne!(bsim_nominal, level_nominal);
    assert!(
        hot_nominal < bsim_nominal - 0.05,
        "hot BSIM4 nominal {hot_nominal} should fall well below nominal {bsim_nominal}"
    );
    // RD pulls the drain down, so every relative sensitivity is
    // negative; the BSIM4 and hot values differ from their nominal
    // counterparts (the package threads into every evaluation).
    for body in [&absent, &bsim4, &hot] {
        assert!(body.get("modelPackage").is_none(), "{body:?}");
        assert!(
            value(body) < 0.0,
            "drain sensitivity must be negative: {body:?}"
        );
    }
    assert_ne!(value(&bsim4), value(&absent));
    assert_ne!(value(&hot), value(&bsim4));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_model_package_bsim4_direction_equality_and_temperature_compose() {
    assert_bsim4_card_hot_direction();
    let root = project_with(&bsim_divider(), "yield-model-package-bsim", 0x4444);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (sim_level1, sim_bsim4, sim_hot) = simulate_drains(&server);
    // A spec whose low bound sits between the Level-1 and BSIM4
    // drains (derived from the simulate drains in-test): BSIM4
    // samples pass, Level-1 samples fail, and the hot BSIM4 drain
    // falls below the bound again.
    let spec_low = (sim_level1 + sim_bsim4) / 2.0;
    assert!(
        sim_hot < spec_low,
        "hot drain {sim_hot} below spec low {spec_low}"
    );
    assert!(sim_bsim4 > spec_low && spec_low > sim_level1);

    let base = |suffix: &str| {
        format!(
            "{{\"schematic\":\"bsimnmos\",\"measure\":\"d\",\"seed\":42,\"samples\":2,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":10000,\"stddev\":0}}}}],\
             \"spec\":{{\"low\":{spec_low},\"high\":1.8}},\"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(10, "experiment.yield", &base("")),
            tool_call(
                11,
                "experiment.yield",
                &base(",\"modelPackage\":\"open_demo_level1\""),
            ),
            tool_call(
                12,
                "experiment.yield",
                &base(",\"modelPackage\":\"open_demo_bsim4\""),
            ),
            tool_call(
                13,
                "experiment.yield",
                &base(",\"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125"),
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let explicit = structured(&responses[1]).clone();
    let bsim4 = structured(&responses[2]).clone();
    let hot = structured(&responses[3]).clone();
    assert_eq!(absent, explicit);
    for body in [&absent, &bsim4, &hot] {
        assert!(body.get("modelPackage").is_none(), "{body:?}");
        assert_eq!(
            body.get("failedMeasures").and_then(JsonValue::as_i64),
            Some(0)
        );
    }
    assert_eq!(absent.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(absent.get("yield").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(bsim4.get("passing").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(bsim4.get("yield").and_then(JsonValue::as_f64), Some(1.0));
    assert_eq!(hot.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_ne!(
        bsim4.get("persistedRuns"),
        absent.get("persistedRuns"),
        "the model package must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn model_package_bad_values_are_rejected_before_the_active_project_check_on_all_five_tools() {
    let root = project_with(&parameterized_divider(), "mp-bad-demo", 0x5555);
    // No active project: every bad `modelPackage` is still `-32602`
    // naming `modelPackage` (before `-32003`), and a valid one
    // reaches the `-32003` check.
    let unconfigured = McpServer::new(root.clone(), None);
    let templates: &[(&str, &str)] = &[
        (
            "experiment.corners",
            "{{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",\"modelPackage\":{}}}",
        ),
        (
            "experiment.montecarlo",
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1000,\"high\":3000}}}}],\"modelPackage\":{}}}",
        ),
        (
            "experiment.optimize",
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}}],\"modelPackage\":{}}}",
        ),
        (
            "experiment.sensitivity",
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\"modelPackage\":{}}}",
        ),
        (
            "experiment.yield",
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1000,\"high\":3000}}}}],\"spec\":{{\"low\":0.25,\"high\":0.5}},\"modelPackage\":{}}}",
        ),
    ];
    let bad_values = ["\"acme\"", "42", "null", "\"\""];
    // The templates use format-style doubled braces with one `{}`
    // placeholder; render them by collapsing the doubled braces.
    let render = |template: &str, value: &str| {
        template
            .replace("{{", "{")
            .replace("}}", "}")
            .replace("{}", value)
    };
    let mut requests: Vec<String> = Vec::new();
    let mut id = 10u64;
    for (tool, template) in templates {
        for bad in bad_values {
            requests.push(tool_call(id, tool, &render(template, bad)));
            id += 1;
        }
        requests.push(tool_call(
            id,
            tool,
            &render(template, "\"open_demo_bsim4\""),
        ));
        id += 1;
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), requests.len());
    let mut index = 0usize;
    for (tool, _template) in templates {
        for (bad_index, bad) in bad_values.iter().enumerate() {
            let response = &responses[index];
            assert_eq!(
                error_code(response),
                -32602,
                "{tool} bad value {bad}: {response:?}"
            );
            let message = error_message(response);
            assert!(
                message.contains("modelPackage"),
                "{tool} bad value {bad}: {message}"
            );
            if bad_index == 0 {
                assert!(
                    message.contains("unknown model package 'acme'"),
                    "{tool}: {message}"
                );
                assert!(
                    message.contains("'open_demo_level1'") && message.contains("'open_demo_bsim4'"),
                    "{tool} unknown name must echo the expected set: {message}"
                );
            }
            if bad_index == bad_values.len() - 1 {
                assert!(
                    message.contains("unknown model package ''"),
                    "{tool} empty name: {message}"
                );
            }
            index += 1;
        }
        assert_eq!(
            error_code(&responses[index]),
            -32003,
            "{tool} valid modelPackage must reach the active-project check: {:?}",
            responses[index]
        );
        index += 1;
    }
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_entries_advertise_optional_model_package() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    for name in [
        "experiment.corners",
        "experiment.montecarlo",
        "experiment.optimize",
        "experiment.sensitivity",
        "experiment.yield",
    ] {
        let tool = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("{name} tool"));
        let schema = tool.get("inputSchema").expect("inputSchema");
        let model_package = schema
            .get("properties")
            .and_then(|properties| properties.get("modelPackage"))
            .unwrap_or_else(|| panic!("{name} modelPackage property"));
        assert_eq!(
            model_package.get("type").and_then(JsonValue::as_str),
            Some("string"),
            "{name}: {model_package:?}"
        );
        assert_eq!(
            model_package.get("default"),
            Some(&JsonValue::String("open_demo_level1".to_string())),
            "{name}: {model_package:?}"
        );
        let enum_values: Vec<&str> = model_package
            .get("enum")
            .and_then(JsonValue::as_array)
            .expect("modelPackage enum")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert_eq!(
            enum_values,
            ["open_demo_level1", "open_demo_bsim4"],
            "{name}"
        );
        let description = model_package
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("modelPackage description");
        assert!(
            description.contains("open_demo_bsim4"),
            "{name}: {description}"
        );
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(
            !required.contains(&"modelPackage"),
            "{name} modelPackage must be optional: {required:?}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
