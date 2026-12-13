//! MCP `simulate` `autonomous` boolean for `pac`/`pxf`/`pnoise`:
//! `true` selects the autonomous PSS shooting trajectory at the
//! mode's steps (`pacSteps`/`pxfSteps`/`pnoiseSteps`), with
//! `period` as the initial-period guess and the solved period
//! echoed in the pac/pxf/pnoise block. Covers the ring e2e
//! (solved-period echo against a standalone autonomous PSS at
//! the same guess/steps/accuracy, typed == flattened run id),
//! a PXF k=0 spot against PAC, PNoise autonomous finite plus
//! the referral (kappa = 0) compose spot, the validation matrix
//! (wrong types, stray `true` on tran/hb/op/..., explicit
//! `false` legacy byte-identical, steps-0 core floor and rho
//! guard as named runtime `-32001`s), the `experiment.*`
//! unknown-field stray, and the additive `tools/list` schema.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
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
        "icstudio-mcp-simulate-autonomous-{label}-{}-{}",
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

fn project(label: &str, schematic: Schematic, seed: u64) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-autonomous-demo",
        icstudio_project::ObjectId::new(seed, seed ^ 0x5a5a_1111_2222_3333),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn run_id(summary: &JsonValue) -> &str {
    summary
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("runId")
}

fn signal_named<'a>(summary: &'a JsonValue, name: &str) -> &'a JsonValue {
    summary
        .get("signals")
        .and_then(JsonValue::as_array)
        .and_then(|signals| {
            signals
                .iter()
                .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(name))
        })
        .unwrap_or_else(|| panic!("signal '{name}' in {summary:?}"))
}

fn signal_value(signal: &JsonValue, field: &str) -> f64 {
    signal
        .get(field)
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("{field} in {signal:?}"))
}

fn assert_rel_close(actual: f64, expected: f64, band: f64, label: &str) {
    let tolerance = band * expected.abs();
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: {actual:e} vs {expected:e} (band {tolerance:e})"
    );
}

fn block_period(summary: &JsonValue, block_name: &str) -> f64 {
    summary
        .get(block_name)
        .and_then(|block| block.get("period"))
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("{block_name}.period in {summary:?}"))
}

fn assert_autonomous_block(
    summary: &JsonValue,
    block_name: &str,
    steps: i64,
    solved_period: f64,
    label: &str,
) {
    let block = summary
        .get(block_name)
        .unwrap_or_else(|| panic!("{block_name} block ({label}): {summary:?}"));
    assert_eq!(
        block.get("trajectory").and_then(JsonValue::as_str),
        Some("pss-autonomous"),
        "{label} {block:?}"
    );
    assert_eq!(
        block.get("trajectorySteps").and_then(JsonValue::as_i64),
        Some(steps),
        "{label} {block:?}"
    );
    assert_eq!(
        block.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(steps),
        "{label} {block:?}"
    );
    assert!(
        block
            .get("pssPeriodEvaluations")
            .and_then(JsonValue::as_i64)
            .is_some_and(|evaluations| evaluations >= 1),
        "{label} pssPeriodEvaluations in {block:?}"
    );
    // The block period is the SOLVED period (the summary renders
    // six significant digits, so 1e-4 relative is far inside the
    // rendering bound and far outside a guess echo).
    assert_rel_close(
        block_period(summary, block_name),
        solved_period,
        1e-4,
        &format!("{label} solved-period echo"),
    );
}

/// Stored three-inverter ring with a one-shot kick and a
/// zero-DC current probe `IPROBE` at `n1` (the MCP pss-auto
/// ring shape plus the spice pac-autonomous probe; a voltage
/// probe would pin a ring node).
fn ring() -> Schematic {
    let mut schematic = Schematic::new("ring")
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
                    "10p",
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

/// Crossing-estimated period of the stored ring (the MCP
/// pss-auto estimate): the period guess every autonomous call
/// below passes, so the standalone reference and the MCP runs
/// start from the identical guess.
fn ring_period_guess(root: &std::path::Path) -> f64 {
    let circuit =
        load_circuit(root, "ring", DEFAULT_DEVICE_PACKAGE, DEFAULT_MODEL_PACKAGE).unwrap();
    let tran = circuit.transient(5.0e-12, 2.0e-7).unwrap();
    let crossings = rising_crossings(&tran.times, tran.trace("n1").unwrap(), 0.9);
    assert!(crossings.len() >= 3, "schematic ring does not oscillate");
    let tail = &crossings[crossings.len() - 4..];
    (tail.last().unwrap() - tail.first().unwrap()) / (tail.len() - 1) as f64
}

/// Standalone autonomous PSS period at the MCP runs' guess,
/// steps, and accuracy (Moderate, the MCP default): the core
/// pac/pxf/pnoise autonomous acquisition builds its options
/// exactly this way (`..AutonomousPssOptions::default()`), so
/// the solved periods must agree (the spice gate-1 identity).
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

const RING_STEPS: usize = 200;

fn ring_pac_args(
    guess: f64,
    start: f64,
    stop: f64,
    points: i64,
    input_source: &str,
    extra: &str,
) -> String {
    format!(
        "{{\"name\":\"ring\",\"analysis\":\"pac\",\"period\":{guess:e},\"harmonics\":3,\
         \"inputSource\":\"{input_source}\",\"startFrequency\":{start:e},\
         \"stopFrequency\":{stop:e},\"points\":{points},\"pacSteps\":{RING_STEPS},\
         \"autonomous\":true{extra}}}"
    )
}

#[test]
fn autonomous_ring_pac_pxf_pnoise_e2e_with_rho_refusal() {
    let root = project("ring", ring(), 0x1111_2222_3333_4444);
    let guess = ring_period_guess(&root);
    let solved = standalone_solved_period(&root, guess, RING_STEPS);
    let f0 = 1.0 / solved;
    // Probe frequencies at rho = 0.1..0.3 from the m = 1 harmonic
    // of the SOLVED period: clear of the rho >= 0.03 guard even
    // under guess/solved drift, and log-spaced endpoints for
    // `points: 2` are exactly start/stop.
    let start = f0 * 1.1;
    let stop = f0 * 1.3;
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            // PAC, typed schematic instance name.
            tool_call(
                1,
                "simulate",
                &ring_pac_args(guess, start, stop, 2, "IPROBE", ""),
            ),
            // PAC, flattened bound element name: identical run.
            tool_call(
                2,
                "simulate",
                &ring_pac_args(guess, start, stop, 2, "I_IPROBE", ""),
            ),
            // PAC, parameters-override (flattened netlist) branch,
            // typed: the same Analysis value threads through.
            tool_call(
                3,
                "simulate",
                &ring_pac_args(
                    guess,
                    start,
                    stop,
                    2,
                    "IPROBE",
                    ",\"parameters\":{\"unused\":\"1\"}",
                ),
            ),
            // PXF, typed probe, first (only) probe k=0 spot.
            tool_call(
                4,
                "simulate",
                &format!(
                    "{{\"name\":\"ring\",\"analysis\":\"pxf\",\"period\":{guess:e},\
                     \"harmonics\":3,\"inputSources\":[\"IPROBE\"],\
                     \"startFrequency\":{start:e},\"stopFrequency\":{stop:e},\"points\":2,\
                     \"pxfSteps\":{RING_STEPS},\"autonomous\":true}}"
                ),
            ),
            // PNoise autonomous, referral off.
            tool_call(
                5,
                "simulate",
                &format!(
                    "{{\"name\":\"ring\",\"analysis\":\"pnoise\",\"period\":{guess:e},\
                     \"harmonics\":3,\"outputNode\":\"n1\",\"startFrequency\":{start:e},\
                     \"stopFrequency\":{stop:e},\"points\":2,\"pnoiseSteps\":{RING_STEPS},\
                     \"autonomous\":true}}"
                ),
            ),
            // PNoise autonomous + referral at kappa = 0 with a
            // typed probe: referral composes with autonomous.
            tool_call(
                6,
                "simulate",
                &format!(
                    "{{\"name\":\"ring\",\"analysis\":\"pnoise\",\"period\":{guess:e},\
                     \"harmonics\":3,\"outputNode\":\"n1\",\
                     \"inputSource\":\"IPROBE\",\"conversionSideband\":0,\
                     \"startFrequency\":{start:e},\"stopFrequency\":{stop:e},\"points\":2,\
                     \"pnoiseSteps\":{RING_STEPS},\"autonomous\":true}}"
                ),
            ),
            // Rho refusal: a single PAC point exactly on the
            // solved fundamental (rho = 0 < 0.03) at the same
            // guess/steps/accuracy, so the internal solved period
            // is the standalone one.
            tool_call(
                7,
                "simulate",
                &ring_pac_args(guess, f0, f0, 1, "I_IPROBE", ""),
            ),
        ],
    );
    let pac_typed = structured(&responses[0]).clone();
    let pac_bound = structured(&responses[1]).clone();
    let pac_params = structured(&responses[2]).clone();
    let pxf = structured(&responses[3]).clone();
    let pnoise = structured(&responses[4]).clone();
    let pnoise_referral = structured(&responses[5]).clone();

    // PAC: solved-period echo, autonomous trajectory keys, and
    // typed == flattened byte-identical run (id and pac block).
    assert_autonomous_block(&pac_typed, "pac", 200, solved, "pac typed");
    assert_eq!(
        run_id(&pac_bound),
        run_id(&pac_typed),
        "typed 'IPROBE' and flattened 'I_IPROBE' must fold the same run id"
    );
    assert_eq!(pac_bound.get("pac"), pac_typed.get("pac"));
    // The parameters branch threads the same Analysis fields:
    // same trajectory selection and solved-period echo.
    assert_autonomous_block(&pac_params, "pac", 200, solved, "pac parameters");
    assert_eq!(
        pac_params
            .get("pac")
            .and_then(|block| block.get("inputSource"))
            .and_then(JsonValue::as_str),
        Some("I_IPROBE"),
        "parameters-branch pac: {pac_params:?}"
    );
    let pac_n1 = signal_named(&pac_typed, "n1|mag|");
    for field in ["first", "last"] {
        let value = signal_value(pac_n1, field);
        assert!(value.is_finite(), "pac k0 n1 {field} = {value:e}");
    }

    // PXF k=0 spot: the first probe's preview equals the PAC
    // carrier at the same probe/frequencies (the spice gate-4
    // identity; the summary renders six digits, hence 1e-4).
    assert_autonomous_block(&pxf, "pxf", 200, solved, "pxf");
    assert_eq!(
        pxf.get("pxf")
            .and_then(|block| block.get("inputSources"))
            .and_then(JsonValue::as_array)
            .and_then(|sources| sources.first())
            .and_then(JsonValue::as_str),
        Some("I_IPROBE"),
        "pxf resolved probe: {pxf:?}"
    );
    let pxf_n1 = signal_named(&pxf, "n1|mag|").clone();
    for field in ["first", "last"] {
        assert_rel_close(
            signal_value(&pxf_n1, field),
            signal_value(pac_n1, field),
            1e-4,
            &format!("pxf k0 vs pac k0 n1 {field}"),
        );
    }

    // PNoise autonomous: finite positive output density at both
    // sweep points, autonomous trajectory keys, solved echo.
    assert_autonomous_block(&pnoise, "pnoise", 200, solved, "pnoise");
    let density = signal_named(&pnoise, "outputDensity");
    assert_eq!(density.get("samples").and_then(JsonValue::as_i64), Some(2));
    for field in ["first", "last"] {
        let value = signal_value(density, field);
        assert!(
            value.is_finite() && value > 0.0,
            "pnoise outputDensity {field} = {value:e}"
        );
    }

    // Referral kappa = 0 composes: typed probe resolves to the
    // bound name in the block, the referred density is finite
    // and positive, and the output density is unchanged by
    // referral (identical underlying solve, six-digit summary).
    assert_autonomous_block(&pnoise_referral, "pnoise", 200, solved, "pnoise referral");
    let referral_block = pnoise_referral.get("pnoise").expect("pnoise block");
    assert_eq!(
        referral_block
            .get("inputSource")
            .and_then(JsonValue::as_str),
        Some("I_IPROBE"),
        "{referral_block:?}"
    );
    assert_eq!(
        referral_block
            .get("conversionSideband")
            .and_then(JsonValue::as_i64),
        Some(0),
        "{referral_block:?}"
    );
    assert!(
        referral_block
            .get("integratedInputVariance")
            .and_then(JsonValue::as_f64)
            .is_some_and(|value| value.is_finite() && value > 0.0),
        "integratedInputVariance: {referral_block:?}"
    );
    let referred = signal_named(&pnoise_referral, "inputReferred");
    assert_eq!(referred.get("samples").and_then(JsonValue::as_i64), Some(2));
    for field in ["first", "last"] {
        let value = signal_value(referred, field);
        assert!(
            value.is_finite() && value > 0.0,
            "inputReferred {field} = {value:e}"
        );
    }
    let referral_density = signal_named(&pnoise_referral, "outputDensity").clone();
    for field in ["first", "last"] {
        assert_rel_close(
            signal_value(&referral_density, field),
            signal_value(density, field),
            1e-9,
            &format!("outputDensity unchanged by referral {field}"),
        );
    }
    assert_ne!(
        run_id(&pnoise_referral),
        run_id(&pnoise),
        "referral-on must fold a different run id"
    );

    // Rho refusal at the solved fundamental: named runtime
    // -32001 from the core guard, nothing persisted (no call in
    // this test persists).
    let rho_response = &responses[6];
    assert_eq!(error_code(rho_response), -32001, "{rho_response:?}");
    let message = error_message(rho_response);
    for fragment in [
        "PAC autonomous",
        "f0_solved",
        "nearest m = 1",
        "RHO_MIN",
        "harmonics H = 3",
    ] {
        assert!(message.contains(fragment), "{fragment} in: {message}");
    }
    assert!(!root.join(".icstudio/results").exists());

    let _ = std::fs::remove_dir_all(root);
}

/// Sine-RC schematic (the `mcp_simulate_pac` shape): `APROBE`
/// zero-volt probe in series between the LO node and the RC
/// input, `ZLO` 1 kHz sine LO, `R1` 1k, `C1` 1 uF to ground.
/// HB-legacy runs succeed on it in all three modes, which is
/// what the explicit-false byte-identity spots need.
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

fn rc_pac_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSource\":\"V_APROBE\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

fn rc_pxf_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpac\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSources\":[\"V_APROBE\"],\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

fn rc_pnoise_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpac\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
         \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

#[test]
fn autonomous_false_is_legacy_byte_identical_and_steps_zero_is_core_floor() {
    let root = project("rc", rcpac(), 0x2222_3333_4444_5555);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &rc_pac_args("")),
            tool_call(2, "simulate", &rc_pac_args(",\"autonomous\":false")),
            tool_call(
                3,
                "simulate",
                &rc_pac_args(",\"autonomous\":false,\"pacSteps\":0"),
            ),
            tool_call(4, "simulate", &rc_pxf_args("")),
            tool_call(5, "simulate", &rc_pxf_args(",\"autonomous\":false")),
            tool_call(6, "simulate", &rc_pnoise_args("")),
            tool_call(7, "simulate", &rc_pnoise_args(",\"autonomous\":false")),
            // Steps floor: autonomous true with steps absent/0 is
            // not pre-checked by MCP; the core steps floor refuses
            // it by name as a runtime -32001 in every mode.
            tool_call(8, "simulate", &rc_pac_args(",\"autonomous\":true")),
            tool_call(
                9,
                "simulate",
                &rc_pxf_args(",\"autonomous\":true,\"pxfSteps\":0"),
            ),
            tool_call(
                10,
                "simulate",
                &rc_pnoise_args(",\"autonomous\":true,\"pnoiseSteps\":0"),
            ),
        ],
    );

    // Explicit false (absent-mode and with steps 0) reproduces
    // the omitted-argument run byte-identically in every mode:
    // same run id and same counters block, no trajectory keys.
    for (omitted_ack, false_ack, block_name, label) in [
        (0usize, 1usize, "pac", "pac"),
        (3, 4, "pxf", "pxf"),
        (5, 6, "pnoise", "pnoise"),
    ] {
        let omitted = structured(&responses[omitted_ack]);
        let explicit_false = structured(&responses[false_ack]);
        assert_eq!(
            run_id(explicit_false),
            run_id(omitted),
            "{label}: autonomous=false must reproduce the omitted run id"
        );
        assert_eq!(
            explicit_false.get(block_name),
            omitted.get(block_name),
            "{label}: autonomous=false block must be byte-identical"
        );
        let block = omitted.get(block_name).expect("counters block");
        assert!(
            block.get("trajectory").is_none(),
            "{label} HB block must not carry trajectory: {block:?}"
        );
    }
    let pac_zero = structured(&responses[2]);
    assert_eq!(run_id(pac_zero), run_id(structured(&responses[0])));
    assert_eq!(pac_zero.get("pac"), structured(&responses[0]).get("pac"));

    // At H = 3 the autonomous steps floor is 4*3+1 = 13, so steps
    // 0 is refused by the core by name (the trajectory-validate
    // label is the shared PAC wording in every mode).
    for (index, label) in [(7usize, "pac"), (8, "pxf"), (9, "pnoise")] {
        let response = &responses[index];
        assert_eq!(error_code(response), -32001, "{label}: {response:?}");
        let message = error_message(response);
        for fragment in [
            "autonomous PSS trajectory",
            "steps_per_period 0",
            "minimum 13",
        ] {
            assert!(
                message.contains(fragment),
                "{label}: {fragment} in: {message}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn autonomous_validation_matrix_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let pac_base = |suffix: &str| {
        format!(
            "{{\"name\":\"ring\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
             \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{suffix}}}"
        )
    };
    let pxf_base = |suffix: &str| {
        format!(
            "{{\"name\":\"ring\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
             \"inputSources\":[\"V1\"],\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{suffix}}}"
        )
    };
    let pnoise_base = |suffix: &str| {
        format!(
            "{{\"name\":\"ring\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{suffix}}}"
        )
    };

    // (arguments, expected fragments, forbidden fragments, code).
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>, i64)> = Vec::new();
    // Wrong types on each autonomous mode: -32602 naming
    // `autonomous`, expecting a boolean.
    for value in ["\"true\"", "1", "0", "null", "[true]", "{}"] {
        let suffix = format!(",\"autonomous\":{value}");
        for arguments in [pac_base(&suffix), pxf_base(&suffix), pnoise_base(&suffix)] {
            cases.push((
                arguments,
                vec!["'autonomous'", "expected a boolean"],
                vec![],
                -32602,
            ));
        }
    }
    // Wrong type on a non-autonomous analysis is the boolean
    // parse (not the stray guard): still -32602 naming it.
    cases.push((
        "{\"name\":\"ring\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
         \"stopTime\":1e-3,\"autonomous\":\"bogus\"}"
            .to_string(),
        vec!["'autonomous'", "expected a boolean"],
        vec!["only supported"],
        -32602,
    ));
    // Stray `true` on other known analyses: -32602 naming
    // `autonomous` (the guard region), never silently ignored.
    for arguments in [
        "{\"name\":\"ring\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
         \"stopTime\":1e-3,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"hb\",\"period\":1e-3,\
         \"harmonics\":3,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"op\",\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"dc\",\"source\":\"V1\",\"start\":0,\
         \"stop\":1,\"step\":0.5,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"ac\",\"startFrequency\":300,\
         \"stopFrequency\":1700,\"points\":2,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"noise\",\"startFrequency\":300,\
         \"stopFrequency\":1700,\"points\":2,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"pss\",\"period\":1e-3,\
         \"timeStep\":2e-6,\"autonomous\":true}",
        "{\"name\":\"ring\",\"analysis\":\"pss-auto\",\"period\":1e-3,\
         \"timeStep\":2e-6,\"autonomous\":true}",
    ] {
        cases.push((
            arguments.to_string(),
            vec!["'autonomous' is only supported for pac, pxf, and pnoise"],
            vec![],
            -32602,
        ));
    }
    // Explicit `false` is admitted anywhere (legacy no-op): every
    // well-formed call passes shape validation and reaches the
    // -32003 no-active-project refusal.
    for arguments in [
        "{\"name\":\"ring\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
         \"stopTime\":1e-3,\"autonomous\":false}",
        "{\"name\":\"ring\",\"analysis\":\"hb\",\"period\":1e-3,\
         \"harmonics\":3,\"autonomous\":false}",
        "{\"name\":\"ring\",\"analysis\":\"op\",\"autonomous\":false}",
        "{\"name\":\"ring\",\"analysis\":\"pss\",\"period\":1e-3,\
         \"timeStep\":2e-6,\"autonomous\":false}",
    ] {
        cases.push((
            arguments.to_string(),
            vec!["ICSTUDIO_ACTIVE_PROJECT"],
            vec![],
            -32003,
        ));
    }
    // Well-formed `true` shapes (including the pnoise referral
    // compose) pass MCP shape validation: the steps floor / rho
    // guard are core runtime refusals, not -32602s here.
    for arguments in [
        pac_base(",\"pacSteps\":200,\"autonomous\":true"),
        pxf_base(",\"pxfSteps\":200,\"autonomous\":true"),
        pac_base(",\"autonomous\":false"),
        pnoise_base(
            ",\"pnoiseSteps\":200,\"autonomous\":true,\
             \"inputSource\":\"V1\",\"conversionSideband\":0",
        ),
        // Steps absent with autonomous true is shape-valid here
        // (the core floor refuses it at run time; see the
        // configured steps-0 test above).
        pac_base(",\"autonomous\":true"),
    ] {
        cases.push((arguments, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![], -32003));
    }
    // Order pin: the boolean parse sits beside `adaptive`,
    // before the per-analysis field validation, so a missing
    // `points` does not mask a wrong-typed `autonomous`.
    cases.push((
        "{\"name\":\"ring\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"startFrequency\":300,\"stopFrequency\":1700,\"autonomous\":\"true\"}"
            .to_string(),
        vec!["'autonomous'", "expected a boolean"],
        vec!["'points'"],
        -32602,
    ));
    // Experiments gain NO bare `autonomous` argument (only the
    // per-mode pac/pxf/pnoiseAutonomous names): the top-level
    // schema rejection (already landed) refuses it as an
    // unsupported field naming the tool, before any handler.
    cases.push((
        // Reaches the experiment.corners dispatch below via a
        // simulate-shaped envelope swap handled after the loop.
        "{\"name\":\"ring\",\"analysis\":\"op\"}".to_string(),
        vec!["ICSTUDIO_ACTIVE_PROJECT"],
        vec![],
        -32003,
    ));

    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden, code)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((*code, fragments.clone(), forbidden.clone()));
    }
    // The experiment stray rides the same server (the rejection
    // is schema-level, before the active-project check).
    let experiment_index = requests.len() as u64 + 1;
    requests.push(tool_call(
        experiment_index,
        "experiment.corners",
        "{\"schematic\":\"ring\",\"param\":\"x\",\"values\":[\"1\"],\
         \"measure\":\"n1\",\"autonomous\":true}",
    ));
    expectations.push((
        -32602,
        vec!["experiment.corners", "unsupported field 'autonomous'"],
        vec![],
    ));
    let montecarlo_index = requests.len() as u64 + 1;
    requests.push(tool_call(
        montecarlo_index,
        "experiment.montecarlo",
        "{\"schematic\":\"ring\",\"measure\":\"n1\",\"seed\":1,\"samples\":1,\
         \"variations\":[],\"autonomous\":false}",
    ));
    expectations.push((
        -32602,
        vec!["experiment.montecarlo", "unsupported field 'autonomous'"],
        vec![],
    ));

    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragments, forbidden)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
        for fragment in forbidden {
            assert!(
                !error_message(response).contains(fragment),
                "{fragment} must not appear in: {}",
                error_message(response)
            );
        }
    }
}

#[test]
fn simulate_tools_list_advertises_autonomous_after_conversion_sideband() {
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
    let simulate = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
        .expect("simulate tool");
    let schema = simulate.get("inputSchema").expect("inputSchema");
    let properties = schema.get("properties").expect("properties");
    let property = properties
        .get("autonomous")
        .expect("simulate autonomous property");
    assert_eq!(
        property.get("type").and_then(JsonValue::as_str),
        Some("boolean"),
        "simulate autonomous: {property:?}"
    );
    assert_eq!(
        property.get("default"),
        Some(&JsonValue::Bool(false)),
        "simulate autonomous: {property:?}"
    );
    let description = property
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("autonomous description");
    for fragment in [
        "pac",
        "pxf",
        "pnoise",
        "initial-period guess",
        "solved period",
        "pss-autonomous",
        "pacSteps/pxfSteps/pnoiseSteps",
        "rho >= 0.03",
        "false admitted for any analysis",
        "true rejected for other analyses",
        "experiments accept pacAutonomous/pxfAutonomous/pnoiseAutonomous",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    // Placement: autonomous LAST after conversionSideband -- the
    // last analysis-specific property, immediately after
    // `conversionSideband` (the placement convention of the
    // preceding slices), before the generic accuracy group.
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
        index_of("autonomous"),
        index_of("conversionSideband") + 1,
        "{keys:?}"
    );
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["analysis"], "{required:?}");
    // Annotations are unchanged by the additive schema.
    let annotations = simulate.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("idempotentHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("openWorldHint"),
        Some(&JsonValue::Bool(false))
    );
    // The tool description clause names the guess period, the
    // rho guard, the steps requirement, and the wired experiment
    // autonomous arguments.
    let description = simulate
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    for fragment in [
        "autonomous",
        "pac/pxf/pnoise",
        "initial-period guess",
        "solved period",
        "pss-autonomous",
        "pacSteps/pxfSteps/pnoiseSteps",
        "rho >= 0.03",
        "false admitted for any analysis",
        "experiments wire the same selection through pacAutonomous/pxfAutonomous/pnoiseAutonomous",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    // No experiment tool gains simulate's bare `autonomous`
    // property (they gain pac/pxf/pnoiseAutonomous instead).
    for tool in tools {
        let name = tool
            .get("name")
            .and_then(JsonValue::as_str)
            .expect("tool name");
        if name.starts_with("experiment.") {
            let props = tool
                .get("inputSchema")
                .and_then(|schema| schema.get("properties"));
            assert!(
                props.and_then(|props| props.get("autonomous")).is_none(),
                "{name} must not advertise autonomous: {tool:?}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}
