//! M8 release-gate end-to-end flow: an empty temporary directory to a
//! verified tapeout package, run twice with byte-identical manifests.
//!
//! The flow drives the real surfaces in the order a user would:
//!
//! 1. create the project through [`TransactionalProjectService::create`] with
//!    a fixed [`ObjectId`];
//! 2. store an inverter schematic through [`SchematicStore`];
//! 3. simulate it (`simulate`, operating point) and persist the exact result
//!    set through the result store;
//! 4. store the matching inverter layout through [`LayoutStore`];
//! 5. run DRC, LVS, and PEX through the MCP tools and persist their reports;
//! 6. run thermal, reliability, and EM (3D FDTD) solves so every signoff kind
//!    the tapeout package requires has a real report;
//! 7. package and verify the tapeout evidence and require `ready = true`.
//!
//! Running the whole flow in a second clean directory must produce a
//! byte-identical `manifest.json`: the recorded SHA-256 of the first manifest
//! is the reproducibility witness in `.project/validation/end-to-end-flow.toml`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_command::TransactionalProjectService;
use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::tapeout::{MANIFEST_FILE, package_directory, sha256_hex};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ObjectId, Rect};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

use crate::Check;
use crate::checks::guard;

/// Parity engine id: the flow is driven through the MCP gateway plus the
/// project stores.
pub const ENGINE: &str = "mcp";
/// Parity check name.
pub const NAME: &str = "schematic_to_gds_flow";
/// Design name: the stored layout, the stored schematic, and the package.
pub const DESIGN: &str = "inv";
/// Fixed project identity, as 32 lowercase hex characters.
pub const PROJECT_ID: &str = "0123456789abcdeffedcba9876543210";

/// Layout layers of the inverter fixture.
const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;

/// Clean DRC deck: metal and poly widths and metal spacing, all satisfied.
pub const DRC_DECK: &str = "ICSTUDIO_DRC\t1\nlayer\tM1\t10\t0\nlayer\tPOLY\t12\t0\n\
rule\tW1\tmin_width\tM1\t10\nrule\tS1\tmin_spacing\tM1\tM1\t10\n\
rule\tW2\tmin_width\tPOLY\t10\n";

/// LVS deck: the inverter device and label layers.
pub const LVS_DECK: &str = "ICSTUDIO_LVS\t1\nconductor\tMETAL\t10\t0\ncontact\tVIA\t11\t0\n\
gate\tPOLY\t12\t0\ndiff\tDIFF\t13\t0\n\
label\tin\t14\t0\nlabel\tout\t15\t0\nlabel\tvdd\t16\t0\nlabel\tvss\t17\t0\n";

/// PEX deck: one conductor layer with a sheet resistance and area capacitance.
pub const PEX_DECK: &str = "ICSTUDIO_PEX\t1\nconductor\tM1\t10\t0\t0.1\t1.0\n";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// An empty temporary directory.
fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-parity-e2e-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temporary directory");
    path
}

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

/// Shared poly gate crossing an NMOS and a PMOS diffusion, contacted to metal
/// `in`, `out`, `vdd`, and `vss`, with a label on every metal net.
fn inverter_shapes() -> Vec<LayoutShape> {
    vec![
        shape(POLY, 50, -20, 60, 330),
        shape(DIFF, 0, 0, 120, 100),
        shape(DIFF, 0, 200, 120, 300),
        shape(VIA, 10, 10, 20, 20),
        shape(VIA, 100, 10, 110, 20),
        shape(VIA, 10, 210, 20, 220),
        shape(VIA, 100, 210, 110, 220),
        shape(VIA, 50, 310, 60, 320),
        shape(METAL, 0, 0, 20, 220),
        shape(METAL, 95, 0, 115, 30),
        shape(METAL, 95, 200, 115, 230),
        shape(METAL, 45, 305, 65, 330),
        shape(LABEL_OUT, 5, 150, 15, 160),
        shape(LABEL_VSS, 100, 5, 110, 15),
        shape(LABEL_VDD, 100, 205, 110, 215),
        shape(LABEL_IN, 50, 310, 60, 320),
    ]
}

/// The matching inverter layout: one micrometre database unit.
fn inverter_layout(name: &str) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: inverter_shapes(),
        instances: Vec::new(),
    };
    let mut cells = std::collections::BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells,
    }
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The inverter schematic: supply and input sources for simulation plus the
/// PMOS/NMOS pair and the four ports the layout labels.
fn inverter_schematic(name: &str) -> Schematic {
    Schematic::new(name)
        .expect("schematic name")
        .with_port("in")
        .expect("port in")
        .with_port("out")
        .expect("port out")
        .with_port("vdd")
        .expect("port vdd")
        .with_port("vss")
        .expect("port vss")
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .expect("supply source"),
        )
        .expect("add VDD")
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                .expect("input source"),
        )
        .expect("add VIN")
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .expect("PMOS"),
        )
        .expect("add MP")
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vss", "vss"]),
                "nmos",
            )
            .expect("NMOS"),
        )
        .expect("add MN")
}

/// One `tools/call` through the real MCP stdio gateway, returning the
/// structured content.
fn call(server: &McpServer, id: u64, name: &str, arguments: &str) -> Result<JsonValue, String> {
    let request = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    );
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(request.into_bytes()), &mut output)
        .map_err(|error| format!("{name}: gateway error: {error}"))?;
    let text = String::from_utf8(output).map_err(|error| format!("{name}: {error}"))?;
    let line = text
        .lines()
        .next()
        .ok_or_else(|| format!("{name}: no response"))?;
    let response = parse(line).map_err(|error| format!("{name}: invalid response: {error}"))?;
    if let Some(error) = response.get("error") {
        return Err(format!("{name}: JSON-RPC error {error:?}"));
    }
    response
        .get("result")
        .and_then(|result| result.get("structuredContent"))
        .cloned()
        .ok_or_else(|| format!("{name}: response has no structuredContent"))
}

fn string(summary: &JsonValue, key: &str) -> Result<String, String> {
    summary
        .get(key)
        .and_then(JsonValue::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("summary is missing string '{key}': {summary:?}"))
}

fn integer(summary: &JsonValue, key: &str) -> Result<i64, String> {
    summary
        .get(key)
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| format!("summary is missing integer '{key}': {summary:?}"))
}

fn flag(summary: &JsonValue, key: &str) -> Result<bool, String> {
    match summary.get(key) {
        Some(JsonValue::Bool(value)) => Ok(*value),
        _ => Err(format!("summary is missing boolean '{key}': {summary:?}")),
    }
}

fn require_file(root: &Path, kind: &str, run: &str, file: &str) -> Result<(), String> {
    let path = root.join(".icstudio").join(kind).join(run).join(file);
    if path.is_file() {
        Ok(())
    } else {
        Err(format!("missing persisted artifact {}", path.display()))
    }
}

/// Every measured outcome of one flow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowOutcome {
    pub project_id: String,
    pub simulation_run: String,
    pub drc_run: String,
    pub drc_violations: usize,
    pub lvs_run: String,
    pub lvs_matched: bool,
    pub lvs_matched_devices: usize,
    pub pex_run: String,
    pub pex_nets: usize,
    pub thermal_run: String,
    pub reliability_run: String,
    pub em_run: String,
    pub tapeout_files: usize,
    pub ready: bool,
    pub all_hashes_match: bool,
    pub drc_clean: bool,
    pub lvs_gate_matched: bool,
    pub gds_round_trip: bool,
    /// The packaged `manifest.json` text.
    pub manifest: String,
    /// SHA-256 of the manifest bytes (the reproducibility witness).
    pub manifest_sha256: String,
}

/// Runs the full flow once in `root` (which must be empty) and returns its
/// measured outcome. Any failed step or gate is an error.
pub fn run_flow(root: &Path) -> Result<FlowOutcome, String> {
    let id = ObjectId::parse_hex(PROJECT_ID).map_err(|error| error.to_string())?;
    TransactionalProjectService::create(root, "m8-end-to-end", id)
        .map_err(|error| format!("create project: {error}"))?;

    let schematic = SchematicStore::save(root, 0, &inverter_schematic(DESIGN))
        .map_err(|error| format!("store schematic: {}", error.0))?;
    if schematic.revision() != 1 {
        return Err(format!(
            "stored schematic revision {} != 1",
            schematic.revision()
        ));
    }

    let server = McpServer::new(root.to_path_buf(), Some(root.to_path_buf()));

    // Simulate the schematic (operating point) and persist the result set.
    let simulation = call(
        &server,
        1,
        "simulate",
        &format!("{{\"name\":\"{DESIGN}\",\"analysis\":\"op\",\"persist\":true}}"),
    )?;
    let simulation_run = string(&simulation, "persistedRun")?;
    if string(&simulation, "analysis")? != "op" {
        return Err(format!(
            "simulation is not an operating point: {simulation:?}"
        ));
    }
    if simulation
        .get("nodeVoltages")
        .and_then(JsonValue::as_array)
        .is_none_or(<[JsonValue]>::is_empty)
    {
        return Err(format!(
            "simulation solved no node voltages: {simulation:?}"
        ));
    }
    require_file(root, "results", &simulation_run, "manifest.icres")?;

    LayoutStore::save(root, &inverter_layout(DESIGN))
        .map_err(|error| format!("store layout: {error}"))?;

    // DRC: expect a clean report and persist it.
    let drc = call(
        &server,
        2,
        "drc.run",
        &format!(
            "{{\"layout\":\"{DESIGN}\",\"rules\":\"{}\",\"persist\":true}}",
            escape(DRC_DECK)
        ),
    )?;
    let drc_run = string(&drc, "persistedRun")?;
    let drc_violations = integer(&drc, "violationCount")?;
    if drc_violations != 0 {
        return Err(format!("DRC is not clean: {drc_violations} violations"));
    }
    require_file(root, "drc", &drc_run, "report.json")?;

    // LVS: expect the layout to match the schematic netlist, and persist it.
    let lvs = call(
        &server,
        3,
        "lvs.run",
        &format!(
            "{{\"layout\":\"{DESIGN}\",\"schematic\":\"{DESIGN}\",\"rules\":\"{}\",\"persist\":true}}",
            escape(LVS_DECK)
        ),
    )?;
    let lvs_run = string(&lvs, "persistedRun")?;
    let lvs_matched = flag(&lvs, "matched")?;
    let lvs_matched_devices = integer(&lvs, "matchedDevices")? as usize;
    if !lvs_matched {
        return Err(format!("LVS did not match: {lvs:?}"));
    }
    require_file(root, "lvs", &lvs_run, "report.json")?;

    // PEX: expect at least one extracted net, and persist the report.
    let pex = call(
        &server,
        4,
        "pex.run",
        &format!(
            "{{\"layout\":\"{DESIGN}\",\"rules\":\"{}\",\"persist\":true}}",
            escape(PEX_DECK)
        ),
    )?;
    let pex_run = string(&pex, "persistedRun")?;
    let pex_nets = integer(&pex, "nets")? as usize;
    if pex_nets == 0 {
        return Err("PEX extracted no nets".to_string());
    }
    require_file(root, "pex", &pex_run, "report.json")?;

    // Thermal, reliability, and EM solves: real persisted reports so every
    // signoff kind the tapeout package requires is present. The thermal stack
    // is one 1 um silicon layer: the default 500 um layer at a micrometre
    // database unit would mesh 500k vertical units for no added evidence.
    let thermal = call(
        &server,
        5,
        "thermal.solve",
        &format!(
            "{{\"layout\":\"{DESIGN}\",\"stack\":{{\"layers\":[{{\"thicknessUm\":1.0,\
             \"conductivity\":148.0}}]}},\"persist\":true}}"
        ),
    )?;
    let thermal_run = string(&thermal, "persistedRun")?;
    require_file(root, "thermal", &thermal_run, "result.json")?;

    // A uniform 350 K stress temperature keeps reliability off the thermal
    // solve; the EM/IR aging solve itself still runs over the layout.
    let reliability = call(
        &server,
        6,
        "reliability.solve",
        &format!("{{\"layout\":\"{DESIGN}\",\"temperatureK\":350,\"persist\":true}}"),
    )?;
    let reliability_run = string(&reliability, "persistedRun")?;
    require_file(root, "reliability", &reliability_run, "result.json")?;

    let em = call(
        &server,
        7,
        "em3d.solve",
        "{\"grid\":[4,4,4],\"cellsPerWavelength\":4,\"steps\":64,\"persist\":true}",
    )?;
    let em_run = string(&em, "persistedRun")?;
    require_file(root, "em3d", &em_run, "result.json")?;

    // Package and verify the tapeout evidence.
    let packaged = call(
        &server,
        8,
        "tapeout.package",
        &format!("{{\"design\":\"{DESIGN}\"}}"),
    )?;
    let tapeout_files = integer(&packaged, "files")? as usize;
    let verified = call(
        &server,
        9,
        "tapeout.verify",
        &format!("{{\"design\":\"{DESIGN}\"}}"),
    )?;
    let ready = flag(&verified, "ready")?;
    let all_hashes_match = flag(&verified, "allHashesMatch")?;
    let drc_clean = flag(&verified, "drcClean")?;
    let lvs_gate_matched = flag(&verified, "lvsMatched")?;
    let gds_round_trip = flag(&verified, "gdsRoundTrip")?;
    let reasons = verified
        .get("reasons")
        .and_then(JsonValue::as_array)
        .map(<[JsonValue]>::len)
        .ok_or_else(|| format!("verify summary is missing 'reasons': {verified:?}"))?;
    if !(ready && all_hashes_match && drc_clean && lvs_gate_matched && gds_round_trip) {
        return Err(format!(
            "tapeout is not ready: ready={ready} hashes={all_hashes_match} drc={drc_clean} \
             lvs={lvs_gate_matched} gds={gds_round_trip} ({verified:?})"
        ));
    }
    if reasons != 0 {
        return Err(format!("tapeout has {reasons} reasons: {verified:?}"));
    }

    let manifest_path = package_directory(root, DESIGN)
        .map_err(|error| error.0)?
        .join(MANIFEST_FILE);
    let manifest_bytes = std::fs::read(&manifest_path)
        .map_err(|error| format!("read {}: {error}", manifest_path.display()))?;
    let manifest = String::from_utf8(manifest_bytes.clone())
        .map_err(|error| format!("manifest is not UTF-8: {error}"))?;
    let manifest_sha256 = sha256_hex(&manifest_bytes);

    Ok(FlowOutcome {
        project_id: PROJECT_ID.to_string(),
        simulation_run,
        drc_run,
        drc_violations: drc_violations as usize,
        lvs_run,
        lvs_matched,
        lvs_matched_devices,
        pex_run,
        pex_nets,
        thermal_run,
        reliability_run,
        em_run,
        tapeout_files,
        ready,
        all_hashes_match,
        drc_clean,
        lvs_gate_matched,
        gds_round_trip,
        manifest,
        manifest_sha256,
    })
}

/// Runs the whole flow in two fresh temporary directories and requires
/// byte-identical manifests. Both directories are removed afterwards.
pub fn run_flow_twice() -> Result<(FlowOutcome, FlowOutcome), String> {
    let first_root = unique_temp("first");
    let second_root = unique_temp("second");
    let first = run_flow(&first_root);
    let second = run_flow(&second_root);
    let _ = std::fs::remove_dir_all(&first_root);
    let _ = std::fs::remove_dir_all(&second_root);
    let first = first?;
    let second = second?;
    if first.manifest != second.manifest {
        return Err(format!(
            "two clean runs produced different manifests: {} vs {}",
            first.manifest_sha256, second.manifest_sha256
        ));
    }
    if first.manifest_sha256 != second.manifest_sha256 {
        return Err(format!(
            "two clean runs produced different manifest hashes: {} vs {}",
            first.manifest_sha256, second.manifest_sha256
        ));
    }
    Ok((first, second))
}

/// The parity-check form of the flow: it runs twice from clean directories and
/// the manifests agree. `measured` is the packaged file count (9 signoff
/// files). It is deliberately not in the check registry: the recorded
/// benchmark baseline at `.project/benchmarks/baseline.toml` covers the
/// registry exactly, so adding a check would invalidate it.
pub fn schematic_to_gds_flow() -> Check {
    guard(ENGINE, NAME, || {
        let (first, _second) = run_flow_twice()?;
        Ok(Check::custom(
            ENGINE,
            NAME,
            9.0,
            first.tapeout_files as f64,
            0.0,
            first.ready,
            &format!(
                "create project {} -> store schematic -> simulate op ({}) -> store layout -> \
                 DRC {} violations ({}) -> LVS matched {} devices ({}) -> PEX {} nets ({}) -> \
                 thermal ({}) -> reliability ({}) -> EM 3D ({}) -> tapeout package {} files, \
                 verify ready with all hashes, DRC, LVS, and GDS round trip; \
                 two clean runs reproduced manifest sha256 {}",
                first.project_id,
                first.simulation_run,
                first.drc_violations,
                first.drc_run,
                first.lvs_matched_devices,
                first.lvs_run,
                first.pex_nets,
                first.pex_run,
                first.thermal_run,
                first.reliability_run,
                first.em_run,
                first.tapeout_files,
                first.manifest_sha256
            ),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flow_is_reproducible_from_two_clean_directories() {
        let (first, second) = run_flow_twice().expect("the flow runs twice");
        assert!(first.ready, "{first:?}");
        assert!(first.all_hashes_match);
        assert!(first.drc_clean);
        assert!(first.lvs_gate_matched);
        assert!(first.gds_round_trip);
        assert_eq!(first.drc_violations, 0);
        assert!(first.lvs_matched);
        assert!(first.lvs_matched_devices >= 2);
        assert!(first.pex_nets > 0);
        assert_eq!(first.tapeout_files, 9);
        assert_eq!(first.manifest, second.manifest);
        assert_eq!(first.manifest_sha256, second.manifest_sha256);
    }
}
