//! MCP `experiment.*` autonomous PAC/PXF/PNoise trajectory
//! selection (`pacAutonomous`/`pxfAutonomous`/`pnoiseAutonomous`):
//! `true` selects the autonomous-PSS shooting trajectory at the
//! mode's steps (`pacSteps`/`pxfSteps`/`pnoiseSteps` > 0, required
//! at validation), with the stored period as the initial-period
//! guess; absent/`false` is the legacy HB/driven-PSS trajectory
//! byte-identically (descriptor, run ids). Covers the ring
//! corners PAC endpoint (typed == flattened, solved-period rho-safe
//! frequencies against a standalone autonomous PSS, descriptor
//! hash with the autonomous member before the steps member), PXF /
//! PNoise autonomous spots and the core rho refusal at the solved
//! fundamental, Monte Carlo / yield / sensitivity / optimize spots,
//! the full validation matrix on all five kinds (wrong types,
//! true-without-steps, true-steps-0, steps floor deferred when
//! autonomous, grouping, mutual exclusions, guess-DC-crossing
//! accepted-at-validation when autonomous vs refused when not),
//! saved-spec synthesis equality with direct calls (including
//! explicit-false), the store-validator save refusal, the stray
//! props on non-experiment tools, and the additive `tools/list`
//! schemas at their decided placements.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    AccuracyMode, AutonomousPssOptions, DEFAULT_DEVICE_PACKAGE, DEFAULT_MODEL_PACKAGE, load_circuit,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-autonomous-{label}-{}-{}",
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

fn rel_close(actual: f64, expected: f64, band: f64) -> bool {
    (actual - expected).abs() <= band * expected.abs()
}

/// Stored three-inverter ring with its capacitors taken from the
/// declared parameter `cload` (so corners/Monte Carlo can sweep
/// it), a one-shot kick, and a zero-DC current probe `IPROBE` at
/// `n1` (the `mcp_experiment_pss_auto` ring plus the
/// `mcp_simulate_autonomous` probe; a voltage probe would pin a
/// ring node).
fn ring() -> Schematic {
    let mut schematic = Schematic::new("ring")
        .unwrap()
        .with_parameter("cload", "10p")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap();
    let nodes = ["n1", "n2", "n3"];
    for index in 0..3 {
        let input = nodes[index];
        let output = nodes[(index + 1) % 3];
        schematic = schematic
            .with_instance(
                Instance::primitive(
                    format!("MN{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "0", "0"]),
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
                    format!("MP{index}"),
                    DeviceKind::Mosfet,
                    nets(&[output, input, "vdd", "vdd"]),
                    "pmos",
                )
                .unwrap()
                .with_parameter("w", "2u")
                .unwrap()
                .with_parameter("l", "0.15u")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("CL{index}"),
                    DeviceKind::Capacitor,
                    nets(&[output, "0"]),
                    "cload",
                )
                .unwrap(),
            )
            .unwrap();
    }
    schematic
        .with_instance(
            Instance::primitive("KICK", DeviceKind::CurrentSource, nets(&["n1", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,100u,0,0,2n,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("IPROBE", DeviceKind::CurrentSource, nets(&["n1", "0"]), "0")
                .unwrap(),
        )
        .unwrap()
}

fn rising_crossings(times: &[f64], values: &[f64], level: f64) -> Vec<f64> {
    let mut crossings = Vec::new();
    for index in 1..values.len() {
        if values[index - 1] < level && values[index] >= level {
            let span = values[index] - values[index - 1];
            let fraction = if span > 0.0 {
                (level - values[index - 1]) / span
            } else {
                0.0
            };
            crossings.push(times[index - 1] + fraction * (times[index] - times[index - 1]));
        }
    }
    crossings
}

/// Crossing-estimated period of the stored ring: the guess every
/// autonomous call below passes.
fn ring_period_guess(root: &std::path::Path) -> f64 {
    let circuit =
        load_circuit(root, "ring", DEFAULT_DEVICE_PACKAGE, DEFAULT_MODEL_PACKAGE).unwrap();
    let tran = circuit.transient(5.0e-12, 2.0e-7).unwrap();
    let crossings = rising_crossings(&tran.times, tran.trace("n1").unwrap(), 0.9);
    assert!(crossings.len() >= 3, "schematic ring does not oscillate");
    let tail = &crossings[crossings.len() - 4..];
    (tail.last().unwrap() - tail.first().unwrap()) / (tail.len() - 1) as f64
}

/// Standalone autonomous PSS period at the given guess/steps
/// (Moderate accuracy, the MCP default; the core pac/pxf/pnoise
/// autonomous acquisition builds its options exactly this way).
fn standalone_solved_period(root: &std::path::Path, guess: f64, steps: usize) -> f64 {
    let circuit =
        load_circuit(root, "ring", DEFAULT_DEVICE_PACKAGE, DEFAULT_MODEL_PACKAGE).unwrap();
    let options = AutonomousPssOptions {
        initial_period: guess,
        steps_per_period: steps,
        ..AutonomousPssOptions::default()
    };
    circuit
        .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
        .unwrap()
        .period
}

fn ring_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-autonomous-demo",
        icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &ring()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

const RING_STEPS: usize = 200;
const SPOT_STEPS: usize = 100;

/// The rho-safe PAC fragment for the ring at the solved period's
/// 1.1..1.3 harmonics (clear of the rho >= 0.03 guard even under
/// guess/solved drift).
fn ring_pac_fragment(
    guess: f64,
    solved: f64,
    source: &str,
    steps: usize,
    autonomous: &str,
) -> String {
    let f0 = 1.0 / solved;
    format!(
        "\"pacPeriod\":{guess:e},\"pacHarmonics\":3,\"pacInputSource\":\"{source}\",\
         \"pacStartFrequency\":{:e},\"pacStopFrequency\":{:e},\"pacPoints\":2,\
         \"pacSteps\":{steps}{autonomous}",
        f0 * 1.1,
        f0 * 1.3
    )
}

fn corner_values(body: &JsonValue) -> Vec<f64> {
    body.get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array")
        .iter()
        .map(|corner| {
            assert_eq!(corner.get("error"), Some(&JsonValue::Null), "{corner:?}");
            corner
                .get("value")
                .and_then(JsonValue::as_f64)
                .expect("corner value")
        })
        .collect()
}

fn persisted_run_id(body: &JsonValue) -> String {
    body.get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id")
        .to_string()
}

#[test]
fn corners_autonomous_pac_ring_typed_equals_flattened_and_descriptor() {
    let root = ring_project("corners");
    let guess = ring_period_guess(&root);
    let solved = standalone_solved_period(&root, guess, RING_STEPS);
    let f0 = 1.0 / solved;
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let pac_typed = ring_pac_fragment(
        guess,
        solved,
        "IPROBE",
        RING_STEPS,
        ",\"pacAutonomous\":true",
    );
    let pac_bound = ring_pac_fragment(
        guess,
        solved,
        "I_IPROBE",
        RING_STEPS,
        ",\"pacAutonomous\":true",
    );
    let corners = |fragment: &str| {
        format!(
            "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
             \"measure\":\"n1\",{fragment},\"persist\":true}}"
        )
    };
    let responses = serve(
        &server,
        &[
            // The simulate autonomous PAC at the same
            // guess/steps/frequencies/probe: the experiment
            // measure reads the same k=0 first sample.
            tool_call(
                1,
                "simulate",
                &format!(
                    "{{\"name\":\"ring\",\"analysis\":\"pac\",\"period\":{guess:e},\
                     \"harmonics\":3,\"inputSource\":\"IPROBE\",\
                     \"startFrequency\":{:e},\"stopFrequency\":{:e},\"points\":2,\
                     \"pacSteps\":{RING_STEPS},\"autonomous\":true}}",
                    f0 * 1.1,
                    f0 * 1.3
                ),
            ),
            tool_call(2, "experiment.corners", &corners(&pac_typed)),
            tool_call(3, "experiment.corners", &corners(&pac_bound)),
            // PXF autonomous spot (first probe, steps 100).
            tool_call(
                4,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                     \"measure\":\"n1\",\"pxfPeriod\":{guess:e},\"pxfHarmonics\":3,\
                     \"pxfInputSources\":[\"IPROBE\"],\"pxfStartFrequency\":{:e},\
                     \"pxfStopFrequency\":{:e},\"pxfPoints\":2,\"pxfSteps\":{SPOT_STEPS},\
                     \"pxfAutonomous\":true}}",
                    f0 * 1.1,
                    f0 * 1.3
                ),
            ),
            // PNoise autonomous spot (output density at 1.1*f0).
            tool_call(
                5,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                     \"measure\":\"n1\",\"pnoisePeriod\":{guess:e},\"pnoiseHarmonics\":3,\
                     \"pnoiseFreq\":{:e},\"pnoiseSteps\":{SPOT_STEPS},\
                     \"pnoiseAutonomous\":true}}",
                    f0 * 1.1
                ),
            ),
            tool_call(
                6,
                "experiment.history",
                "{\"schematic\":\"ring\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let simulate = structured(&responses[0]);
    let sim_n1 = simulate
        .get("signals")
        .and_then(JsonValue::as_array)
        .and_then(|signals| {
            signals
                .iter()
                .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some("n1|mag|"))
        })
        .expect("simulate n1|mag| signal");
    let sim_first = sim_n1
        .get("first")
        .and_then(JsonValue::as_f64)
        .expect("simulate n1|mag| first");

    let typed = structured(&responses[1]);
    let bound = structured(&responses[2]);
    let typed_value = corner_values(typed)[0];
    let bound_value = corner_values(bound)[0];
    assert!(
        typed_value.is_finite() && typed_value > 0.0,
        "{typed_value}"
    );
    assert_eq!(
        bound_value, typed_value,
        "typed 'IPROBE' and flattened 'I_IPROBE' must measure identically"
    );
    assert!(
        rel_close(typed_value, sim_first, 1e-4),
        "experiment k0 {typed_value:e} vs simulate autonomous k0 {sim_first:e}"
    );
    // Typed == flattened persisted run id (the same resolved
    // analysis folds the same run identity).
    assert_eq!(
        persisted_run_id(bound),
        persisted_run_id(typed),
        "typed and flattened pacAutonomous runs must fold the same run id"
    );
    let run_id = persisted_run_id(typed);
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pac");
    assert!(
        stored.signals().contains_key("n1|sb+0|mag|"),
        "persisted k=0 signal: {:?}",
        stored.signals().keys().collect::<Vec<_>>()
    );

    // PXF and PNoise autonomous spots measure finite positive
    // values (their own helpers over the autonomous summaries).
    for index in [3usize, 4] {
        let values = corner_values(structured(&responses[index]));
        assert!(
            values[0].is_finite() && values[0] > 0.0,
            "spot {index}: {values:?}"
        );
    }

    // Descriptor: the autonomous member lands after `pacPoints`,
    // before `pacSteps`; only the typed (first) entry is pinned
    // here (the flattened entry spells its bound source instead).
    let num = icstudio_project::experiment_history_number;
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "ring",
        "cload",
        &["10p".to_string()],
        "n1",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pacPeriod\":{},\"pacHarmonics\":3,\"pacInputSource\":\"IPROBE\",\
         \"pacStartFrequency\":{},\"pacStopFrequency\":{},\"pacPoints\":2,\
         \"pacAutonomous\":true,\"pacSteps\":{RING_STEPS}}}",
        num(guess),
        num(f0 * 1.1),
        num(f0 * 1.3)
    ));
    let entries = structured(&responses[5])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 4, "{entries:?}");
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected).as_str()),
        "pacAutonomous descriptor: {expected}"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Sine-RC schematic (the `mcp_experiment_pac` shape) for the
/// explicit-false legacy spots, where the HB PAC trajectory runs
/// analytically in every spelling.
fn rcpac() -> Schematic {
    Schematic::new("rcpac")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "APROBE",
                DeviceKind::VoltageSource,
                nets(&["lo", "in"]),
                "0",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1u").unwrap(),
        )
        .unwrap()
}

const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

#[test]
fn explicit_false_is_legacy_and_saved_equals_direct() {
    let root = unique_temp("explicit-false");
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-autonomous-rc-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcpac()).unwrap();
    assert_eq!(saved.revision(), 1);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let corners = |fragment: &str| {
        format!(
            "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",{fragment},\"persist\":true}}"
        )
    };
    let spec_doc = |fragment: &str| {
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{fragment},\"persist\":true}}}}"
        )
    };
    let false_fragment = format!("{PAC5},\"pacAutonomous\":false");
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &corners(PAC5)),
            tool_call(2, "experiment.corners", &corners(&false_fragment)),
            tool_call(
                3,
                "experiment.save",
                &format!(
                    "{{\"name\":\"rc-false\",\"spec\":{}}}",
                    spec_doc(&false_fragment)
                ),
            ),
            tool_call(4, "experiment.run", "{\"name\":\"rc-false\"}"),
            tool_call(
                5,
                "experiment.history",
                "{\"schematic\":\"rcpac\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let explicit_false = structured(&responses[1]).clone();
    assert_eq!(
        explicit_false, absent,
        "pacAutonomous:false must reproduce the omitted run byte-identically"
    );
    assert_eq!(
        structured(&responses[3]),
        &explicit_false,
        "saved explicit-false run differs from the direct explicit-false call"
    );
    // History: every entry hashes the legacy descriptor (no
    // autonomous member, no steps member).
    let num = icstudio_project::experiment_history_number;
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcpac",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pacPeriod\":{},\"pacHarmonics\":3,\"pacStartFrequency\":{},\
         \"pacStopFrequency\":{},\"pacPoints\":2}}",
        num(1e-3),
        num(300.0),
        num(1700.0)
    ));
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    let entries = structured(&responses[4])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 3, "{entries:?}");
    for entry in entries {
        assert_eq!(
            entry.get("inputHash").and_then(JsonValue::as_str),
            Some(expected_hash.as_str()),
            "explicit-false/absent descriptor must stay legacy: {expected}"
        );
    }

    // The store validator refuses a saved `true` without steps at
    // save time, naming both keys (the landed validator wording).
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "experiment.save",
            &format!(
                "{{\"name\":\"rc-true-nosteps\",\"spec\":{}}}",
                spec_doc(&format!("{PAC5},\"pacAutonomous\":true"))
            ),
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{:?}", responses[0]);
    let message = error_message(&responses[0]);
    for fragment in [
        "'pacAutonomous' requires 'pacSteps'",
        "pacAutonomous is true while pacSteps is absent or 0",
    ] {
        assert!(message.contains(fragment), "{fragment} in: {message}");
    }

    // A hand-written wrong-typed autonomous spec is refused at
    // run (store open / synthesis) naming the boolean shape.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("rc-bad-bool.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{PAC5},\
             \"pacAutonomous\":\"yes\",\"pacSteps\":128}}}}"
        ),
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(7, "experiment.run", "{\"name\":\"rc-bad-bool\"}")],
    );
    let code = error_code(&responses[0]);
    assert!(
        code == -32001 || code == -32602,
        "code {code}: {:?}",
        responses[0]
    );
    assert!(
        error_message(&responses[0]).contains("'pacAutonomous' must be a boolean"),
        "{}",
        error_message(&responses[0])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_autonomous_true_run_equals_direct() {
    let root = ring_project("saved");
    let guess = ring_period_guess(&root);
    let solved = standalone_solved_period(&root, guess, SPOT_STEPS);
    let fragment = ring_pac_fragment(
        guess,
        solved,
        "IPROBE",
        SPOT_STEPS,
        ",\"pacAutonomous\":true",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
         \"measure\":\"n1\",{fragment},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"auto-pac\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                     \"measure\":\"n1\",{fragment},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"auto-pac\"}"),
        ],
    );
    assert_eq!(
        structured(&responses[2]),
        structured(&responses[0]),
        "saved pacAutonomous run differs from the direct call"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pxf_autonomous_rho_refusal_at_the_solved_fundamental() {
    let root = ring_project("rho");
    let guess = ring_period_guess(&root);
    let solved = standalone_solved_period(&root, guess, SPOT_STEPS);
    let f0 = 1.0 / solved;
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            &format!(
                "{{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
                 \"measure\":\"n1\",\"pxfPeriod\":{guess:e},\"pxfHarmonics\":3,\
                 \"pxfInputSources\":[\"IPROBE\"],\"pxfStartFrequency\":{f0:e},\
                 \"pxfStopFrequency\":{f0:e},\"pxfPoints\":1,\
                 \"pxfSteps\":{SPOT_STEPS},\"pxfAutonomous\":true}}"
            ),
        )],
    );
    // The corner fails in its own slot with the core rho guard
    // (the guess-period DC mirror is skipped for autonomous; the
    // solved-period guard owns the bound).
    let body = structured(&responses[0]);
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    let error = corners[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("rho corner error: {body:?}"));
    for fragment in ["PXF autonomous", "f0_solved", "RHO_MIN"] {
        assert!(error.contains(fragment), "{fragment} in: {error}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_yield_sensitivity_optimize_autonomous_spots() {
    let root = ring_project("spots");
    let guess = ring_period_guess(&root);
    let solved = standalone_solved_period(&root, guess, SPOT_STEPS);
    let fragment = ring_pac_fragment(
        guess,
        solved,
        "IPROBE",
        SPOT_STEPS,
        ",\"pacAutonomous\":true",
    );
    // Sensitivity `stepScale` is scaled for `cload` in farads:
    // h = stepScale * 1e-6 * (1 + |x|) with x = 1e-11, so the
    // default would perturb by ~1e-6 F and kill the ring; 1e-7
    // gives h ~= 1e-13 F (1% of nominal).
    let variation = "{\"parameter\":\"cload\",\"normal\":{\"mean\":1e-11,\"stddev\":1e-13}}";
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.montecarlo",
                &format!(
                    "{{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
                     \"variations\":[{variation}],{fragment}}}"
                ),
            ),
            tool_call(
                2,
                "experiment.yield",
                &format!(
                    "{{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
                     \"variations\":[{variation}],\"spec\":{{\"low\":0,\"high\":1000000000}},\
                     {fragment}}}"
                ),
            ),
            tool_call(
                3,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"ring\",\"measure\":\"n1\",\
                     \"parameters\":[\"cload\"],\"stepScale\":1e-7,{fragment}}}"
                ),
            ),
        ],
    );
    // Monte Carlo: both drawn samples measure finite positive
    // autonomous PAC magnitudes.
    let mc = structured(&responses[0]);
    let samples = mc
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 2, "{mc:?}");
    for sample in samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(value.is_finite() && value > 0.0, "sample {value}");
    }
    // Yield: the wide spec passes every finite measure.
    let yielded = structured(&responses[1]);
    assert_eq!(
        yielded.get("passing").and_then(JsonValue::as_i64),
        Some(2),
        "{yielded:?}"
    );
    assert_eq!(
        yielded.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0),
        "{yielded:?}"
    );
    assert_eq!(yielded.get("yield").and_then(JsonValue::as_f64), Some(1.0));
    // Sensitivity: nominal finite positive, one finite gradient.
    let sensitivity = structured(&responses[2]);
    let nominal = sensitivity
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal");
    assert!(nominal.is_finite() && nominal > 0.0, "nominal {nominal}");
    let entries = sensitivity
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    assert_eq!(entries.len(), 1, "{sensitivity:?}");
    assert_eq!(
        entries[0].get("parameter").and_then(JsonValue::as_str),
        Some("cload")
    );
    assert!(
        entries[0].get("error").is_none(),
        "successful sensitivity entry carries no error: {entries:?}"
    );
    let gradient = entries[0]
        .get("gradient")
        .and_then(JsonValue::as_f64)
        .expect("gradient");
    assert!(gradient.is_finite(), "gradient {gradient}");

    // Optimize: target the nominal measure itself (one corner at
    // the start point), two iterations over a narrow cload box.
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.optimize",
            &format!(
                "{{\"schematic\":\"ring\",\"measure\":\"n1\",\"target\":{nominal},\
                 \"parameters\":[{{\"name\":\"cload\",\"low\":9e-12,\"high\":1.1e-11,\
                 \"start\":1e-11}}],\"maxIterations\":2,{fragment}}}"
            ),
        )],
    );
    let optimized = structured(&responses[0]);
    let objective = optimized
        .get("objective")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("optimize objective: {optimized:?}"));
    assert!(
        objective.is_finite() && objective >= 0.0,
        "objective {objective}"
    );
    let best = optimized
        .get("parameters")
        .and_then(|parameters| parameters.get("cload"))
        .and_then(JsonValue::as_f64)
        .expect("best cload");
    assert!((9e-12..=1.1e-11).contains(&best), "best {best:e}");
    let _ = std::fs::remove_dir_all(root);
}

type ValidationCase<'a> = (&'a str, String, i64, Vec<&'a str>, Vec<&'a str>);

#[test]
fn autonomous_validation_matrix_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\"measure\":\"n1\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"cload\",\"normal\":{\"mean\":1e-11,\"stddev\":1e-13}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"cload\",\"normal\":{\"mean\":1e-11,\"stddev\":1e-13}}],\
             \"spec\":{\"low\":0,\"high\":1.8}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"target\":0.9,\
             \"parameters\":[{\"name\":\"cload\",\"low\":5e-12,\"high\":2e-11,\"start\":1e-11}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"ring\",\"measure\":\"n1\",\"parameters\":[\"cload\"]",
        ),
    ];
    const PXF6: &str = "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
        \"pxfInputSources\":[\"APROBE\"],\"pxfStartFrequency\":300,\
        \"pxfStopFrequency\":1700,\"pxfPoints\":2";
    const PNOISE3: &str = "\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":300";

    // (tool, suffix appended to the kind base, code, fragments,
    // forbidden fragments)
    let mut cases: Vec<ValidationCase<'_>> = Vec::new();
    let corners = "experiment.corners";
    for (tool, _) in &bases {
        let tool = *tool;
        // Wrong-typed autonomous values (including null/1/"true")
        // with a valid steps count: -32602 naming the field.
        for value in ["\"true\"", "1", "null", "[]"] {
            cases.push((
                tool,
                format!(",{PAC5},\"pacSteps\":200,\"pacAutonomous\":{value}"),
                -32602,
                vec!["'pacAutonomous'", "expected a boolean"],
                vec![],
            ));
        }
        // True without steps, and true with steps 0: the
        // steps-required rule in the validator's wording.
        for suffix in [
            format!(",{PAC5},\"pacAutonomous\":true"),
            format!(",{PAC5},\"pacSteps\":0,\"pacAutonomous\":true"),
        ] {
            cases.push((
                tool,
                suffix,
                -32602,
                vec![
                    "'pacAutonomous' requires 'pacSteps'",
                    "pacAutonomous is true while pacSteps is absent or 0",
                ],
                vec![],
            ));
        }
        // True with a wrong-typed steps value: the steps shape
        // refusal (the required rule reads the steps integer).
        cases.push((
            tool,
            format!(",{PAC5},\"pacSteps\":\"200\",\"pacAutonomous\":true"),
            -32602,
            vec!["'pacSteps'", "expected a non-negative integer"],
            vec![],
        ));
        // True with steps above the range cap: the range mirror
        // still runs when autonomous.
        cases.push((
            tool,
            format!(",{PAC5},\"pacSteps\":20001,\"pacAutonomous\":true"),
            -32602,
            vec!["'pacSteps'", "must be between 0 and 20000"],
            vec![],
        ));
        // False with steps below the floor: the legacy floor
        // mirror still runs when not autonomous.
        cases.push((
            tool,
            format!(",{PAC5},\"pacSteps\":12,\"pacAutonomous\":false"),
            -32602,
            vec!["'pacSteps'", "must be 0 or at least 13"],
            vec![],
        ));
        // Well-formed autonomous shapes pass validation and
        // reach the active-project check -- including a steps
        // count below the floor (deferred to the core when
        // autonomous, the validator split) and explicit false.
        for suffix in [
            format!(",{PAC5},\"pacSteps\":200,\"pacAutonomous\":true"),
            format!(",{PAC5},\"pacSteps\":3,\"pacAutonomous\":true"),
            format!(",{PAC5},\"pacAutonomous\":false"),
            format!(",{PAC5},\"pacSteps\":0,\"pacAutonomous\":false"),
        ] {
            cases.push((
                tool,
                suffix,
                -32003,
                vec!["ICSTUDIO_ACTIVE_PROJECT"],
                vec![],
            ));
        }
    }
    // PXF / PNoise wrong types, required rule, and floor deferral
    // (corners spot rows; the shared handler path is kind-generic).
    for value in ["\"true\"", "0", "null"] {
        cases.push((
            corners,
            format!(",{PXF6},\"pxfSteps\":200,\"pxfAutonomous\":{value}"),
            -32602,
            vec!["'pxfAutonomous'", "expected a boolean"],
            vec![],
        ));
        cases.push((
            corners,
            format!(",{PNOISE3},\"pnoiseSteps\":200,\"pnoiseAutonomous\":{value}"),
            -32602,
            vec!["'pnoiseAutonomous'", "expected a boolean"],
            vec![],
        ));
    }
    for (suffix, first) in [
        (
            format!(",{PXF6},\"pxfAutonomous\":true"),
            "'pxfAutonomous' requires 'pxfSteps'",
        ),
        (
            format!(",{PXF6},\"pxfSteps\":0,\"pxfAutonomous\":true"),
            "'pxfAutonomous' requires 'pxfSteps'",
        ),
        (
            format!(",{PNOISE3},\"pnoiseAutonomous\":true"),
            "'pnoiseAutonomous' requires 'pnoiseSteps'",
        ),
        (
            format!(",{PNOISE3},\"pnoiseSteps\":0,\"pnoiseAutonomous\":true"),
            "'pnoiseAutonomous' requires 'pnoiseSteps'",
        ),
    ] {
        cases.push((corners, suffix, -32602, vec![first], vec![]));
    }
    for suffix in [
        format!(",{PXF6},\"pxfSteps\":3,\"pxfAutonomous\":true"),
        format!(",{PNOISE3},\"pnoiseSteps\":3,\"pnoiseAutonomous\":true"),
    ] {
        cases.push((
            corners,
            suffix,
            -32003,
            vec!["ICSTUDIO_ACTIVE_PROJECT"],
            vec![],
        ));
    }
    // Grouping: an autonomous key alone counts as mode presence
    // without satisfying the group, naming itself first.
    for (suffix, fragments) in [
        (
            ",\"pacAutonomous\":true".to_string(),
            vec![
                "'pacAutonomous' requires 'pacPeriod'",
                "must be given together",
            ],
        ),
        (
            ",\"pxfAutonomous\":false".to_string(),
            vec![
                "'pxfAutonomous' requires 'pxfPeriod'",
                "must be given together",
            ],
        ),
        (
            ",\"pnoiseAutonomous\":true".to_string(),
            vec![
                "'pnoiseAutonomous' requires 'pnoisePeriod'",
                "must be given together",
            ],
        ),
    ] {
        cases.push((corners, suffix, -32602, fragments, vec![]));
    }
    // Mutual exclusions: autonomous presence counts, and the
    // group spelling gains the autonomous segment (before steps).
    cases.push((
        corners,
        ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"pacAutonomous\":true".to_string(),
        -32602,
        vec![
            "'pssPeriod'/'pacPeriod'",
            "mutually exclusive",
            "/pacAutonomous",
        ],
        vec![],
    ));
    cases.push((
        corners,
        format!(",{PAC5},\"pxfAutonomous\":true"),
        -32602,
        vec!["'pacPeriod'/'pxfPeriod'", "/pxfAutonomous"],
        vec![],
    ));
    cases.push((
        corners,
        format!(",{PXF6},\"pxfSteps\":200,\"pxfAutonomous\":true,\"pnoiseAutonomous\":true"),
        -32602,
        vec!["'pxfPeriod'/'pnoisePeriod'", "/pxfAutonomous"],
        vec![],
    ));
    // An autonomous key of another mode alongside a full PNoise
    // group is the PAC grouping refusal (PAC stage first).
    cases.push((
        corners,
        format!(",{PNOISE3},\"pacAutonomous\":true"),
        -32602,
        vec!["'pacAutonomous' requires 'pacPeriod'"],
        vec![],
    ));
    // Guess-DC-crossing mirrors are skipped when autonomous
    // (accepted at validation, reaching -32003), refused when
    // not. PXF swept crossing at the guess f0 = 1000 Hz.
    cases.push((
        corners,
        ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
         \"pxfStartFrequency\":1000,\"pxfStopFrequency\":1000,\"pxfPoints\":1,\
         \"pxfSteps\":200,\"pxfAutonomous\":true"
            .to_string(),
        -32003,
        vec!["ICSTUDIO_ACTIVE_PROJECT"],
        vec!["cross DC"],
    ));
    cases.push((
        corners,
        ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
         \"pxfStartFrequency\":1000,\"pxfStopFrequency\":1000,\"pxfPoints\":1,\
         \"pxfSteps\":200"
            .to_string(),
        -32602,
        vec!["must not cross DC"],
        vec![],
    ));
    // PNoise output crossing at the guess f0.
    cases.push((
        corners,
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":1000,\
         \"pnoiseSteps\":200,\"pnoiseAutonomous\":true"
            .to_string(),
        -32003,
        vec!["ICSTUDIO_ACTIVE_PROJECT"],
        vec!["cross DC"],
    ));
    cases.push((
        corners,
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":1000,\
         \"pnoiseSteps\":200"
            .to_string(),
        -32602,
        vec!["must not cross DC"],
        vec![],
    ));
    // PNoise derived-axis crossing (output 3000 Hz clear at
    // H = 2, derived f_in = 2000 Hz crosses at k = -2), skipped
    // when autonomous; derived positivity is kept either way.
    cases.push((
        corners,
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":2,\"pnoiseFreq\":3000,\
         \"pnoiseInputSource\":\"APROBE\",\"pnoiseConversionSideband\":1,\
         \"pnoiseSteps\":200,\"pnoiseAutonomous\":true"
            .to_string(),
        -32003,
        vec!["ICSTUDIO_ACTIVE_PROJECT"],
        vec!["cross DC"],
    ));
    cases.push((
        corners,
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":2,\"pnoiseFreq\":3000,\
         \"pnoiseInputSource\":\"APROBE\",\"pnoiseConversionSideband\":1,\
         \"pnoiseSteps\":200"
            .to_string(),
        -32602,
        vec!["derived input frequency must not cross DC"],
        vec![],
    ));
    cases.push((
        corners,
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":300,\
         \"pnoiseInputSource\":\"APROBE\",\"pnoiseConversionSideband\":1,\
         \"pnoiseSteps\":200,\"pnoiseAutonomous\":true"
            .to_string(),
        -32602,
        vec!["must give a positive derived input frequency"],
        vec![],
    ));

    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<String>, Vec<String>)> = Vec::new();
    for (tool, suffix, code, fragments, forbidden) in &cases {
        let base = bases
            .iter()
            .find(|(name, _)| name == tool)
            .map(|(_, base)| *base)
            .expect("kind base");
        requests.push(tool_call(
            requests.len() as u64 + 1,
            tool,
            &format!("{base}{suffix}}}"),
        ));
        expectations.push((
            *code,
            fragments
                .iter()
                .map(|fragment| fragment.to_string())
                .collect(),
            forbidden
                .iter()
                .map(|fragment| fragment.to_string())
                .collect(),
        ));
    }
    // Stray autonomous props on non-experiment tools: the
    // schema-level top-level rejection (before any handler).
    requests.push(tool_call(
        requests.len() as u64 + 1,
        "simulate",
        "{\"name\":\"ring\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2,\"pacAutonomous\":true}",
    ));
    expectations.push((
        -32602,
        vec![
            "simulate".to_string(),
            "unsupported field 'pacAutonomous'".to_string(),
        ],
        vec![],
    ));
    requests.push(tool_call(
        requests.len() as u64 + 1,
        "experiment.corners",
        "{\"schematic\":\"ring\",\"param\":\"cload\",\"values\":[\"10p\"],\
         \"measure\":\"n1\",\"autonomous\":true}",
    ));
    expectations.push((
        -32602,
        vec![
            "experiment.corners".to_string(),
            "unsupported field 'autonomous'".to_string(),
        ],
        vec![],
    ));

    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragments, forbidden)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment.as_str()),
                "{fragment} in: {}",
                error_message(response)
            );
        }
        for fragment in forbidden {
            assert!(
                !error_message(response).contains(fragment.as_str()),
                "{fragment} must not appear in: {}",
                error_message(response)
            );
        }
    }
}

#[test]
fn experiment_tools_list_the_autonomous_properties_at_the_decided_placements() {
    let root = unique_temp("tools-list");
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
        assert_eq!(
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint")),
            Some(&JsonValue::Bool(false)),
            "{name}: {tool:?}"
        );
        let schema = tool.get("inputSchema").expect("inputSchema");
        let properties = schema.get("properties").expect("properties");
        for field in ["pacAutonomous", "pxfAutonomous", "pnoiseAutonomous"] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some("boolean"),
                "{name} {field}: {property:?}"
            );
            assert_eq!(
                property.get("default"),
                Some(&JsonValue::Bool(false)),
                "{name} {field}: {property:?}"
            );
        }
        // Decided placements: pacAutonomous after pacInputSource
        // (before pacSteps in key order), pxfAutonomous after
        // pxfPoints before pxfSteps, pnoiseAutonomous after
        // pnoiseConversionSideband before pnoiseSteps. PAC steps
        // adjacency to pacPoints is unchanged.
        let JsonValue::Object(object) = properties else {
            panic!("properties object: {properties:?}");
        };
        let keys: Vec<&str> = object.iter().map(|(name, _)| name).collect();
        let index_of = |key: &str| {
            keys.iter()
                .position(|name| *name == key)
                .unwrap_or_else(|| panic!("{key} in {keys:?}"))
        };
        assert_eq!(
            index_of("pacAutonomous"),
            index_of("pacInputSource") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pxfAutonomous"),
            index_of("pxfPoints") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pxfSteps"),
            index_of("pxfAutonomous") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pnoiseAutonomous"),
            index_of("pnoiseConversionSideband") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pnoiseSteps"),
            index_of("pnoiseAutonomous") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pacSteps"),
            index_of("pacPoints") + 1,
            "{name}: {keys:?}"
        );
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        for field in ["pacAutonomous", "pxfAutonomous", "pnoiseAutonomous"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        for fragment in [
            "pacAutonomous",
            "pxfAutonomous",
            "pnoiseAutonomous",
            "initial-period guess",
            "rho >= 0.03",
            "DC-crossing mirror is skipped when true",
            "DC-crossing mirrors are skipped when true",
        ] {
            assert!(
                description.contains(fragment),
                "{name} description missing {fragment}: {description}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}
