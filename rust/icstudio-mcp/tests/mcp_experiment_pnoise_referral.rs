//! MCP `experiment.*` PNoise input referral: the optional
//! `pnoiseInputSource`/`pnoiseConversionSideband` pair within the
//! PNoise group switches every measure/persist evaluation from the
//! output-referred density to the pair-referred density
//! (`icstudio_spice::pnoise_referred_density`, sqrt of the referred
//! PSD in probe-referred units) at the derived
//! `f_in = pnoiseFreq - κ*f0`.
//!
//! The resistive fixture is LTI, so at `κ = 0` the referred density
//! collapses to the OP-referred analytic band derived in-test: the
//! divider gain from the LO probe to `out` is `1/2`, so the referred
//! PSD is `S_out / |G|^2 = 4 * S_out`. Covers the analytic corners
//! density (including the persisted `pnoise` manifest carrying both
//! `outputDensity` and `inputReferred`, plus the history descriptor
//! referral members after `pnoiseFreq`), typed == flattened
//! persisted-run identity, explicit sideband `0` == omitted-with-probe
//! (and explicit `0` without a probe == omitted referral, the landed
//! validator pair rule), a PSS-trajectory (`pnoiseSteps`) referred
//! spot, Monte Carlo/yield/optimize/sensitivity spots, the
//! `-32602`-before-`-32003` validation matrix on all five kinds
//! (referral + prior mutuals including PXF, grouping, blank source
//! per the landed validator split, wrong types, range/cap, the
//! nonzero-without-probe pair rule, derived `f_in` positivity and
//! derived-axis DC crossing, well-formed shapes reaching `-32003`),
//! saved-spec synthesis equality with a direct call (including
//! explicit `0`), hand-written invalid saved specs, and the additive
//! TOOLS schemas.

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
        "icstudio-mcp-experiment-pnoise-referral-{label}-{}-{}",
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
        .expect("integer code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error message")
        .get("message")
        .expect("string message")
        .as_str()
        .expect("string message")
}

/// Boltzmann constant (J/K), the value the noise engine uses.
const BOLTZMANN: f64 = 1.380_649e-23;
/// Nominal engine temperature in kelvin (`NOMINAL_TEMPERATURE_K`).
const TEMPERATURE_K: f64 = 300.15;
/// The single PNoise output frequency of the analytic runs (Hz).
const PNOISE_FREQ: f64 = 300.0;

fn analytic_psd(r: f64) -> f64 {
    4.0 * BOLTZMANN * TEMPERATURE_K * (r / 2.0)
}

fn analytic_density(r: f64) -> f64 {
    analytic_psd(r).sqrt()
}

/// Analytic carrier-referred PSD (`κ = 0`, probe `ZLO`): the divider
/// gain from `lo` to `out` is `1/2`, so
/// `S_in = S_out / (1/2)^2 = 4 * S_out`.
fn analytic_referred_psd(r: f64) -> f64 {
    analytic_psd(r) / 0.25
}

fn analytic_referred_density(r: f64) -> f64 {
    analytic_referred_psd(r).sqrt()
}

const REL_BAND: f64 = 1e-4;

fn rel_close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= REL_BAND * expected.abs()
}

/// The three required PNoise arguments (no leading comma here; call
/// sites add the comma).
const PNOISE3: &str = "\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":300";

/// The five required PAC arguments (mutual-exclusion cases only).
const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

/// The six required PXF arguments (mutual-exclusion cases only).
const PXF6: &str = "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
    \"pxfInputSources\":[\"APROBE\"],\
    \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2";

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
        "experiment-pnoise-referral-demo",
        icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rpnoise()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn corner_values(body: &JsonValue) -> Vec<f64> {
    body.get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array")
        .iter()
        .map(|corner| {
            assert_eq!(corner.get("error"), Some(&JsonValue::Null));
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

fn corners_args(extra: &str) -> String {
    format!(
        "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
         \"measure\":\"out\",{PNOISE3}{extra},\"persist\":true}}"
    )
}

#[test]
fn corners_referred_density_matches_analytic_persists_and_hashes_descriptor() {
    let root = rpnoise_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Typed probe, sideband omitted (carrier 0 default).
            tool_call(
                1,
                "experiment.corners",
                &corners_args(",\"pnoiseInputSource\":\"ZLO\""),
            ),
            tool_call(
                2,
                "experiment.history",
                "{\"schematic\":\"rpnoise\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_referred_density(r);
        assert!(
            rel_close(*value, exact),
            "r={r} referred density {value} vs analytic {exact} at {PNOISE_FREQ} Hz"
        );
    }
    // Persisted manifests are PNoise runs carrying the unchanged
    // output density plus the pair-referred density (V^2/Hz for the
    // voltage probe) on the derived axis ([300] at κ = 0).
    let run_ids = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(run_ids.len(), 2);
    for (index, run_id) in run_ids.iter().enumerate() {
        let r = [1000.0, 2000.0][index];
        let run_id = run_id.as_str().expect("persisted run id");
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
        assert_eq!(stored.manifest().analysis, "pnoise");
        assert_eq!(
            stored.signals().len(),
            2,
            "{:?}",
            stored.signals().keys().collect::<Vec<_>>()
        );
        let output = stored
            .signals()
            .get("outputDensity")
            .expect("persisted outputDensity signal");
        assert_eq!(output.unit, "V^2/Hz");
        assert_eq!(output.axis, vec![PNOISE_FREQ]);
        assert!(
            rel_close(output.values[0], analytic_psd(r)),
            "persisted output PSD {} vs analytic {} (r={r})",
            output.values[0],
            analytic_psd(r)
        );
        let referred = stored
            .signals()
            .get("inputReferred")
            .expect("persisted inputReferred signal");
        assert_eq!(
            referred.unit, "V^2/Hz",
            "persisted referred unit: {referred:?}"
        );
        assert_eq!(referred.axis, vec![PNOISE_FREQ]);
        assert_eq!(referred.values.len(), 1);
        assert!(
            rel_close(referred.values[0], analytic_referred_psd(r)),
            "persisted referred PSD {} vs analytic {} (r={r})",
            referred.values[0],
            analytic_referred_psd(r)
        );
    }
    // Descriptor: both referral members after `pnoiseFreq` whenever
    // a probe is present (sideband omitted still spells the carrier
    // 0), the typed probe exactly as given.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rpnoise",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let num = icstudio_project::experiment_history_number;
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pnoisePeriod\":{},\"pnoiseHarmonics\":3,\"pnoiseFreq\":{},\
         \"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":0}}",
        num(1e-3),
        num(PNOISE_FREQ)
    ));
    let entries = structured(&responses[1])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected).as_str()),
        "referral-extended descriptor: {expected}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn typed_flattened_and_explicit_zero_share_the_persisted_run() {
    let root = rpnoise_project("typed-flat");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let one = |extra: &str| {
        format!(
            "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",{PNOISE3}{extra},\"persist\":true}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &one(",\"pnoiseInputSource\":\"ZLO\""),
            ),
            tool_call(
                2,
                "experiment.corners",
                &one(",\"pnoiseInputSource\":\"V_ZLO\",\"pnoiseConversionSideband\":0"),
            ),
            tool_call(
                3,
                "experiment.corners",
                &one(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":0"),
            ),
            tool_call(4, "experiment.corners", &one("")),
            // Explicit sideband 0 without a probe: the landed
            // validator pair rule keeps it as carrier referral-off.
            tool_call(
                5,
                "experiment.corners",
                &one(",\"pnoiseConversionSideband\":0"),
            ),
        ],
    );
    let typed = structured(&responses[0]);
    let flat = structured(&responses[1]);
    let explicit = structured(&responses[2]);
    let off = structured(&responses[3]);
    let zero_off = structured(&responses[4]);
    assert_eq!(
        persisted_run_id(flat),
        persisted_run_id(typed),
        "typed instance name must resolve to the flattened bound run"
    );
    assert_eq!(
        persisted_run_id(explicit),
        persisted_run_id(typed),
        "explicit sideband 0 with a probe must equal the omitted-sideband run"
    );
    assert_eq!(
        persisted_run_id(zero_off),
        persisted_run_id(off),
        "explicit sideband 0 without a probe must equal the omitted-referral run"
    );
    assert_ne!(persisted_run_id(typed), persisted_run_id(off));
    assert!(rel_close(
        corner_values(typed)[0],
        analytic_referred_density(1000.0)
    ));
    assert!(rel_close(corner_values(off)[0], analytic_density(1000.0)));
    assert!(rel_close(
        corner_values(zero_off)[0],
        analytic_density(1000.0)
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn referred_pss_trajectory_matches_analytic() {
    let root = rpnoise_project("pss-ref");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            &format!(
                "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
                 \"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"ZLO\",\
                 \"pnoiseSteps\":128}}"
            ),
        )],
    );
    let values = corner_values(structured(&responses[0]));
    let exact = analytic_referred_density(1000.0);
    assert!(
        rel_close(values[0], exact),
        "PSS-trajectory referred density {} vs analytic {exact}",
        values[0]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_yield_referred_spot_shift_vs_operating_point() {
    let root = rpnoise_project("mc-yield-ref");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_referred_density(1000.0);
    let mc_args = |referred: bool| {
        let suffix = if referred {
            format!(",{PNOISE3},\"pnoiseInputSource\":\"ZLO\"")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |referred: bool| {
        let suffix = if referred {
            format!(",{PNOISE3},\"pnoiseInputSource\":\"ZLO\"")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":{},\"high\":{}}}{suffix}}}",
            exact * 0.95,
            exact * 1.05
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.montecarlo", &mc_args(true)),
            tool_call(2, "experiment.montecarlo", &mc_args(false)),
            tool_call(3, "experiment.yield", &yield_args(true)),
            tool_call(4, "experiment.yield", &yield_args(false)),
        ],
    );
    let referred_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(referred_samples.len(), 3);
    for sample in referred_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.05 * exact,
            "referred sample {value} vs analytic {exact}"
        );
    }
    let op_samples = structured(&responses[1])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    let op_first = op_samples[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("op sample value");
    assert!(op_first.abs() <= 0.05 * exact, "op sample {op_first}");
    assert_eq!(
        structured(&responses[2])
            .get("passing")
            .and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        structured(&responses[2])
            .get("yield")
            .and_then(JsonValue::as_f64),
        Some(1.0),
        "{:?}",
        structured(&responses[2])
    );
    assert_eq!(
        structured(&responses[3])
            .get("passing")
            .and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(
        structured(&responses[3])
            .get("yield")
            .and_then(JsonValue::as_f64),
        Some(0.0)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_and_sensitivity_referred() {
    let root = rpnoise_project("opt-sens-ref");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let target = analytic_referred_density(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {PNOISE3},\"pnoiseInputSource\":\"ZLO\",\"maxIterations\":250,\"tolerance\":1e-12}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"parameters\":[\"rval\"],{PNOISE3},\
                     \"pnoiseInputSource\":\"ZLO\"}}"
                ),
            ),
        ],
    );
    let body = structured(&responses[0]);
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("finite objective: {body:?}"));
    assert!(objective.is_finite(), "objective {objective}: {body:?}");
    let start_residual = analytic_referred_density(1000.0) - target;
    let start_objective = start_residual * start_residual;
    assert!(
        objective <= start_objective * 1.0001,
        "objective {objective} must not exceed the start objective {start_objective}: {body:?}"
    );
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!((500.0..=3000.0).contains(&best), "best rval {best} in box");

    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("nominal output: {body:?}"));
    let exact = analytic_referred_density(1000.0);
    assert!(
        rel_close(nominal, exact),
        "nominal {nominal} vs analytic {exact}"
    );
    let entries = body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    assert_eq!(entries.len(), 1, "{body:?}");
    let entry = &entries[0];
    let gradient = entry
        .get("gradient")
        .and_then(JsonValue::as_f64)
        .expect("entry gradient");
    let h_fd = 1e-6 * (1.0 + 1000.0f64);
    let exact_gradient = (analytic_referred_density(1000.0 + h_fd)
        - analytic_referred_density(1000.0 - h_fd))
        / (2.0 * h_fd);
    assert!(gradient > 0.0, "gradient sign: {gradient}");
    let ratio = gradient / exact_gradient;
    assert!(
        (0.8..=1.2).contains(&ratio),
        "gradient {gradient} vs analytic {exact_gradient} (ratio {ratio}; body: {body:?})"
    );
    assert_eq!(entry.get("nonFinite"), Some(&JsonValue::Bool(false)));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn referral_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.2,\"high\":0.6}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"target\":0.25,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    let trio_ref = |extra: &str| format!(",{PNOISE3}{extra}");
    let cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        // Referral + every prior mode is mutually exclusive
        // (mutual wins over grouping and values).
        (
            format!(
                ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec![
                "'pssPeriod'/'pnoisePeriod'",
                "mutually exclusive",
                "/pnoiseInputSource",
            ],
            vec![],
        ),
        (
            format!(
                ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'pssAutoPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",\"hbPeriod\":1e-3,\"hbHarmonics\":3{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'hbPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'dcSource'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",\"tranStop\":2e-4,\"tranStep\":1e-6{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'tranStop'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",\"acFreq\":300{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'acFreq'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",\"noiseFreq\":300{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\"")
            ),
            vec!["'noiseFreq'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PAC5}{}", trio_ref(",\"pnoiseInputSource\":\"ZLO\"")),
            vec!["'pacPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(
                ",{PXF6}{}",
                trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":-1")
            ),
            vec![
                "'pxfPeriod'/'pnoisePeriod'",
                "mutually exclusive",
                "/pnoiseConversionSideband",
            ],
            vec![],
        ),
        (
            // A referral key alone still counts as PNoise presence
            // for the mutual exclusions (before the grouping).
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"pnoiseInputSource\":\"ZLO\"".to_string(),
            vec!["'pssPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec!["requires 'pnoisePeriod'"],
        ),
        // Grouping: a referral key alone names itself.
        (
            ",\"pnoiseInputSource\":\"ZLO\"".to_string(),
            vec!["'pnoiseInputSource' requires 'pnoisePeriod'"],
            vec![],
        ),
        (
            ",\"pnoiseConversionSideband\":1".to_string(),
            vec!["'pnoiseConversionSideband' requires 'pnoisePeriod'"],
            vec![],
        ),
        (
            ",\"pnoiseInputSource\":\"ZLO\",\"pnoiseSteps\":128".to_string(),
            vec!["'pnoiseInputSource' requires 'pnoisePeriod'"],
            vec![],
        ),
        // Source shape: wrong-typed and blank (the landed validator
        // refuses blank as a pure value -- no default probe).
        (
            trio_ref(",\"pnoiseInputSource\":42"),
            vec!["'pnoiseInputSource' must be a string"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":null"),
            vec!["'pnoiseInputSource' must be a string"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"\""),
            vec!["'pnoiseInputSource' must be a non-blank string"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"   \""),
            vec!["'pnoiseInputSource' must be a non-blank string"],
            vec![],
        ),
        // Sideband shape via the shared signed-integer parser.
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":\"1\""),
            vec!["'pnoiseConversionSideband'"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":1.5"),
            vec!["'pnoiseConversionSideband'"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":null"),
            vec!["'pnoiseConversionSideband'"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":true"),
            vec!["'pnoiseConversionSideband'"],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":3000000000"),
            vec!["'pnoiseConversionSideband'"],
            vec![],
        ),
        // Pair rule: nonzero without a probe; range fires first.
        (
            trio_ref(",\"pnoiseConversionSideband\":2"),
            vec![
                "'pnoiseConversionSideband' requires 'pnoiseInputSource'",
                "is nonzero while",
            ],
            vec![],
        ),
        (
            trio_ref(",\"pnoiseConversionSideband\":99"),
            vec!["must be between -10 and 10"],
            vec!["requires 'pnoiseInputSource'"],
        ),
        // Range and harmonic cap with a probe.
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":4"),
            vec![
                "must be between -3 and 3",
                "|pnoiseConversionSideband| <= pnoiseHarmonics",
            ],
            vec![],
        ),
        (
            ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":10,\"pnoiseFreq\":300,\
             \"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":11"
                .to_string(),
            vec!["must be between -10 and 10"],
            vec![],
        ),
        // Derived axis: f_in <= 0, then derived DC crossing.
        (
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":1"),
            vec!["must give a positive derived input frequency"],
            vec![],
        ),
        (
            ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":5,\"pnoiseFreq\":10000,\
             \"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":5"
                .to_string(),
            vec!["derived input frequency must not cross DC"],
            vec![],
        ),
        (
            // Output-axis DC crossing still fires before referral.
            ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":1000,\
             \"pnoiseInputSource\":\"ZLO\""
                .to_string(),
            vec!["'pnoiseFreq' must not cross DC"],
            vec![],
        ),
        // Order pins (validator order): blank source beats a bad
        // sideband shape; a bad sideband beats the steps sub-stage.
        (
            trio_ref(",\"pnoiseInputSource\":\"\",\"pnoiseConversionSideband\":\"x\""),
            vec!["'pnoiseInputSource' must be a non-blank string"],
            vec!["pnoiseConversionSideband"],
        ),
        (
            trio_ref(
                ",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":\"x\",\
                 \"pnoiseSteps\":5",
            ),
            vec!["'pnoiseConversionSideband'"],
            vec!["'pnoiseSteps'"],
        ),
        (
            trio_ref(
                ",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":1,\
                 \"pnoiseSteps\":5",
            ),
            vec!["must give a positive derived input frequency"],
            vec!["'pnoiseSteps'"],
        ),
    ];

    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments, forbidden) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.clone(), forbidden.clone()));
        }
        // Well-formed referral shapes pass argument validation and
        // reach the active-project check -- including an explicit
        // carrier 0 without a probe (the valid referral-off pair).
        for suffix in [
            trio_ref(""),
            trio_ref(",\"pnoiseInputSource\":\"ZLO\""),
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":0"),
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":-3"),
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":-1"),
            trio_ref(",\"pnoiseConversionSideband\":0"),
            trio_ref(",\"pnoiseInputSource\":\"ZLO\",\"pnoiseSteps\":128"),
            trio_ref(
                ",\"pnoiseInputSource\":\"V_ZLO\",\"pnoiseConversionSideband\":0,\"pnoiseSteps\":0",
            ),
        ] {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
        }
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (index, (response, (code, fragments, forbidden))) in
        responses.iter().zip(&expectations).enumerate()
    {
        assert_eq!(error_code(response), *code, "index {index}: {response:?}");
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
fn saved_referred_run_equals_direct_including_explicit_zero() {
    let root = rpnoise_project("saved-ref");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_ref = format!(
        "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\
         \"pnoiseInputSource\":\"ZLO\",\"pnoiseConversionSideband\":0,\"persist\":true}}"
    );
    let direct_off = format!(
        "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_ref),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pnoise-ref-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"ZLO\",\
                     \"pnoiseConversionSideband\":0,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pnoise-ref-corners\"}"),
            tool_call(4, "experiment.corners", &direct_off),
            tool_call(
                5,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pnoise-zero-off\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PNOISE3},\"pnoiseConversionSideband\":0,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(6, "experiment.run", "{\"name\":\"pnoise-zero-off\"}"),
        ],
    );
    assert_eq!(
        structured(&responses[2]),
        structured(&responses[0]),
        "saved referred run differs from the direct referred call"
    );
    assert_eq!(
        structured(&responses[5]),
        structured(&responses[3]),
        "saved explicit-0-off run differs from the direct legacy call"
    );

    // Hand-written invalid saved specs are refused at run naming
    // the problem (store validator at open, or synthesis), before
    // any simulation.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    let handwritten: [(&str, String, &str); 6] = [
        (
            "pnoise-ref-blank-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"\"}}}}"
            ),
            "pnoiseInputSource",
        ),
        (
            "pnoise-ref-range-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"ZLO\",\
                 \"pnoiseConversionSideband\":99}}}}"
            ),
            "pnoiseConversionSideband",
        ),
        (
            "pnoise-ref-cap-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"ZLO\",\
                 \"pnoiseConversionSideband\":4}}}}"
            ),
            "pnoiseConversionSideband",
        ),
        (
            "pnoise-ref-derived-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"pnoiseInputSource\":\"ZLO\",\
                 \"pnoiseConversionSideband\":1}}}}"
            ),
            "pnoiseConversionSideband",
        ),
        (
            "pnoise-ref-pair-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"pnoiseConversionSideband\":2}}}}"
            ),
            "requires 'pnoiseInputSource'",
        ),
        (
            "pnoise-ref-alone-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pnoiseInputSource\":\"ZLO\"}}"
                .to_string(),
            "pnoiseInputSource' requires 'pnoisePeriod'",
        ),
    ];
    let mut requests = Vec::new();
    for (index, (name, document, _)) in handwritten.iter().enumerate() {
        std::fs::write(experiments.join(format!("{name}.json")), document).unwrap();
        requests.push(tool_call(
            10 + index as u64,
            "experiment.run",
            &format!("{{\"name\":\"{name}\"}}"),
        ));
    }
    let responses = serve(&server, &requests);
    for (index, (_, _, fragment)) in handwritten.iter().enumerate() {
        let code = error_code(&responses[index]);
        assert!(
            code == -32001 || code == -32602,
            "code {code}: {:?}",
            responses[index]
        );
        let message = error_message(&responses[index]);
        assert!(message.contains(fragment), "{message}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_the_referral_properties_additively() {
    let root = unique_temp("tools-list-ref");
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
        // The run tools append one history line per completed run, so
        // they are not read-only annotations.
        assert_eq!(
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint")),
            Some(&JsonValue::Bool(false)),
            "{name}: {tool:?}"
        );
        let schema = tool.get("inputSchema").expect("inputSchema");
        let properties = schema.get("properties").expect("properties");
        for (field, ty) in [
            ("pnoiseInputSource", "string"),
            ("pnoiseConversionSideband", "integer"),
        ] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some(ty),
                "{name} {field}: {property:?}"
            );
        }
        let input_description = properties
            .get("pnoiseInputSource")
            .and_then(|property| property.get("description"))
            .and_then(JsonValue::as_str)
            .expect("pnoiseInputSource description");
        for fragment in [
            "referral probe",
            "no default probe",
            "pair-referred",
            "V/sqrt(Hz)",
            "A/sqrt(Hz)",
            "HB-only legacy default",
            "PSS trajectory",
        ] {
            assert!(
                input_description.contains(fragment),
                "{name} input description missing {fragment}: {input_description}"
            );
        }
        let sideband_description = properties
            .get("pnoiseConversionSideband")
            .and_then(|property| property.get("description"))
            .and_then(JsonValue::as_str)
            .expect("pnoiseConversionSideband description");
        for fragment in ["carrier", "explicit 0 without a source", "pnoiseHarmonics"] {
            assert!(
                sideband_description.contains(fragment),
                "{name} sideband description missing {fragment}: {sideband_description}"
            );
        }
        // Placement: referral properties immediately after
        // `pnoiseFreq`, before `pnoiseSteps`.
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
            index_of("pnoiseInputSource"),
            index_of("pnoiseFreq") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pnoiseConversionSideband"),
            index_of("pnoiseInputSource") + 1,
            "{name}: {keys:?}"
        );
        // `pnoiseSteps` follows `pnoiseAutonomous` (the
        // autonomous experiment slice inserted it between the
        // conversion sideband and the steps); referral placement
        // itself is unchanged.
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
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        for field in ["pnoiseInputSource", "pnoiseConversionSideband"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        for fragment in [
            "pnoiseInputSource",
            "pair-referred",
            "V/sqrt(Hz)",
            "A/sqrt(Hz)",
            "pnoiseConversionSideband*f0",
        ] {
            assert!(
                description.contains(fragment),
                "{name} description missing {fragment}: {description}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}
