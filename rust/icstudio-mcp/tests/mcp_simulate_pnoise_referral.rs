//! MCP `simulate` `pnoise` input referral: the D1 pair referral
//! (SSB-style) driven by the shared `inputSource` argument plus
//! the new signed-integer `conversionSideband` argument.
//!
//! The resistive fixture is LTI, so at `kappa = 0` the referred
//! density collapses to the OP-noise analytic band derived
//! in-test (see [`analytic_referred_psd`]): the divider gain from
//! the LO probe to `out` is `1/2`, so the referred density is
//! `S_out / |G|^2 = 4 * S_out`. Also covers the blank-means-off
//! mapping (absent/empty/whitespace `inputSource` is `None`, never
//! the pac first-source default), the typed instance-name
//! resolution on the schematic branch (the pac precedent), the
//! `-32602`-before-`-32003` validation matrix for
//! `conversionSideband` (wrong types, sideband-without-probe,
//! stray on other analyses, validation order), named core runtime
//! refusals surfacing as `-32001` (`|kappa| > H`, derived
//! `f_in <= 0`, derived-axis DC crossing, zero gain at a ground
//! output and at a zero-gain LTI conversion sideband), and the
//! additive `tools/list` schema placement.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-simulate-pnoise-referral-{label}-{}-{}",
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

/// Boltzmann constant (J/K), the value the noise engine uses.
const BOLTZMANN: f64 = 1.380_649e-23;
/// Nominal engine temperature in kelvin.
const TEMPERATURE_K: f64 = 300.15;

const PSD_REL_BAND: f64 = 1e-4;

fn assert_psd_close(actual: f64, expected: f64, label: &str) {
    let band = PSD_REL_BAND * expected.abs();
    assert!(
        (actual - expected).abs() <= band,
        "{label}: {actual:e} vs analytic {expected:e} (band {band:e})"
    );
}

/// Analytic one-sided output PSD at `out` for the `r`-ohm divider:
/// `4 k T (r/2)` (see `mcp_simulate_pnoise`).
fn analytic_psd(r: f64) -> f64 {
    4.0 * BOLTZMANN * TEMPERATURE_K * (r / 2.0)
}

/// Analytic carrier-referred PSD (`kappa = 0`, probe `ZLO`): the
/// divider gain from `lo` to `out` is `R2 / (R1 + R2) = 1/2`, so
/// `S_in = S_out / (1/2)^2 = 4 * S_out`.
fn analytic_referred_psd(r: f64) -> f64 {
    analytic_psd(r) / 0.25
}

/// Sine-driven resistive divider, mirroring `mcp_simulate_pnoise`:
/// `ZLO` is the 1 kHz sine LO (bound as `V_ZLO`), `R1`/`R2` both
/// take `rval` (default `1k`), `out` is a declared port.
fn rpnoise() -> Schematic {
    Schematic::new("rpnoise")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["lo", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "rval").unwrap(),
        )
        .unwrap()
}

fn rpnoise_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-pnoise-referral-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rpnoise()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn pnoise_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
         \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

fn signal_named<'a>(summary: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    summary
        .get("signals")
        .and_then(JsonValue::as_array)
        .and_then(|signals| {
            signals
                .iter()
                .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(name))
        })
}

fn pnoise_block(body: &JsonValue) -> &JsonValue {
    body.get("pnoise").expect("pnoise counters block")
}

fn signal_value(signal: &JsonValue, field: &str) -> f64 {
    signal
        .get(field)
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("{field} in {signal:?}"))
}

fn assert_referred_signal(body: &JsonValue, resistance: f64, label: &str) {
    let signal = signal_named(body, "inputReferred")
        .unwrap_or_else(|| panic!("inputReferred signal ({label}): {body:?}"));
    assert_eq!(
        signal.get("unit").and_then(JsonValue::as_str),
        Some("V^2/Hz"),
        "{label} {signal:?}"
    );
    assert_eq!(signal.get("samples").and_then(JsonValue::as_i64), Some(2));
    for field in ["first", "last"] {
        assert_psd_close(
            signal_value(signal, field),
            analytic_referred_psd(resistance),
            &format!("{label} inputReferred {field}"),
        );
    }
}

fn assert_no_referral(body: &JsonValue, label: &str) {
    let block = pnoise_block(body);
    for key in [
        "inputSource",
        "conversionSideband",
        "integratedInputVariance",
    ] {
        assert!(
            block.get(key).is_none(),
            "{label} block must not carry '{key}': {block:?}"
        );
    }
    assert!(
        signal_named(body, "inputReferred").is_none(),
        "{label} must carry no inputReferred signal: {body:?}"
    );
}

#[test]
fn pnoise_referral_k0_matches_analytic_persists_and_leaves_output_density_unchanged() {
    let root = rpnoise_project("e2e");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Referral off (legacy), persisted.
            tool_call(1, "simulate", &pnoise_args(",\"persist\":true")),
            // Referral on at the explicit carrier kappa = 0.
            tool_call(
                2,
                "simulate",
                &pnoise_args(
                    ",\"inputSource\":\"V_ZLO\",\"conversionSideband\":0,\"persist\":true",
                ),
            ),
            // Referral on with conversionSideband absent: the
            // documented carrier default (kappa = 0) must build
            // the identical analysis and run id.
            tool_call(3, "simulate", &pnoise_args(",\"inputSource\":\"V_ZLO\"")),
        ],
    );
    let off = structured(&responses[0]);
    let on = structured(&responses[1]);
    let defaulted = structured(&responses[2]);

    assert_no_referral(off, "referral off");
    assert_ne!(
        on.get("runId").and_then(JsonValue::as_str),
        off.get("runId").and_then(JsonValue::as_str),
        "referral on must fold the identity: {on:?}"
    );
    assert_eq!(
        defaulted.get("runId").and_then(JsonValue::as_str),
        on.get("runId").and_then(JsonValue::as_str),
        "absent conversionSideband must default to the carrier (kappa = 0): {defaulted:?}"
    );
    assert_eq!(pnoise_block(defaulted), pnoise_block(on));

    // Summary referral keys (only when on).
    let block = pnoise_block(on);
    assert_eq!(
        block.get("inputSource").and_then(JsonValue::as_str),
        Some("V_ZLO"),
        "{block:?}"
    );
    assert_eq!(
        block.get("conversionSideband").and_then(JsonValue::as_i64),
        Some(0),
        "{block:?}"
    );
    let density = analytic_referred_psd(1000.0);
    let expected_integrated =
        0.5 * (density * 300.0 + density * 1700.0) * (1700.0_f64 / 300.0).ln();
    let integrated = block
        .get("integratedInputVariance")
        .and_then(JsonValue::as_f64)
        .expect("integratedInputVariance");
    assert_psd_close(integrated, expected_integrated, "integratedInputVariance");

    // Summary signals: outputDensity unchanged vs the off run
    // (six-digit rendering, so a relative cross-check plus the
    // analytic band), inputReferred at the analytic referred band.
    let off_density = signal_named(off, "outputDensity").expect("off outputDensity");
    let on_density = signal_named(on, "outputDensity").expect("on outputDensity");
    for field in ["first", "last"] {
        let off_value = signal_value(off_density, field);
        let on_value = signal_value(on_density, field);
        assert_psd_close(
            on_value,
            analytic_psd(1000.0),
            &format!("on outputDensity {field}"),
        );
        assert!(
            (on_value - off_value).abs() <= 1e-6 * off_value.abs(),
            "outputDensity {field} moved with referral: off {off_value} on {on_value}"
        );
    }
    assert_referred_signal(on, 1000.0, "summary");
    assert_referred_signal(defaulted, 1000.0, "defaulted summary");

    // Persisted: outputDensity bit-identical off vs on; the
    // second inputReferred signal on the derived axis
    // (kappa = 0, so [300, 1700]), unit by probe kind.
    let off_id = off
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("off persistedRun")
        .to_string();
    let on_id = on
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("on persistedRun")
        .to_string();
    let off_stored = ResultStore::open(&root.join(".icstudio/results").join(&off_id)).unwrap();
    let on_stored = ResultStore::open(&root.join(".icstudio/results").join(&on_id)).unwrap();
    assert_eq!(off_stored.signals().len(), 1);
    assert_eq!(on_stored.signals().len(), 2);
    assert_eq!(
        on_stored.signals().get("outputDensity").unwrap().values,
        off_stored.signals().get("outputDensity").unwrap().values,
        "referral on must not change persisted outputDensity values"
    );
    let referred = on_stored
        .signals()
        .get("inputReferred")
        .expect("persisted inputReferred signal");
    assert_eq!(referred.unit, "V^2/Hz");
    assert_eq!(referred.axis, vec![300.0, 1700.0]);
    assert_eq!(referred.values.len(), 2);
    for value in &referred.values {
        assert_psd_close(
            *value,
            analytic_referred_psd(1000.0),
            "persisted inputReferred",
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_referral_blank_input_source_means_off_never_a_default_probe() {
    let root = rpnoise_project("blank");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &pnoise_args("")),
            tool_call(2, "simulate", &pnoise_args(",\"inputSource\":\"\"")),
            tool_call(3, "simulate", &pnoise_args(",\"inputSource\":\"   \"")),
        ],
    );
    let absent = structured(&responses[0]);
    let absent_id = absent
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("absent run id")
        .to_string();
    assert_no_referral(absent, "absent");
    for response in &responses[1..] {
        let body = structured(response);
        assert_no_referral(body, "blank");
        assert_eq!(
            body.get("runId").and_then(JsonValue::as_str),
            Some(absent_id.as_str()),
            "blank inputSource must reproduce the referral-off run: {body:?}"
        );
        assert_eq!(pnoise_block(body), pnoise_block(absent));
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_referral_typed_instance_name_resolves_to_the_flattened_run() {
    let root = rpnoise_project("typed");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Flattened bound name.
            tool_call(
                1,
                "simulate",
                &pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":0"),
            ),
            // Typed schematic instance name: resolves on the
            // schematic branch to the same bound name and run.
            tool_call(
                2,
                "simulate",
                &pnoise_args(",\"inputSource\":\"ZLO\",\"conversionSideband\":0"),
            ),
            // Truly unknown: passes through to the core resolve,
            // whose named runtime refusal is the surface.
            tool_call(
                3,
                "simulate",
                &pnoise_args(",\"inputSource\":\"NOPE\",\"conversionSideband\":0"),
            ),
        ],
    );
    let flattened = structured(&responses[0]);
    let typed = structured(&responses[1]);
    assert_eq!(
        pnoise_block(typed)
            .get("inputSource")
            .and_then(JsonValue::as_str),
        Some("V_ZLO"),
        "{typed:?}"
    );
    assert_eq!(
        typed.get("runId").and_then(JsonValue::as_str),
        flattened.get("runId").and_then(JsonValue::as_str),
        "typed and flattened spellings must fold the same run id"
    );
    assert_referred_signal(typed, 1000.0, "typed");
    assert_eq!(error_code(&responses[2]), -32001, "{:?}", responses[2]);
    assert_eq!(
        error_message(&responses[2]),
        "unknown independent source 'NOPE'"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_referral_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let base = |suffix: &str| {
        format!(
            "{{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{suffix}}}"
        )
    };
    // (arguments, expected fragments, forbidden fragments).
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>)> = Vec::new();
    // conversionSideband wrong types (a probe is named so exactly
    // the sideband shape is at fault), mirroring the signed-int
    // parser wording.
    for bad in [
        "\"conversionSideband\":\"-1\"",
        "\"conversionSideband\":1.5",
        "\"conversionSideband\":null",
        "\"conversionSideband\":true",
        "\"conversionSideband\":[-1]",
        "\"conversionSideband\":{}",
        "\"conversionSideband\":3000000000",
    ] {
        cases.push((
            base(&format!(",\"inputSource\":\"V_ZLO\",{bad}")),
            vec!["'conversionSideband'"],
            vec![],
        ));
    }
    // Sideband present (any value, including an explicit 0)
    // without a probe: absent, empty, and whitespace-only
    // inputSource all count as no probe.
    for (suffix, fragments) in [
        (
            ",\"conversionSideband\":0",
            vec!["'conversionSideband' requires inputSource"],
        ),
        (
            ",\"conversionSideband\":-1",
            vec![
                "'conversionSideband' requires inputSource",
                "conversionSideband = -1",
            ],
        ),
        (
            ",\"conversionSideband\":2,\"inputSource\":\"\"",
            vec!["'conversionSideband' requires inputSource"],
        ),
        (
            ",\"conversionSideband\":0,\"inputSource\":\"   \"",
            vec!["'conversionSideband' requires inputSource"],
        ),
    ] {
        cases.push((base(suffix), fragments, vec![]));
    }
    // Wrong-typed inputSource is -32602 naming inputSource.
    cases.push((
        base(",\"inputSource\":42,\"conversionSideband\":0"),
        vec!["'inputSource'"],
        vec![],
    ));
    // Stray conversionSideband on other known analyses.
    cases.push((
        "{\"name\":\"rpnoise\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
         \"stopTime\":1e-3,\"conversionSideband\":-1}"
            .to_string(),
        vec!["'conversionSideband' is only supported for pnoise"],
        vec![],
    ));
    cases.push((
        "{\"name\":\"rpnoise\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2,\"conversionSideband\":1}"
            .to_string(),
        vec!["'conversionSideband' is only supported for pnoise"],
        vec![],
    ));
    // Order pins: pnoiseSteps before conversionSideband;
    // conversionSideband before inputSource.
    cases.push((
        base(",\"inputSource\":\"V_ZLO\",\"pnoiseSteps\":\"128\",\"conversionSideband\":\"x\""),
        vec!["'pnoiseSteps'"],
        vec!["conversionSideband"],
    ));
    cases.push((
        base(",\"inputSource\":42,\"conversionSideband\":\"x\""),
        vec!["'conversionSideband'"],
        vec!["inputSource"],
    ));

    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Well-formed referral shapes pass argument validation and
    // reach the -32003 check, including a sideband magnitude over
    // the harmonic cap (a core runtime refusal by design) and the
    // blank-means-off forms without a sideband.
    for arguments in [
        base(",\"inputSource\":\"V_ZLO\""),
        base(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":0"),
        base(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":-3"),
        base(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":99"),
        base(",\"inputSource\":\"\""),
        base(",\"inputSource\":\"   \""),
    ] {
        requests.push(tool_call(requests.len() as u64 + 1, "simulate", &arguments));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
    }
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
fn pnoise_referral_core_refusals_surface_as_named_runtime_errors() {
    let root = rpnoise_project("core-refusals");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // f_out = 10 kHz clears the output axis at H = 5, but
    // kappa = +5 derives f_in = 5 kHz, crossing DC at k = -5 on
    // the derived axis.
    let derived_dc = "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\
                      \"harmonics\":5,\"outputNode\":\"out\",\"startFrequency\":10000,\
                      \"stopFrequency\":10000,\"points\":1,\"inputSource\":\"V_ZLO\",\
                      \"conversionSideband\":5}"
        .to_string();
    let cases: Vec<(String, Vec<&str>)> = vec![
        // |kappa| > H (H = 3): core runtime, not an MCP shape.
        (
            pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":4"),
            vec![
                "conversion_sideband 4 exceeds the harmonic cap",
                "harmonics H = 3",
            ],
        ),
        (
            pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":-4"),
            vec!["conversion_sideband -4 exceeds the harmonic cap"],
        ),
        // Derived f_in <= 0: f_out = 300 Hz, kappa = +1, f0 = 1 kHz.
        (
            pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":1"),
            vec!["conversion derived input frequency", "κ = 1"],
        ),
        // Derived-axis DC crossing under the conversion label.
        (derived_dc, vec!["PNoise conversion", "crosses DC"]),
        // Zero gain at the ground output node (structurally zero).
        (
            pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":0")
                .replace("\"outputNode\":\"out\"", "\"outputNode\":\"0\""),
            vec!["input referral has zero gain", "output node '0'"],
        ),
        // Zero gain at a conversion sideband an LTI circuit
        // cannot convert into (kappa = -1 of a purely resistive
        // network has no forward gain).
        (
            pnoise_args(",\"inputSource\":\"V_ZLO\",\"conversionSideband\":-1"),
            vec!["input referral has zero gain", "κ = -1"],
        ),
    ];
    let mut requests: Vec<String> = Vec::new();
    for (index, (arguments, _)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
    }
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), cases.len());
    for (response, (_, fragments)) in responses.iter().zip(&cases) {
        assert_eq!(error_code(response), -32001, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

/// Sine-pumped diode detector: `ZLO` (bound `V_ZLO`, biased at
/// 0.4 V with 0.5 V amplitude) drives `out` through `R1`; `D1`
/// (the default `diode` card of the model package) loads `out` to
/// ground, so the periodic trajectory is genuinely nonlinear and
/// conversion sidebands carry gain. The test runs the PSS
/// trajectory (`pnoiseSteps = 512`): the HB continuation Newton
/// does not converge for this pumped diode at the MCP accuracy
/// modes (observed `-32001` HB failures at H = 3 and H = 5), while
/// the PSS shooting trajectory does.
fn diode_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-pnoise-referral-diode-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let schematic = Schematic::new("diodereferral")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0.4,0.5,1k,0,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["lo", "out"]), "1k").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("D1", DeviceKind::Diode, nets(&["out", "0"]), "diode").unwrap(),
        )
        .unwrap();
    let saved = SchematicStore::save(&root, 0, &schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn pnoise_referral_kappa_minus_one_diode_discriminates_from_carrier() {
    let root = diode_project("diode");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let args = |kappa: i32| {
        format!(
            "{{\"name\":\"diodereferral\",\"analysis\":\"pnoise\",\"period\":1e-3,\
             \"harmonics\":5,\"outputNode\":\"out\",\"startFrequency\":300,\
             \"stopFrequency\":300,\"points\":1,\"inputSource\":\"V_ZLO\",\
             \"conversionSideband\":{kappa},\"pnoiseSteps\":512,\"accuracy\":\"conservative\"}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &args(0)),
            tool_call(2, "simulate", &args(-1)),
        ],
    );
    let carrier = structured(&responses[0]);
    let converted = structured(&responses[1]);
    let carrier_density = signal_value(
        signal_named(carrier, "outputDensity").expect("carrier outputDensity"),
        "first",
    );
    let converted_density = signal_value(
        signal_named(converted, "outputDensity").expect("converted outputDensity"),
        "first",
    );
    let carrier_referred = signal_value(
        signal_named(carrier, "inputReferred").expect("carrier inputReferred"),
        "first",
    );
    let converted_referred = signal_value(
        signal_named(converted, "inputReferred").expect("converted inputReferred"),
        "first",
    );
    let ratio = converted_referred / carrier_referred;
    println!(
        "diode kappa discrimination: density {carrier_density:e} -> {converted_density:e}; \
         referred {carrier_referred:e} (k=0) -> {converted_referred:e} (k=-1); ratio {ratio}"
    );
    // Same f_out and same trajectory, so the output density is
    // the same in both runs; any referred difference is the
    // conversion-gain discrimination (the D1 gate pattern).
    assert!(
        (converted_density - carrier_density).abs() <= 1e-6 * carrier_density.abs(),
        "outputDensity moved between kappa runs"
    );
    assert_eq!(
        pnoise_block(converted)
            .get("conversionSideband")
            .and_then(JsonValue::as_i64),
        Some(-1)
    );
    assert!(ratio.is_finite() && ratio > 0.0, "ratio {ratio}");
    // Observed on this fixture (same run): referred density
    // 2.63806e-17 at kappa = 0 vs 1.66321e-16 at kappa = -1, a
    // ratio of 6.30 (printed above under --nocapture). The bound
    // asserts only the discrimination (over 2x either way), with
    // a 3x margin to the observed value; it is a spot check that
    // the sideband selects a different conversion gain, not an
    // analytic closed form.
    assert!(
        ratio < 0.5 || ratio > 2.0,
        "kappa=-1 referred must discriminate from the carrier by over 2x, ratio {ratio}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_tools_list_advertises_conversion_sideband_additively() {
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
        .get("conversionSideband")
        .expect("simulate conversionSideband property");
    assert_eq!(
        property.get("type").and_then(JsonValue::as_str),
        Some("integer")
    );
    let description = property
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("conversionSideband description");
    for fragment in [
        "pnoise",
        "D1 pair referral",
        "SSB-style",
        "inputSource",
        "experiments deferred",
        "rejected for other analyses",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    // inputSource now names the pnoise referral probe too.
    let input_description = properties
        .get("inputSource")
        .and_then(|property| property.get("description"))
        .and_then(JsonValue::as_str)
        .expect("inputSource description");
    for fragment in ["pnoise", "referral probe", "D1 pair referral", "SSB-style"] {
        assert!(
            input_description.contains(fragment),
            "{fragment} in {input_description}"
        );
    }
    // Placement: conversionSideband immediately after pnoiseSteps.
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
        index_of("conversionSideband"),
        index_of("pnoiseSteps") + 1,
        "{keys:?}"
    );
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
    // The tool description clause names the D1 pair referral.
    let description = simulate
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    for fragment in [
        "D1 pair referral",
        "SSB-style",
        "conversionSideband",
        "experiments deferred",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
