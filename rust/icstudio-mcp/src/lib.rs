//! Model Context Protocol stdio gateway over the same project services as the
//! CLI and desktop.
//!
//! The M1 surface is read-only; the M2 surface adds durable schematic
//! inspection, semantic patches, and native SPICE simulation. The gateway never
//! parses project files itself: every project read goes through
//! [`TransactionalProjectService`], the same path the CLI uses. Rust port of
//! `dev.icstudio.mcp.McpServer`.

mod collaboration;
mod drc;
mod em;
mod em3d;
mod emir;
mod fieldpex;
pub mod jobs;
mod layout;
mod lef;
mod library;
mod lvs;
mod pdk;
mod pex;
mod photonics;
pub mod recipe;
mod reliability;
pub mod request;
mod results;
mod saved_experiments;
mod tapeout;
mod technology;
mod thermal;
mod tools;

use std::io::{BufRead, Write};
use std::path::PathBuf;

use icstudio_command::TransactionalProjectService;
use icstudio_platform::ProgrammeEvidence;
use icstudio_platform::json::escape;
use icstudio_platform::text::trim;
use icstudio_results::ResultStore;

pub use request::JsonRpcRequest;

/// Scoped claim reported to clients; it deliberately does not assert solver or
/// editor capability.
pub const CLAIM: &str =
    "Rust + gpui migration in progress; Java 25 Swing M1 stack retained as conformance oracle";

const TOOLS: &str = "{\"tools\":[\
{\"name\":\"capability.report\",\"title\":\"Report ICStudio capabilities\",\
\"description\":\"Return the evidence-backed capability matrix and conservative truth score.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"project.inspect\",\"title\":\"Inspect active ICStudio project\",\
\"description\":\"Return the same authoritative project and revision summary exposed by the CLI.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"schematic.create\",\"title\":\"Create stored schematic\",\
\"description\":\"Create a new empty stored schematic and persist it at revision 1.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"New schematic name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"schematic.inspect\",\"title\":\"Inspect stored schematic\",\
\"description\":\"Return the bounded revision, ports, instances, and parameters of a stored schematic.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored schematic name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"schematic.patch\",\"title\":\"Patch stored schematic\",\
\"description\":\"Apply semantic operations all-or-nothing; dry runs preview the canonical netlist summary.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\"},\"expectedRevision\":{\"type\":\"integer\"},\"dryRun\":{\"type\":\"boolean\"},\"operations\":{\"type\":\"array\",\"items\":{\"type\":\"object\"}}},\"required\":[\"name\",\"expectedRevision\",\"operations\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"simulate\",\"title\":\"Simulate stored schematic or SPICE netlist\",\
\"description\":\"Simulate a stored schematic (by name) or a SPICE netlist file such as the PEX back-annotated netlist (by netlist, a path relative to the active project; mutually exclusive with name) with the native SPICE engine (op, dc, tran, pss, pss-auto, hb, ac, or noise; hb is bounded single-tone harmonic balance over one stimulus period, requiring period (seconds) and harmonics (retained harmonics, 1 to 10); solver selects the dense or sparse linear solver, adaptive enables LTE step control for tran, and temperatureCelsius optionally sets the simulation temperature in degrees Celsius converted to kelvin (+273.15) for the spice temperature hook; absent keeps the engine nominal behaviour and the legacy run identity), returning a bounded summary (at most 16 samples and 16 signals with min/max/first/last per signal); persist stores the exact result set under the active project. With name, an optional parameters object overrides stored schematic parameters for this run only (the stored schematic is unchanged; the tool's accuracy, solver, adaptive, and persist arguments still apply) and is rejected with netlist. With netlist, an optional verilogA array of project-relative Verilog-A file paths binds companion modules through X-spelling (X1 <nodes> <module-name>; bounded subset only, no instance parameter overrides), and the same applies to the name+parameters flattened path; a plain name run rejects verilogA. An optional devicePackage selects the structural DevicePackage validating primitive parameters on every branch (a sky130_style/gf180_style scaffold name alone, superseding package for binding too; or, with pdkRegistry -- a directory relative to the active project, required to be paired with devicePackage -- a PDK pack whose devices validate with their defined bounds); absent keeps the package selection, and the package is validation-only (no run-identity change for passing runs).\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored schematic name (mutually exclusive with netlist)\"},\"netlist\":{\"type\":\"string\",\"description\":\"SPICE netlist path relative to the active project, e.g. .icstudio/pex/<runId>/backannotated.spice (mutually exclusive with name; '..' and absolute paths are rejected)\"},\"verilogA\":{\"type\":\"array\",\"items\":{\"type\":\"string\"},\"description\":\"Companion Verilog-A file paths relative to the active project, bound via X-spelling (netlist mode, or name with parameters overrides; bounded subset limits apply; rejected for a plain stored-schematic run)\"},\"parameters\":{\"type\":\"object\",\"additionalProperties\":{\"type\":\"string\"},\"description\":\"Run-only schematic parameter overrides by name to string value (name mode only; stored schematic unchanged; undeclared names are added)\"},\"analysis\":{\"type\":\"string\",\"enum\":[\"op\",\"dc\",\"tran\",\"pss\",\"pss-auto\",\"hb\",\"ac\",\"noise\"]},\"package\":{\"type\":\"string\",\"enum\":[\"sky130_style\",\"gf180_style\"],\"default\":\"sky130_style\",\"description\":\"Structural scaffold used to resolve device names and, when devicePackage is absent, to select the validating structural package; with pdkRegistry+devicePackage it remains the binding scaffold (distinct from modelPackage)\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged)\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances\"},\"source\":{\"type\":\"string\",\"description\":\"DC sweep source (analysis dc)\"},\"start\":{\"type\":\"number\",\"description\":\"DC sweep first value (analysis dc)\"},\"stop\":{\"type\":\"number\",\"description\":\"DC sweep last value (analysis dc)\"},\"step\":{\"type\":\"number\",\"description\":\"DC sweep increment (analysis dc)\"},\"timeStep\":{\"type\":\"number\",\"description\":\"Step in seconds (analysis tran; for pss the fixed integration step within one period; for pss-auto the step divisor: steps per period = round(period/timeStep), at least 2)\"},\"period\":{\"type\":\"number\",\"description\":\"Stimulus period in seconds (required for analysis pss and for hb; for pss-auto the initial period guess in seconds, solved not given; rejected for other analyses)\"},\"harmonics\":{\"type\":\"integer\",\"description\":\"Number of retained harmonics (required for analysis hb, 1 to 10; rejected for other analyses)\"},\"stopTime\":{\"type\":\"number\",\"description\":\"Transient stop time in seconds (analysis tran)\"},\"startFrequency\":{\"type\":\"number\",\"description\":\"First frequency in Hz (analysis ac or noise)\"},\"stopFrequency\":{\"type\":\"number\",\"description\":\"Last frequency in Hz (analysis ac or noise)\"},\"points\":{\"type\":\"integer\",\"description\":\"Number of log-spaced frequencies (analysis ac or noise)\"},\"outputNode\":{\"type\":\"string\",\"description\":\"Noise output node (analysis noise; default the first non-ground node)\"},\"inputSource\":{\"type\":\"string\",\"description\":\"Noise input source (analysis noise; default the first independent source)\"},\"accuracy\":{\"type\":\"string\",\"enum\":[\"liberal\",\"moderate\",\"conservative\"],\"default\":\"moderate\",\"description\":\"Newton convergence tolerances and iteration cap\"},\"solver\":{\"type\":\"string\",\"enum\":[\"dense\",\"sparse\"],\"default\":\"dense\",\"description\":\"Real linear solver for the Newton loop (sparse is BiCGStab/ILU(0) with dense fallback; ac/noise stay on the dense complex LU)\"},\"adaptive\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Adaptive LTE step control for transient analysis (analysis tran only; tolerances derived from accuracy)\"},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Simulation temperature in degrees Celsius, converted to kelvin (+273.15) for the spice temperature hook; finite and above -273.15 required; absent = engine nominal behaviour (legacy run identity)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the result set under <activeProject>/.icstudio/results and return persistedRun\"}},\"required\":[\"analysis\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"drc.run\",\"title\":\"Run design-rule checks\",\
\"description\":\"Compile a text rule deck (or, with rulesFromAttached:true, a generated partial base deck from the layout effective stored technology: per-layout sidecar first, else the per-cell registry assignment for a cell the layout is linked from, else the per-library registry assignment for a library the layout is linked from, else the workspace-attached stored technology) and check a stored layout, returning a bounded violation summary; persist stores the full report under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"rules\":{\"type\":\"string\",\"description\":\"ICSTUDIO_DRC tab-separated deck text (exactly one of rules or rulesFromAttached:true)\"},\"rulesFromAttached\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Generate a partial base DRC deck from the layout's effective stored technology (per-layout sidecar, else per-cell registry assignment, else per-library registry assignment, else workspace-attached stored technology; exactly one of rules or rulesFromAttached:true; false counts as absent)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full report under <activeProject>/.icstudio/drc and return persistedRun\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"lvs.run\",\"title\":\"Run layout versus schematic\",\
\"description\":\"Extract devices and nets from a stored layout with a text extraction deck, compare them with a stored schematic's flattened netlist, and return a bounded match summary; persist stores the full report under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"rules\":{\"type\":\"string\",\"description\":\"ICSTUDIO_LVS tab-separated deck text\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full report under <activeProject>/.icstudio/lvs and return persistedRun\"}},\"required\":[\"layout\",\"schematic\",\"rules\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"pex.run\",\"title\":\"Extract layout parasitics\",\
\"description\":\"Extract resistance, ground capacitance, and coupling from a stored layout with a text PEX deck, optionally back-annotating a stored schematic netlist, and return a bounded summary; persist stores the full report and annotated SPICE text under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"rules\":{\"type\":\"string\",\"description\":\"ICSTUDIO_PEX tab-separated deck text\"},\"schematic\":{\"type\":\"string\",\"description\":\"Optional stored schematic to back-annotate\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full report and annotated netlist under <activeProject>/.icstudio/pex and return persistedRun\"}},\"required\":[\"layout\",\"rules\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"layout.create\",\"title\":\"Create stored layout\",\
\"description\":\"Create a new empty stored layout with one top cell and persist it at revision 1; top defaults to the layout name and dbu defaults to 1e-9.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"New layout name\"},\"top\":{\"type\":\"string\",\"description\":\"Top cell name (default: the layout name)\"},\"dbu\":{\"type\":\"number\",\"default\":1e-9,\"description\":\"Database unit in meters\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"layout.inspect\",\"title\":\"Inspect stored layout\",\
\"description\":\"Return the bounded revision, top cell, per-cell shape and instance counts, and layers of a stored layout.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored layout name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"layout.patch\",\"title\":\"Patch stored layout\",\
\"description\":\"Apply rectangle add, shape remove, and shape move operations all-or-nothing through the revision-checked layout store; dry runs preview the next revision without writing.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\"},\"expectedRevision\":{\"type\":\"integer\"},\"dryRun\":{\"type\":\"boolean\"},\"operations\":{\"type\":\"array\",\"items\":{\"type\":\"object\"}}},\"required\":[\"name\",\"expectedRevision\",\"operations\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"agent.recipe\",\"title\":\"Run a guarded agent recipe\",\
\"description\":\"Execute a fixed, guarded multi-step workflow over the active project with per-step provenance. The inverter recipe inspects a stored inverter, proves a dry-run patch writes nothing, commits it exactly once with the inspected revision as the guard, simulates an operating point, and optionally runs DRC on a stored layout.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"recipe\":{\"type\":\"string\",\"enum\":[\"inverter_characterize\"],\"description\":\"Recipe name\"},\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"layout\":{\"type\":\"string\",\"description\":\"Optional stored layout to check with DRC\"}},\"required\":[\"recipe\",\"schematic\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"rf.sparams\",\"title\":\"Extract 2-port S-parameters\",\
\"description\":\"Solve a stored schematic at its operating point and return bounded two-port S-parameters (magnitudes at up to 16 sampled frequencies) with reciprocity and unitarity worst-case metrics.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"port1\":{\"type\":\"array\",\"items\":{\"type\":\"string\"},\"minItems\":2,\"maxItems\":2,\"description\":\"[node, reference] nets of port 1\"},\"port2\":{\"type\":\"array\",\"items\":{\"type\":\"string\"},\"minItems\":2,\"maxItems\":2,\"description\":\"[node, reference] nets of port 2\"},\"z0\":{\"type\":\"number\",\"default\":50,\"description\":\"Reference impedance in ohms\"},\"start\":{\"type\":\"number\",\"default\":1000000,\"description\":\"First frequency in Hz\"},\"stop\":{\"type\":\"number\",\"default\":1000000000,\"description\":\"Last frequency in Hz\"},\"points\":{\"type\":\"integer\",\"default\":11,\"description\":\"Number of log-spaced frequencies (1 to 512)\"}},\"required\":[\"schematic\",\"port1\",\"port2\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"fastspice.report\",\"title\":\"Report FastSPICE partitioning\",\
\"description\":\"Partition a stored schematic, group repeated instances, run a partitioned operating point, and return a bounded FastSPICE accuracy report (counts, convergence, and at most 16 block summaries).\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"accuracy\":{\"type\":\"string\",\"enum\":[\"liberal\",\"moderate\",\"conservative\"],\"default\":\"moderate\",\"description\":\"Newton convergence tolerances and iteration cap\"}},\"required\":[\"schematic\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"digital.simulate\",\"title\":\"Simulate a digital gate netlist\",\
\"description\":\"Parse an inline four-state gate netlist, run the event-driven simulator (inertial delay, DFF), and return a bounded transition summary: at most 16 nets with at most 32 transitions each, plus truncation flags.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"circuit\":{\"type\":\"string\",\"description\":\"Inline gate netlist text: circuit/input/output/gate/dff lines\"},\"inputs\":{\"type\":\"object\",\"description\":\"Per-input waveform: a logic string or an array of [time, logic] pairs\"},\"stopTime\":{\"type\":\"number\",\"description\":\"Last simulated time in seconds (default: the last input event)\"},\"maxEvents\":{\"type\":\"integer\",\"default\":100000,\"description\":\"Event cap (1 to 1000000)\"}},\"required\":[\"circuit\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"em.extract\",\"title\":\"Extract EM capacitance\",\
\"description\":\"Extract a bounded capacitance matrix from a stored layout with either the 2.5D electrostatic finite-difference solver or the planar method of moments, and return at most 16 conductors, a 16x16 matrix with six significant digits, the smallest eigenvalue, and a passivity flag.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"mode\":{\"type\":\"string\",\"enum\":[\"electrostatic\",\"mom\"],\"description\":\"Extraction engine\"},\"refinement\":{\"type\":\"integer\",\"default\":1,\"description\":\"Mesh density factor: 1 to 8 (electrostatic) or 1 to 4 (mom)\"}},\"required\":[\"layout\",\"mode\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"branch.create\",\"title\":\"Create project branch\",\
\"description\":\"Copy the active project's authoritative snapshot into an independent branch for bounded multi-agent exploration.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Branch name: 1-128 safe ASCII characters\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"branch.list\",\"title\":\"List project branches\",\
\"description\":\"Return the sorted branch names with their snapshot revisions, bounded to 64 entries.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"branch.compare\",\"title\":\"Compare project branches\",\
\"description\":\"Return the semantic project diff (added and removed libraries, cells, and views) from branch a to branch b.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"a\":{\"type\":\"string\",\"description\":\"Base branch\"},\"b\":{\"type\":\"string\",\"description\":\"Compared branch\"}},\"required\":[\"a\",\"b\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"review.package\",\"title\":\"Create review package\",\
\"description\":\"Write a deterministic review package (manifest, project diff, branch summaries, FNV-1a-64 content hash) under the active project and return the canonical manifest.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"string\",\"description\":\"Review id: 1-128 safe ASCII characters\"},\"a\":{\"type\":\"string\",\"description\":\"Base branch\"},\"b\":{\"type\":\"string\",\"description\":\"Compared branch\"},\"notes\":{\"type\":\"string\",\"description\":\"Optional reviewer notes (at most 4096 bytes)\"}},\"required\":[\"id\",\"a\",\"b\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"job.status\",\"title\":\"Read job status\",\
\"description\":\"Read one job's bounded status record from the active project's job registry.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"string\",\"description\":\"Job id\"}},\"required\":[\"id\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"job.cancel\",\"title\":\"Cancel job\",\
\"description\":\"Mark a job cancelled unless it is already done; returns the resulting state and whether it was cancelled.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"id\":{\"type\":\"string\",\"description\":\"Job id\"}},\"required\":[\"id\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"thermal.solve\",\"title\":\"Solve layout thermal conduction\",\
\"description\":\"Map a stored layout's flattened shapes to planar heat sources (power density times area) on a layered stack, solve steady or transient heat conduction with the finite-volume thermal solver, and return a bounded summary (max temperature and rise, node count, residual, at most 16 sampled time points and 16 sampled source regions); persist stores the full result under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"powerDensityWPerUm2\":{\"type\":\"number\",\"default\":1e-6,\"description\":\"Heat power per square micrometre of each flattened shape (default 1 W/mm2)\"},\"stack\":{\"type\":\"object\",\"properties\":{\"layers\":{\"type\":\"array\",\"items\":{\"type\":\"object\",\"properties\":{\"thicknessUm\":{\"type\":\"number\"},\"conductivity\":{\"type\":\"number\"}},\"required\":[\"thicknessUm\",\"conductivity\"],\"additionalProperties\":false},\"description\":\"Bottom-to-top layers; heat capacity is the silicon default\"},\"ambient\":{\"type\":\"number\",\"default\":300.15,\"description\":\"Ambient temperature in kelvin\"},\"convection\":{\"type\":\"number\",\"default\":10,\"description\":\"Top-plane heat-transfer coefficient in W/(m2 K)\"}},\"additionalProperties\":false,\"description\":\"Vertical stack; defaults to one 500 um silicon layer\"},\"transient\":{\"type\":\"object\",\"properties\":{\"timeStep\":{\"type\":\"number\"},\"stopTime\":{\"type\":\"number\"}},\"required\":[\"timeStep\",\"stopTime\"],\"additionalProperties\":false,\"description\":\"Backward-Euler transient in seconds; omitted means steady\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full result under <activeProject>/.icstudio/thermal and return persistedRun\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"emir.solve\",\"title\":\"Solve layout EM/IR\",\
\"description\":\"Extract the resistive network of a stored layout, solve static IR drop for one net with an ideal supply pad and a load current, and return a bounded summary (max IR drop, worst electromigration ratio, at most 32 violated branches and 64 sampled nodes, dissipated power, residual); persist stores the full result under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"supplyNet\":{\"type\":\"string\",\"description\":\"Extracted net to solve (default: the first net)\"},\"supplyVoltage\":{\"type\":\"number\",\"default\":1.8,\"description\":\"Supply pad voltage in volts\"},\"loadCurrentA\":{\"type\":\"number\",\"default\":0.001,\"description\":\"Load current drawn at the net's last node, in amperes\"},\"currentDensityLimitAPerUm2\":{\"type\":\"number\",\"default\":0.01,\"description\":\"Electromigration current-density limit in A per square micrometre\"},\"temperatureK\":{\"type\":\"number\",\"default\":300.15,\"description\":\"Operating temperature in kelvin\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full result under <activeProject>/.icstudio/emir and return persistedRun\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"reliability.solve\",\"title\":\"Solve layout reliability\",\"description\":\"Drive HCI and BTI aging from the layout EM/IR branch currents and thermal temperature (or a supplied temperature or mission profile), and return a bounded summary: at most 16 sampled devices, the worst threshold shift and lifetime over all devices, HCI and BTI damage fractions, and the maximum temperature; persist stores the full result under the active project.\",\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"temperatureK\":{\"type\":\"number\",\"description\":\"Uniform temperature in kelvin (default: the steady thermal solve)\"},\"supplyVoltage\":{\"type\":\"number\",\"default\":1.8,\"description\":\"Gate and supply voltage in volts\"},\"stressTimeS\":{\"type\":\"number\",\"default\":3600,\"description\":\"Stress time in seconds\"},\"vthLimitMv\":{\"type\":\"number\",\"default\":50,\"description\":\"Threshold-voltage shift limit in millivolts\"},\"profile\":{\"type\":\"array\",\"items\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"minItems\":4,\"maxItems\":4},\"description\":\"Mission profile segments [timeS, temperatureK, vgs, vds] with strictly increasing cumulative end times\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full result under <activeProject>/.icstudio/reliability and return persistedRun\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"photonics.solve\",\"title\":\"Solve photonic models\",\
\"description\":\"Solve a slab waveguide eigenmode, a microring, or a Mach-Zehnder compact model and return a bounded summary: at most 16 slab modes, 16 resonances, and 32 transmission samples with six significant digits; persist stores the full JSON under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"model\":{\"type\":\"string\",\"enum\":[\"slab\",\"ring\",\"mzi\"],\"description\":\"Photonic model class\"},\"parameters\":{\"type\":\"object\",\"description\":\"slab: nCore, nClad, optional nCladLower/nCladUpper, thicknessUm, wavelengthUm, polarization (te|tm); ring: radiusUm, groupIndex, optional lossDbPerCm, couplingKappa, centerWavelengthUm, spanNm; mzi: deltaLUm, groupIndex, optional centerWavelengthUm, spanNm\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full JSON under <activeProject>/.icstudio/photonics and return persistedRun\"}},\"required\":[\"model\",\"parameters\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"pex.field\",\"title\":\"Extract 3D field capacitance\",\
\"description\":\"Build a 3D tensor mesh over a stored layout's flattened shapes with a dielectric stack derived from the layer heights (uniform vacuum default), solve the finite-difference electrostatic field, reduce it passivity-aware, and return a bounded summary: at most 16 conductors, a 16x16 capacitance matrix with six significant digits, at most 8 dominant eigenvalues, passivity, and the worst PCG iterations/residual; persist stores the full JSON under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"refinement\":{\"type\":\"integer\",\"default\":1,\"description\":\"Mesh density factor: 1 to 4\"},\"maxOrder\":{\"type\":\"integer\",\"default\":8,\"description\":\"Retained modal order: 1 to 16\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full JSON under <activeProject>/.icstudio/fieldpex and return persistedRun\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"em3d.solve\",\"title\":\"Solve 3D FDTD EM\",\
\"description\":\"Run a bounded 3D Yee-grid FDTD reference simulation on a uniform vacuum box with PEC walls: a soft Gaussian-pulse point source on one E component, point probes recording E/H series, DFT wave impedance at requested frequencies, and resonance peak detection from the probe spectrum. The MCP surface is capped at 32768 cells, 4096 steps, 16 probes, and 16 frequencies; persist stores the full-precision JSON under the active project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"grid\":{\"type\":\"array\",\"items\":{\"type\":\"integer\"},\"minItems\":3,\"maxItems\":3,\"description\":\"Yee cells [nx,ny,nz], each at least 2, product at most 32768\"},\"cellsPerWavelength\":{\"type\":\"integer\",\"default\":20,\"description\":\"Cells per wavelength at the highest requested frequency (4 to 64); sets the cell size\"},\"steps\":{\"type\":\"integer\",\"description\":\"Time steps, 1 to 4096 (default 8 x the longest side, at least 256)\"},\"courant\":{\"type\":\"number\",\"default\":0.5,\"description\":\"Courant factor as a fraction of the 3D CFL limit, in (0, 1]\"},\"source\":{\"type\":\"object\",\"properties\":{\"component\":{\"type\":\"string\",\"enum\":[\"ex\",\"ey\",\"ez\"],\"description\":\"Driven electric component (default ey)\"},\"position\":{\"type\":\"array\",\"items\":{\"type\":\"integer\"},\"minItems\":3,\"maxItems\":3,\"description\":\"Source cell (default the grid centre)\"},\"frequencyHz\":{\"type\":\"number\",\"description\":\"Gaussian centre frequency (default the reference frequency)\"},\"amplitude\":{\"type\":\"number\",\"default\":1,\"description\":\"Peak amplitude in V/m\"}},\"additionalProperties\":false},\"probes\":{\"type\":\"array\",\"items\":{\"type\":\"array\",\"items\":{\"type\":\"integer\"},\"minItems\":3,\"maxItems\":3},\"description\":\"Probe cells, at most 16 (default the grid centre)\"},\"frequencies\":{\"type\":\"array\",\"items\":{\"type\":\"number\"},\"description\":\"DFT frequencies in Hz, at most 16 (default the source frequency)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the full JSON under <activeProject>/.icstudio/em3d and return persistedRun\"}},\"required\":[\"grid\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"tapeout.package\",\"title\":\"Package tapeout evidence\",\
\"description\":\"Collect the stored layout GDSII, the schematic netlist, the latest DRC/LVS/PEX/EM/thermal/reliability reports, and the model versions into a deterministic, atomically staged package under <activeProject>/.icstudio/tapeout/<design> with a SHA-256 manifest and a README checklist; returns the design name and file count.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"design\":{\"type\":\"string\",\"description\":\"Stored layout and schematic name\"}},\"required\":[\"design\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"tapeout.verify\",\"title\":\"Verify tapeout package\",\
\"description\":\"Re-hash every packaged file, reject unlisted files and missing required kinds, require a zero-violation DRC report and a matched LVS report, and require the GDSII to round-trip through the layout reader; returns the bounded gate summary {design, files, allHashesMatch, drcClean, lvsMatched, gdsRoundTrip, ready, reasons}.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"design\":{\"type\":\"string\",\"description\":\"Packaged design name\"}},\"required\":[\"design\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.import_vcd\",\"title\":\"Import VCD waveform\",\
\"description\":\"Read a bounded VCD file relative to the active project (absolute paths and '..' are rejected), parse it with the bounded VCD reader (x/z become NaN), and return the same bounded summary as a result read: at most 16 signals with at most 256 preview points each; persist stores the exact result set under <activeProject>/.icstudio/results/<runId> and returns persistedRun.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"VCD path relative to the active project, e.g. waves/top.vcd ('..' and absolute paths are rejected)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the result set under <activeProject>/.icstudio/results/<runId> and return persistedRun\"}},\"required\":[\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.import_fst\",\"title\":\"Import FST waveform\",\
\"description\":\"Read a bounded FST file relative to the active project (absolute paths and '..' are rejected), parse it with the bounded FST reader (big-endian TLV blocks, zlib hierarchy/geometry, FST_BL_VCDATA/FST_BL_VCDATA_DYN_ALIAS2 value-change blocks; unsupported DYN_ALIAS/LZ4/wrapper/fastlz/lz4-pack and real/string/sparse-array variable types fail the whole read, timescale exponents are not applied so times stay in file units, values map like VCD with x/z and other IEEE-1164 letters as NaN, at most 256 signals and 1000000 changes/samples; not yet validated against real GTKWave files), and return the same bounded summary as a result read: at most 16 signals with at most 256 preview points each; persist stores the exact result set under <activeProject>/.icstudio/results/<runId> and returns persistedRun.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"FST path relative to the active project, e.g. waves/top.fst ('..' and absolute paths are rejected)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Store the result set under <activeProject>/.icstudio/results/<runId> and return persistedRun\"}},\"required\":[\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.export_vcd\",\"title\":\"Export result run as VCD\",\
\"description\":\"Export a persisted result run as a one-bit VCD file at a project-relative .vcd path (absolute paths and '..' are rejected): each sample digitizes to 1 at or above threshold (default: the per-signal midpoint of finite min/max; NaN becomes x) and times are the signal axis values in VCD timescale units, not converted to seconds. Returns {output, signals, samples, bytes, thresholdUsed} with thresholdUsed null when the per-signal default applies.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"runId\":{\"type\":\"string\",\"description\":\"Persisted result run id under <activeProject>/.icstudio/results\"},\"output\":{\"type\":\"string\",\"description\":\"Output .vcd path relative to the active project, e.g. waves/export.vcd ('..' and absolute paths are rejected)\"},\"threshold\":{\"type\":\"number\",\"description\":\"Optional digitization threshold applied to every signal (default: per-signal midpoint of finite min/max)\"}},\"required\":[\"runId\",\"output\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.export_fst\",\"title\":\"Export result run as FST\",\
\"description\":\"Export a persisted result run as a bounded-subset FST file at a project-relative .fst path (absolute paths and '..' are rejected). By default (analog absent or false) it digitizes exactly as waveform.export_vcd (1 at or above threshold, default the per-signal midpoint of finite min/max, NaN becomes x) and re-materializes through VCD before writing FST, so a fractional or otherwise out-of-subset axis is refused with nothing written. With analog:true it writes the stored values directly with write_fst and no threshold digitization (scalar/vector/real per signal; 'threshold' is rejected in combination with analog:true), and a fractional/non-integer axis, more than 256 signals, an empty axis, or differing axes are refused with nothing written. Returns {output, format, signals, samples, bytes, thresholdUsed} with format fst-analog for analog:true and fst otherwise, and thresholdUsed the caller's threshold, or null when the per-signal default applies or for analog export (no threshold used).\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"runId\":{\"type\":\"string\",\"description\":\"Persisted result run id under <activeProject>/.icstudio/results\"},\"output\":{\"type\":\"string\",\"description\":\"Output .fst path relative to the active project, e.g. waves/export.fst ('..' and absolute paths are rejected)\"},\"threshold\":{\"type\":\"number\",\"description\":\"Optional digitization threshold applied to every signal (default: per-signal midpoint of finite min/max; rejected in combination with analog:true)\"},\"analog\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Write stored values directly with write_fst and no threshold digitization (scalar/vector/real per signal); 'threshold' is rejected in combination with analog:true (default false: threshold-digital export as waveform.export_vcd)\"}},\"required\":[\"runId\",\"output\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.export\",\"title\":\"Export result run as CSV or PNG\",\
\"description\":\"Export a persisted result run at a project-relative output path (absolute paths and '..' are rejected) as CSV (header row plus one row per axis point of the first signal, other signals resampled onto it by linear interpolation when their axes differ, NaN as an empty field) or as a PNG waveform raster (1px traces over a light background, width/height in pixels, default 800x600, at most 4096 each). Returns {output, format, signals, samples, bytes} with samples the total stored sample count across signals.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"runId\":{\"type\":\"string\",\"description\":\"Persisted result run id under <activeProject>/.icstudio/results\"},\"output\":{\"type\":\"string\",\"description\":\"Output path relative to the active project, e.g. waves/export.csv or waves/export.png ('..' and absolute paths are rejected)\"},\"format\":{\"type\":\"string\",\"enum\":[\"csv\",\"png\"],\"description\":\"Export format\"},\"width\":{\"type\":\"integer\",\"default\":800,\"description\":\"PNG width in pixels (1 to 4096; png only)\"},\"height\":{\"type\":\"integer\",\"default\":600,\"description\":\"PNG height in pixels (1 to 4096; png only)\"}},\"required\":[\"runId\",\"output\",\"format\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"waveform.stats\",\"title\":\"Compute result run statistics\",\
\"description\":\"Compute per-signal statistics of a persisted result run over each signal's stored values (count, mean, sample standard deviation, min, max, and nearest-rank p05/p50/p95), mirroring the CLI results stats command. Every signal is validated before display: a non-finite sample or a non-finite computed statistic fails the whole call naming the signal (and the first sample index or statistic), with nothing partially returned. Returns {runId, signals:[{name, count, mean, stddev, min, max, p05, p50, p95}]} capped at 16 signals.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"runId\":{\"type\":\"string\",\"description\":\"Persisted result run id under <activeProject>/.icstudio/results\"}},\"required\":[\"runId\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"layout.export\",\"title\":\"Export stored layout as OASIS, GDS or DEF\",\
\"description\":\"Export a stored layout to a project-relative file (absolute paths and '..' are rejected) as OASIS, GDSII or DEF, creating parent directories and truncating/replacing any existing file. Returns {name, format, path, bytes, top, revision} with bytes the written file size.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"format\":{\"type\":\"string\",\"enum\":[\"oasis\",\"gds\",\"def\"],\"description\":\"Export format\"},\"path\":{\"type\":\"string\",\"description\":\"Output path relative to the active project, e.g. layouts/chip.oasis ('..' and absolute paths are rejected)\"}},\"required\":[\"name\",\"format\",\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"layout.import\",\"title\":\"Import layout from OASIS, GDS or DEF\",\
\"description\":\"Read a project-relative OASIS, GDSII or DEF file (absolute paths and '..' are rejected; for format def the LEF library resolves explicit lef first, then the workspace-attached stored technology (.icstudio/workspace.json attachedTechnology) when no lef is given, and with neither it is an error; lef is rejected for oasis|gds and those formats never consult the attachment; a DEF import that uses the workspace-attached fallback records that technology in the new layout's per-layout sidecar, while an explicit lef import never sets it), rename the parsed layout to name (the top cell is unchanged; for DEF the top stays the DEF design name), validate it, and store it at revision 1, refusing to clobber an existing layout of the same name. Returns the same bounded summary as layout.inspect.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"New layout name\"},\"format\":{\"type\":\"string\",\"enum\":[\"oasis\",\"gds\",\"def\"],\"description\":\"Import format\"},\"path\":{\"type\":\"string\",\"description\":\"Input path relative to the active project, e.g. layouts/chip.oasis ('..' and absolute paths are rejected)\"},\"lef\":{\"type\":\"string\",\"description\":\"LEF library path relative to the active project; for format def it wins over the workspace-attached stored technology, which is used when lef is omitted and one is attached (an error when neither is present), and it is rejected for oasis|gds ('..' and absolute paths are rejected)\"}},\"required\":[\"name\",\"format\",\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"layout.route\",\"title\":\"Route layout nets\",\
 \"description\":\"Route one named net (net) or every associated candidate net (all:true; exactly one of net and all is required) of a stored schematic against a stored layout with the project maze router, appending the segments to the layout's top cell as exactly one revision. Associations are by hierarchy labels (instance names on a shape's path plus its defining cell name) snapped to the grid; the routing stack starts from the first terminal shape's layer unless the optional layer argument (LAYER or LAYER/DATATYPE with non-negative integers) selects stack[0] under the GUI active-first rules, or, with no layer argument, the workspace session lswActiveLayer pair does when present: a bare layer number resolves to the smallest datatype present for that layer, an explicit pair must be present in the layout, and an absent selected layer or pair is a named execution error committing nothing. When an effective technology is present for the layout (its per-layout sidecar attached with layout.attachTechnology first, else the per-cell registry assignment for a cell the layout is linked from, else the per-library registry assignment for a library the layout is linked from, else the workspace-session attachment), its LEF preferred directions, CUT via sizes, and per-layer widths and clearances refine the routing stack (when no LEF is stored under the effective name, a canonical <effective-name>.ictech sibling in the technology store instead refines preferred directions and per-layer widths/clearances with via sizes left synthesized, since the canonical technology carries no CUT geometry; a stored LEF always wins and the sibling is not read), a corrupt sidecar, an ambiguous library link, a corrupt canonical sibling, or a deleted effective technology (neither file stored) is a named error with no fallback, and with no effective technology routing is exactly as before. Options width (default 20), clearance (default 20) and grid (default 50) are positive integers in database units and viaCost (default 50) and ripup (default 0) are non-negative integers. Returns {layout, schematic, mode, net?, routed, failed, skipped, revision, shapesAdded} with failed capped at 64 entries; zero successes commit nothing.\",\
 \"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"net\":{\"type\":\"string\",\"description\":\"Single net to route (exactly one of net and all)\"},\"all\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Route every associated candidate net (exactly one of net and all)\"},\"width\":{\"type\":\"integer\",\"default\":20,\"description\":\"Routing wire width in database units (positive integer; default 20)\"},\"clearance\":{\"type\":\"integer\",\"default\":20,\"description\":\"Edge-to-edge routing clearance in database units (positive integer; default 20)\"},\"viaCost\":{\"type\":\"integer\",\"default\":50,\"description\":\"A* cost of one via transition in grid steps (non-negative integer; default 50)\"},\"ripup\":{\"type\":\"integer\",\"default\":0,\"description\":\"Maximum rip-up iterations (non-negative integer; default 0)\"},\"grid\":{\"type\":\"integer\",\"default\":50,\"description\":\"Routing lattice pitch in database units (positive integer; default 50)\"},\"layer\":{\"type\":\"string\",\"description\":\"Optional routing stack[0] selection as LAYER or LAYER/DATATYPE with non-negative integers, e.g. 1 or 1/0 (a bare layer number resolves to the smallest datatype present for that layer; an explicit pair must be present in the layout; default: the first terminal shape's layer)\"}},\"required\":[\"layout\",\"schematic\"],\"additionalProperties\":false},\
 \"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"layout.attachTechnology\",\"title\":\"Attach technology to layout\",\
\"description\":\"Record the stored technology name as the per-layout technology of the stored layout (write its .tech sidecar) and return {layout,technology}. Effective-technology precedence for layout.route and drc.run with rulesFromAttached:true is this per-layout sidecar first, then the per-cell registry assignment for a cell the layout is linked from, then the per-library registry assignment for a library the layout is linked from, then the workspace-attached stored technology (technology.attach), then none; a corrupt sidecar, an ambiguous cell or library link, or a sidecar naming a deleted technology is a named error with no fallback. A DEF layout.import with no explicit lef that uses the workspace-attached fallback records this sidecar automatically (an explicit lef import never sets it). The layout and the technology are validated before anything is written (an unknown layout or unknown technology is a named error and leaves any sidecar untouched), and no layout revision is bumped.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"},\"name\":{\"type\":\"string\",\"description\":\"Stored technology name to attach to the layout\"}},\"required\":[\"layout\",\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"layout.detachTechnology\",\"title\":\"Detach technology from layout\",\
\"description\":\"Clear the per-layout technology sidecar of the stored layout and return {layout,technology:null}, so the layout falls back to the per-cell registry assignment, then the per-library registry assignment, then the workspace-attached stored technology (then none) in the effective-technology precedence for layout.route and drc.run with rulesFromAttached:true (per-layout sidecar first). Idempotent: a layout with no sidecar succeeds unchanged, but an unknown layout is a named error. No layout revision is bumped.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"layout\":{\"type\":\"string\",\"description\":\"Stored layout name\"}},\"required\":[\"layout\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"schematic.import\",\"title\":\"Import schematics from CDL or Spectre netlist\",\
\"description\":\"Read a project-relative CDL or Spectre netlist file (absolute paths and '..' are rejected), convert every circuit to a stored schematic and save each at revision 1, refusing to write anything if any destination name already exists. Returns a schematics list of name and revision entries, bounded to 64 entries.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"Input path relative to the active project, e.g. netlists/chip.cdl ('..' and absolute paths are rejected)\"},\"format\":{\"type\":\"string\",\"enum\":[\"cdl\",\"spectre\"],\"description\":\"Import format\"}},\"required\":[\"path\",\"format\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"schematic.export\",\"title\":\"Export stored schematic as CDL or Spectre netlist\",\
\"description\":\"Export a stored schematic, flattened (subcircuit boundaries lost, schematic parameters substituted into the generated devices, no graphical data carried), to a project-relative CDL or Spectre file, creating parent directories and truncating/replacing any existing file. Returns {name, format, path, bytes, top, devices} with bytes the written text length, top the flattened top circuit name, and devices the total flattened instance count.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"format\":{\"type\":\"string\",\"enum\":[\"cdl\",\"spectre\"],\"description\":\"Export format\"},\"path\":{\"type\":\"string\",\"description\":\"Output path relative to the active project, e.g. netlists/top.cdl ('..' and absolute paths are rejected)\"}},\"required\":[\"name\",\"format\",\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"symbol.generate\",\"title\":\"Generate symbol from stored schematic\",\
\"description\":\"Generate a symbol for a stored schematic from its ports (one pin per port, in declaration order, each pin's direction the port's effective direction) and store it as a symbol artifact under the active project (.icstudio/symbols/<schematic>.icsym), mirroring the CLI symbol generate semantics. Artifact only: no view link is created or changed and the stored schematic is unchanged. Create-only by default: when a symbol of the same name already exists and overwrite is false or absent, the call is refused with a named already-exists error and nothing is written. With overwrite:true, expectedRevision when given must equal the stored symbol's current revision (a stale value is a revision-conflict error and nothing is written); when expectedRevision is omitted with overwrite:true the current revision is read and used (a concurrent writer between that read and the save surfaces as the same revision-conflict error from the store). For a new symbol expectedRevision must be absent or 0 (any other value conflicts against the absent revision 0). Returns {name, revision, pins:[{name,direction}]} with direction the lowercase PinDirection text (input, output, bidirectional, passive, or power) and revision the newly stored revision (1 for a new symbol).\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"overwrite\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Replace an existing symbol of the same name at the expected revision (default false: refuse an existing symbol)\"},\"expectedRevision\":{\"type\":\"integer\",\"minimum\":0,\"description\":\"Expected current revision of the stored symbol; absent with overwrite:true reads the current revision, absent or 0 creates a new symbol at revision 1\"}},\"required\":[\"schematic\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"lef.inspect\",\"title\":\"Inspect LEF library\",\
\"description\":\"Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and return the same bounded summary as the CLI lef inspect: version, busbitchars, dividerchar, dbuPerMicron, layerCount and at most 64 layers, viaCount and at most 64 vias, and macroCount and at most 64 macros, with exact counts.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"LEF library path relative to the active project, e.g. tech/design.lef ('..' and absolute paths are rejected)\"}},\"required\":[\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"lef.emit\",\"title\":\"Emit LEF library\",\
\"description\":\"Read and parse a project-relative LEF library file (absolute paths and '..' are rejected), serialize it with the LEF writer before writing anything, and write it to a project-relative output path (absolute paths and '..' are rejected), creating parent directories and truncating/replacing any existing file. Returns {output, bytes, layers, vias, macros} with bytes the written text length and the exact layer, via, and macro counts.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"Input LEF library path relative to the active project, e.g. tech/design.lef ('..' and absolute paths are rejected)\"},\"output\":{\"type\":\"string\",\"description\":\"Output LEF path relative to the active project, e.g. tech/emitted.lef ('..' and absolute paths are rejected)\"}},\"required\":[\"path\",\"output\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"lef.technology\",\"title\":\"Convert LEF library to technology\",\
\"description\":\"Read and parse a project-relative LEF library file (absolute paths and '..' are rejected), convert it in memory to the local lefdef Technology view (not icstudio_pdk::Technology), and return the same bounded summary as the CLI lef technology: name (default 'lef'), dbuPerMicron, layerCount and at most 64 layers with name, purpose, gdsLayer, gdsDatatype and type, with exact counts. Read-only conversion: nothing is stored or attached to the project.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"path\":{\"type\":\"string\",\"description\":\"LEF library path relative to the active project, e.g. tech/design.lef ('..' and absolute paths are rejected)\"},\"name\":{\"type\":\"string\",\"default\":\"lef\",\"description\":\"Technology name (default 'lef'; an empty string is rejected)\"}},\"required\":[\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"technology.list\",\"title\":\"List stored technologies\",\
\"description\":\"Return the sorted names of the technologies stored under the active project (.icstudio/technology/<name>.lef) as {technologies:[{name}...]}. Storage only: nothing is attached to a library or cell.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"technology.show\",\"title\":\"Show stored technology\",\
\"description\":\"Open the stored technology name under the active project and return the same bounded summary as lef.inspect (version, busbitchars, dividerchar, dbuPerMicron, layerCount and at most 64 layers, viaCount and at most 64 vias, and macroCount and at most 64 macros, with exact counts); an unknown name is a named error. Storage only: nothing is attached to a library or cell.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored technology name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"technology.import\",\"title\":\"Import LEF as stored technology\",\
\"description\":\"Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and store it as a new technology name under the active project (.icstudio/technology/<name>.lef), create-only: an existing technology of the same name is refused and nothing is written. The stored bytes are the canonical LEF re-emission, not the original file text. Storage only: nothing is attached to a library or cell; the technology is stored at revision 1. Returns {name, layers, vias, macros, dbuPerMicron} with the exact counts of the stored library.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"New stored technology name\"},\"path\":{\"type\":\"string\",\"description\":\"Input LEF library path relative to the active project, e.g. tech/design.lef ('..' and absolute paths are rejected)\"}},\"required\":[\"name\",\"path\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"technology.export\",\"title\":\"Export stored technology as LEF\",\
\"description\":\"Open the stored technology name under the active project, serialize it with the LEF writer before writing anything, and write it to a project-relative output path (absolute paths and '..' are rejected), creating parent directories and truncating/replacing any existing file. Returns {name, output, bytes, layers, vias, macros} with bytes the written text length and the exact layer, via, and macro counts. Storage only: the stored technology is not modified or attached to a library or cell.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored technology name\"},\"output\":{\"type\":\"string\",\"description\":\"Output LEF path relative to the active project, e.g. tech/exported.lef ('..' and absolute paths are rejected)\"}},\"required\":[\"name\",\"output\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"technology.update\",\"title\":\"Update stored technology\",\"description\":\"Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and replace the stored technology name under the active project (.icstudio/technology/<name>.lef) only when its current revision equals expectedRevision, bumping the revision by one; a stale or zero expectedRevision is a revision-conflict error and nothing is written, and an unknown name is a named error. The stored bytes are the canonical LEF re-emission, not the original file text. Storage only: nothing is attached to a library or cell. Returns {name, revision, layers, vias, macros, dbuPerMicron} with the new revision and the exact counts of the stored library.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored technology name\"},\"path\":{\"type\":\"string\",\"description\":\"Input LEF library path relative to the active project, e.g. tech/design.lef ('..' and absolute paths are rejected)\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current revision of the stored technology (non-negative integer; 0 always conflicts)\"}},\"required\":[\"name\",\"path\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"technology.attached\",\"title\":\"Show attached technology\",\
\"description\":\"Return the stored-technology name recorded as attached for the active project workspace session (.icstudio/workspace.json attachedTechnology) as {attached,exists}: attached is that name, or null when nothing is attached (a missing workspace file, or an absent, null, or blank attachedTechnology), and exists is whether the technology store lists that name (false when nothing is attached or the named technology is no longer stored). This is a project/workspace-session attachment record only: it is NOT a per-library or per-cell attachment, it never enters the authoritative project model, and no engine or library consumes it.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"technology.attach\",\"title\":\"Attach stored technology\",\
\"description\":\"Record the stored technology name as attached in the active project workspace session (.icstudio/workspace.json attachedTechnology), preserving every other session key and creating a minimal GUI-shaped session file when none exists yet; an unknown name is a named error and the workspace file is untouched. This is a project/workspace-session attachment record only: it is NOT a per-library or per-cell attachment and it never enters the authoritative project model. Its one consumer is layout.import DEF import with no explicit lef (an explicit lef wins; oasis|gds import never consults it, and with neither lef nor attachment the DEF import is an error). Returns {attached,exists} with attached the name and exists true.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored technology name to attach\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"technology.detach\",\"title\":\"Detach attached technology\",\
\"description\":\"Clear the attached technology in the active project workspace session (.icstudio/workspace.json attachedTechnology), writing the GUI detached representation (the key present with an explicit null) and preserving every other session key. Idempotent: when nothing is attached it succeeds and leaves the workspace file unchanged (no file is created). This is a project/workspace-session attachment record only: it is NOT a per-library or per-cell attachment and it never enters the authoritative project model. Its one consumer is layout.import DEF import with no explicit lef (an explicit lef wins and is unaffected; oasis|gds import never consults it, and with neither lef nor attachment the DEF import is an error). Returns {attached:null,exists:false}.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"technology.canonicalize\",\"title\":\"Canonicalize stored technology\",\
\"description\":\"Open the stored technology name under the active project (.icstudio/technology/<name>.lef), convert it through the LEF technology view and the canonical icstudio_pdk Technology bridge, serialize it with the PDK codec, and write the sibling <name>.ictech in the same technology-store directory (the path layout.route derives for its canonical rung). An existing sibling, valid or corrupt, is refused by name unless force:true, in which case it is overwritten; an unknown name is a named error. Routing interplay: this only makes the canonical rung available -- a stored .lef still wins whenever present, the .lef is never deleted or moved, and the sibling is consulted by layout.route only when no .lef is stored under the effective name (e.g. after the .lef is later removed or renamed); pitch is preserved in the .ictech text but still ignored by the route loader. Returns {name, path, layers, forced} with path the sibling's full path, layers the canonical layer count (MASTERSLICE layers excluded), and forced echoing the force argument.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Stored technology name to canonicalize\"},\"force\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Overwrite an existing <name>.ictech sibling (default false: refuse an existing sibling by name and write nothing)\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"pdk.importSymbols\",\"title\":\"Import PDK device symbols\",\
 \"description\":\"Import generated device symbols for every device in a PDK pack into the active project's symbol store (.icstudio/symbols/<device>.icsym) through the same core import the CLI uses, returning {imported:[...],skipped:[...]} with imported the newly imported device names and skipped the input device names not newly imported (identical existing symbols are skipped unchanged; a conflicting existing symbol or a generation failure aborts with a named error and nothing written). Give pdkRegistry (a PDK pack registry directory path relative to the active project; absolute paths and '..' are rejected) together with pack (the registered pack name, discovered and opened through the pack registry); giving only one of them is an invalid parameter. With neither given, the built-in sky130_style scaffold pack is the fallback: it is unqualified demo data (qualified=false, not a foundry PDK), so the fallback imports demo symbols only. Artifact only: the symbols are stored in the project symbol store and nothing is attached to a library or cell.\",\
 \"inputSchema\":{\"type\":\"object\",\"properties\":{\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory path relative to the active project, e.g. pdk/registry ('..' and absolute paths are rejected); must be given together with pack\"},\"pack\":{\"type\":\"string\",\"description\":\"Registered PDK pack name whose devices' symbols are imported; must be given together with pdkRegistry\"}},\"additionalProperties\":false},\
 \"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
 {\"name\":\"experiment.corners\",\"title\":\"Sweep experiment corners\",\
\"description\":\"Sweep one declared schematic parameter of a stored schematic over 1 to 64 literal string values: for each value, in input order, an in-memory overridden copy is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured corner is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. The optional temperatureCelsius argument (degrees Celsius, converted to kelvin +273.15) sets every corner's carried temperature and runs each measure at that temperature -- electrically real for models that consume a temperature (BSIM4/Verilog-A); with the default open_demo_level1 package, whose card has no temperature coefficient, a present temperature here changes only the carried corner value, the history descriptor, and persisted run identity, while the optional modelPackage argument can select open_demo_bsim4, for which the temperature is electrically real (absent or explicit open_demo_level1 is byte-identical legacy). The paired optional supplySource/supplyVolts arguments override the named voltage source's DC value (any finite sign, including 0) in every measure and persisted re-run; exactly one present is refused naming the missing partner, and an unknown or waveform source surfaces the spice named error in the corner's error slot with nothing persisted. Absent pair carries the documented defaults (temperature 27 C with no measure temperature, no supply override) and is byte-identical to the legacy shape. The optional devicePackage/pdkRegistry arguments select the structural DevicePackage validating primitive parameters in every measure/persist evaluation (a scaffold name alone, or a pack name with a project-relative pdkRegistry, which requires devicePackage); validation-only, so absent/explicit-default is byte-identical legacy. The paired optional pssPeriod/pssTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner) run every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent is the legacy operating-point measure (byte-identical). The paired optional pssAutoPeriod/pssAutoTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner; mutually exclusive with the driven pssPeriod/pssTimeStep pair, both pairs present refused naming both pairs) run every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage with temperature/supply/package composition unchanged; absent (with the driven pair also absent) is the legacy operating-point measure (byte-identical). The paired optional hbPeriod/hbHarmonics arguments (finite positive period in seconds and integer harmonics 1 to 10; exactly one present is refused naming the missing partner; mutually exclusive with either PSS pair, both pairs present refused naming both pairs) run every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs also absent) is the legacy operating-point measure (byte-identical). The optional dcSource/dcStart/dcStop/dcStep arguments (all four together -- any one present without all four is refused naming the first present and first missing key; mutually exclusive with either PSS pair and with the HB pair, both modes present refused naming both; dcStart/dcStop finite numbers of any sign including negatives, dcStep finite and positive with dcStop >= dcStart and at most 10000 sweep points) run every measure/persist evaluation as a DC sweep of the named source measuring the endpoint (final sweep sample) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs and the HB pair also absent) is the legacy operating-point measure (byte-identical). Returns {schematic,parameter,measure,corners:[{name,value,error}...],summary,failed[,persistedRuns:[runId|null...]]}, with summary over the successful corners only and null when none succeed, persistedRuns only when persist is true (one entry per corner in input order, null where the corner failed; a persistence failure on an otherwise measured corner fails that corner), and a failing corner reported in its own slot without aborting the sweep.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"param\":{\"type\":\"string\",\"description\":\"Declared schematic parameter to sweep\"},\"values\":{\"type\":\"array\",\"items\":{\"type\":\"string\"},\"minItems\":1,\"maxItems\":64,\"description\":\"Literal parameter values to sweep, 1 to 64 non-empty strings, in order\"},\"measure\":{\"type\":\"string\",\"description\":\"Node whose operating-point voltage is measured\"},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Corner temperature in degrees Celsius, converted to kelvin (+273.15) for the measure runs (electrically real for models that consume a temperature, such as BSIM4/Verilog-A; with the default temperature-insensitive open_demo_level1 package a present value changes only the carried corner temperature, the history descriptor, and persisted run identity, while modelPackage open_demo_bsim4 makes it electrically real); finite and above -273.15 required; absent carries 27 C and measures with no temperature (legacy run identity and byte-identical output)\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances in every measure evaluation and persisted re-run; absent or explicit open_demo_level1 is byte-identical legacy (the default), open_demo_bsim4 is electrically real and composes with temperatureCelsius\"},\"supplySource\":{\"type\":\"string\",\"description\":\"Name of the one voltage source whose DC value the supply override replaces in every measure and persisted re-run; must be given together with supplyVolts (exactly one present is refused naming the missing partner); an unknown, non-voltage-source, or waveform source is a named per-corner error surfacing the spice refusal as-is; absent (with supplyVolts) is byte-identical legacy\"},\"supplyVolts\":{\"type\":\"number\",\"description\":\"DC voltage in volts (any finite sign, including 0) overriding the named supplySource source; must be given together with supplySource; absent (with supplySource) is byte-identical legacy\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged); absent keeps the default scaffold\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"pssPeriod\":{\"type\":\"number\",\"description\":\"Driven PSS stimulus period in seconds; must be given together with pssTimeStep (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssTimeStep\":{\"type\":\"number\",\"description\":\"Driven PSS fixed integration step in seconds; must be given together with pssPeriod (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoPeriod\":{\"type\":\"number\",\"description\":\"Autonomous PSS initial period guess in seconds (the period is solved, not given); must be given together with pssAutoTimeStep (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); steps per period = round(pssAutoPeriod/pssAutoTimeStep) from a raw ratio of at least 2 fitting u32; present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoTimeStep\":{\"type\":\"number\",\"description\":\"Autonomous PSS step divisor in seconds (steps per period = round(pssAutoPeriod/pssAutoTimeStep), at least 2); must be given together with pssAutoPeriod (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbPeriod\":{\"type\":\"number\",\"description\":\"HB stimulus period in seconds; must be given together with hbHarmonics (finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbHarmonics\":{\"type\":\"integer\",\"description\":\"HB retained harmonic count, an integer 1 to 10; must be given together with hbPeriod (exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcSource\":{\"type\":\"string\",\"description\":\"Name of the independent source the DC sweep varies in every measure and persisted re-run (a schematic instance name, resolved to its flattened element); must be given together with dcStart, dcStop and dcStep (all four together required; any one present without all four is refused naming the first present and first missing key); mutually exclusive with pssPeriod/pssTimeStep, pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics (any such pair present with any DC key is refused naming both); present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStart\":{\"type\":\"number\",\"description\":\"First swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStop and dcStep (all four together required); dcStop must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStop\":{\"type\":\"number\",\"description\":\"Last swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStart and dcStep (all four together required); must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStep\":{\"type\":\"number\",\"description\":\"DC sweep increment in volts (finite and positive required); must be given together with dcSource, dcStart and dcStop (all four together required); dcStop must be greater than or equal to dcStart and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Measure first with a non-persisted run, then re-run each successfully measured corner persisted under <activeProject>/.icstudio/results and return persistedRuns (null for a failed corner); absent or false stores nothing and returns no persistedRuns key\"}},\"required\":[\"schematic\",\"param\",\"values\",\"measure\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.montecarlo\",\"title\":\"Run Monte Carlo experiment\",\
\"description\":\"Draw deterministic Monte Carlo samples for a stored schematic: for each sample, in draw order, an in-memory copy with every varied parameter overridden by its drawn value (absolute base units, formatted with Display and no suffix scaling, so uniform 1000 to 3000 for a resistor is ohms) is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured sample is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. Variations are objects {parameter, uniform:{low,high}} or {parameter, normal:{mean,stddev}} with exactly one finite distribution per entry and each parameter varied only once, and every varied parameter must be declared on the schematic. The optional temperatureCelsius argument (degrees Celsius, converted to kelvin +273.15) runs each measure at that temperature -- electrically real for models that consume a temperature (BSIM4/Verilog-A); with the default open_demo_level1 package, whose card has no temperature coefficient, a present temperature here changes only the history descriptor and persisted run identity, while the optional modelPackage argument can select open_demo_bsim4, for which the temperature is electrically real (absent or explicit open_demo_level1 is byte-identical legacy). The paired optional supplySource/supplyVolts arguments override the named voltage source's DC value (any finite sign, including 0) in every measure and persisted re-run; exactly one present is refused naming the missing partner, and an unknown or waveform source surfaces the spice named error in the sample's error slot with nothing persisted for that sample. Absent measures with no temperature and no supply override and is byte-identical to the legacy shape. The optional devicePackage/pdkRegistry arguments select the structural DevicePackage validating primitive parameters in every measure/persist evaluation (a scaffold name alone, or a pack name with a project-relative pdkRegistry, which requires devicePackage); validation-only, so absent/explicit-default is byte-identical legacy. The paired optional pssPeriod/pssTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner) run every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent is the legacy operating-point measure (byte-identical). The paired optional pssAutoPeriod/pssAutoTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner; mutually exclusive with the driven pssPeriod/pssTimeStep pair, both pairs present refused naming both pairs) run every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage with temperature/supply/package composition unchanged; absent (with the driven pair also absent) is the legacy operating-point measure (byte-identical). The paired optional hbPeriod/hbHarmonics arguments (finite positive period in seconds and integer harmonics 1 to 10; exactly one present is refused naming the missing partner; mutually exclusive with either PSS pair, both pairs present refused naming both pairs) run every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs also absent) is the legacy operating-point measure (byte-identical). The optional dcSource/dcStart/dcStop/dcStep arguments (all four together -- any one present without all four is refused naming the first present and first missing key; mutually exclusive with either PSS pair and with the HB pair, both modes present refused naming both; dcStart/dcStop finite numbers of any sign including negatives, dcStep finite and positive with dcStop >= dcStart and at most 10000 sweep points) run every measure/persist evaluation as a DC sweep of the named source measuring the endpoint (final sweep sample) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs and the HB pair also absent) is the legacy operating-point measure (byte-identical). Returns {schematic,measure,seed,algorithm,samples:[{index,parameters,value,error}...],summary,failed[,persistedRuns:[runId|null...]]}, with summary over the successful samples only and null when none succeed, persistedRuns only when persist is true (one entry per sample in draw order, null where the sample failed; a persistence failure on an otherwise measured sample fails that sample), and a failing sample reported in its own slot without aborting the run.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"measure\":{\"type\":\"string\",\"description\":\"Node whose operating-point voltage is measured\"},\"seed\":{\"type\":\"integer\",\"minimum\":0,\"description\":\"Unsigned 64-bit PRNG seed\"},\"samples\":{\"type\":\"integer\",\"minimum\":1,\"maximum\":256,\"description\":\"Number of samples to draw, 1 to 256\"},\"variations\":{\"type\":\"array\",\"minItems\":1,\"description\":\"Varied declared schematic parameters, at least one entry; each entry is {parameter, uniform:{low,high}} or {parameter, normal:{mean,stddev}} with exactly one distribution object holding finite numbers in absolute base units; each parameter may appear only once\",\"items\":{\"type\":\"object\",\"properties\":{\"parameter\":{\"type\":\"string\",\"description\":\"Declared schematic parameter to vary\"},\"normal\":{\"type\":\"object\",\"properties\":{\"mean\":{\"type\":\"number\"},\"stddev\":{\"type\":\"number\"}},\"required\":[\"mean\",\"stddev\"],\"additionalProperties\":false,\"description\":\"Normal distribution in absolute base units\"},\"uniform\":{\"type\":\"object\",\"properties\":{\"low\":{\"type\":\"number\"},\"high\":{\"type\":\"number\"}},\"required\":[\"low\",\"high\"],\"additionalProperties\":false,\"description\":\"Uniform distribution in absolute base units\"}},\"required\":[\"parameter\"],\"additionalProperties\":false}},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Simulation temperature in degrees Celsius, converted to kelvin (+273.15) for the measure runs (electrically real for models that consume a temperature, such as BSIM4/Verilog-A; with the default temperature-insensitive open_demo_level1 package a present value changes only the history descriptor and persisted run identity, while modelPackage open_demo_bsim4 makes it electrically real); finite and above -273.15 required; absent measures with no temperature (legacy run identity and byte-identical output)\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances in every measure evaluation and persisted re-run; absent or explicit open_demo_level1 is byte-identical legacy (the default), open_demo_bsim4 is electrically real and composes with temperatureCelsius\"},\"supplySource\":{\"type\":\"string\",\"description\":\"Name of the one voltage source whose DC value the supply override replaces in every measure and persisted re-run; must be given together with supplyVolts (exactly one present is refused naming the missing partner); an unknown, non-voltage-source, or waveform source is a named per-sample error surfacing the spice refusal as-is; absent (with supplyVolts) is byte-identical legacy\"},\"supplyVolts\":{\"type\":\"number\",\"description\":\"DC voltage in volts (any finite sign, including 0) overriding the named supplySource source; must be given together with supplySource; absent (with supplySource) is byte-identical legacy\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged); absent keeps the default scaffold\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"pssPeriod\":{\"type\":\"number\",\"description\":\"Driven PSS stimulus period in seconds; must be given together with pssTimeStep (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssTimeStep\":{\"type\":\"number\",\"description\":\"Driven PSS fixed integration step in seconds; must be given together with pssPeriod (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoPeriod\":{\"type\":\"number\",\"description\":\"Autonomous PSS initial period guess in seconds (the period is solved, not given); must be given together with pssAutoTimeStep (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); steps per period = round(pssAutoPeriod/pssAutoTimeStep) from a raw ratio of at least 2 fitting u32; present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoTimeStep\":{\"type\":\"number\",\"description\":\"Autonomous PSS step divisor in seconds (steps per period = round(pssAutoPeriod/pssAutoTimeStep), at least 2); must be given together with pssAutoPeriod (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbPeriod\":{\"type\":\"number\",\"description\":\"HB stimulus period in seconds; must be given together with hbHarmonics (finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbHarmonics\":{\"type\":\"integer\",\"description\":\"HB retained harmonic count, an integer 1 to 10; must be given together with hbPeriod (exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcSource\":{\"type\":\"string\",\"description\":\"Name of the independent source the DC sweep varies in every measure and persisted re-run (a schematic instance name, resolved to its flattened element); must be given together with dcStart, dcStop and dcStep (all four together required; any one present without all four is refused naming the first present and first missing key); mutually exclusive with pssPeriod/pssTimeStep, pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics (any such pair present with any DC key is refused naming both); present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStart\":{\"type\":\"number\",\"description\":\"First swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStop and dcStep (all four together required); dcStop must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStop\":{\"type\":\"number\",\"description\":\"Last swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStart and dcStep (all four together required); must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStep\":{\"type\":\"number\",\"description\":\"DC sweep increment in volts (finite and positive required); must be given together with dcSource, dcStart and dcStop (all four together required); dcStop must be greater than or equal to dcStart and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Measure first with a non-persisted run, then re-run each successfully measured sample persisted under <activeProject>/.icstudio/results and return persistedRuns (null for a failed sample); absent or false stores nothing and returns no persistedRuns key\"}},\"required\":[\"schematic\",\"measure\",\"seed\",\"samples\",\"variations\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.optimize\",\"title\":\"Optimize experiment parameters\",\
\"description\":\"Minimize the squared error between the operating-point voltage of a measure node and a target over one or more bounded declared schematic parameters of a stored schematic, using projected steepest descent with an Armijo backtracking line search in normalized unit-box coordinates u = (actual - low) / (high - low) with bounds (0, 1). Normalization matters because the library minimizer takes raw -gradient steps (starting at step 1.0 and only halving), so in absolute base units its steps are negligible -- for a 1k/1k divider targeting 1/3 at a 1000-ohm start the gradient with respect to ohms is only about -8.3e-5 -- while in the unit box the same search converges; each candidate is denormalized back with actual = low + u * (high - low) for the simulation override, and tolerance applies in the normalized coordinates. Every objective evaluation takes an in-memory copy with every optimized parameter overridden by its current denormalized value (finite numbers in absolute base units, formatted with Display and no suffix scaling, so 500 to 3000 for a resistor is ohms), flattens it over the project library with the named schematic replaced by its overridden copy, and runs an operating point (moderate accuracy, dense solver; objective evaluations never persist -- when persist is true and the objective is finite, the identical operating point is re-run once with the best parameters persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged). Parameters are objects {name, low, high, start?} with low < high, each parameter optimized only once, start defaulting to the midpoint of the bounds, and every optimized parameter must be declared on the schematic. The optional temperatureCelsius argument (degrees Celsius, converted to kelvin +273.15) runs every objective evaluation and the persisted re-run at that temperature -- electrically real for models that consume a temperature (BSIM4/Verilog-A); with the default open_demo_level1 package, whose card has no temperature coefficient, a present temperature here changes only the history descriptor and persisted run identity, while the optional modelPackage argument can select open_demo_bsim4, for which the temperature is electrically real (absent or explicit open_demo_level1 is byte-identical legacy). The paired optional supplySource/supplyVolts arguments override the named voltage source's DC value (any finite sign, including 0) in every objective evaluation and the persisted re-run; exactly one present is refused naming the missing partner, and an unknown or waveform source surfaces the spice named error as the objective failure (a null objective with nothing persisted when it errors before any value was accepted). Absent measures with no temperature and no supply override and is byte-identical to the legacy shape. The optional devicePackage/pdkRegistry arguments select the structural DevicePackage validating primitive parameters in every measure/persist evaluation (a scaffold name alone, or a pack name with a project-relative pdkRegistry, which requires devicePackage); validation-only, so absent/explicit-default is byte-identical legacy. The paired optional pssPeriod/pssTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner) run every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent is the legacy operating-point measure (byte-identical). The paired optional pssAutoPeriod/pssAutoTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner; mutually exclusive with the driven pssPeriod/pssTimeStep pair, both pairs present refused naming both pairs) run every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage with temperature/supply/package composition unchanged; absent (with the driven pair also absent) is the legacy operating-point measure (byte-identical). The paired optional hbPeriod/hbHarmonics arguments (finite positive period in seconds and integer harmonics 1 to 10; exactly one present is refused naming the missing partner; mutually exclusive with either PSS pair, both pairs present refused naming both pairs) run every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs also absent) is the legacy operating-point measure (byte-identical). The optional dcSource/dcStart/dcStop/dcStep arguments (all four together -- any one present without all four is refused naming the first present and first missing key; mutually exclusive with either PSS pair and with the HB pair, both modes present refused naming both; dcStart/dcStop finite numbers of any sign including negatives, dcStep finite and positive with dcStop >= dcStart and at most 10000 sweep points) run every measure/persist evaluation as a DC sweep of the named source measuring the endpoint (final sweep sample) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs and the HB pair also absent) is the legacy operating-point measure (byte-identical). Returns {schematic,measure,target,parameters,objective,iterations,converged,history,historyLength[,persistedRun[,persistError]]}, with parameters the best accepted values denormalized back to absolute base units, objective their squared error (null when the objective errored before any value was accepted, with converged false: a failing objective such as an unknown measure node stops the minimization keeping the accepted state), history at most the first 64 accepted objective values (the initial value, then one per accepted step) with historyLength the exact length, persistedRun only when persist is true (the stored run id, or null when the objective is null; a finite objective whose persisted re-run fails still succeeds with persistedRun null and persistError naming the store error), and persistError only in that re-run-failure case.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"measure\":{\"type\":\"string\",\"description\":\"Node whose operating-point voltage is measured\"},\"target\":{\"type\":\"number\",\"description\":\"Target operating-point voltage of the measure node\"},\"parameters\":{\"type\":\"array\",\"minItems\":1,\"description\":\"Bounded declared schematic parameters to optimize, at least one entry; each entry is {name, low, high, start?} with finite low, high and optional start in absolute base units, low < high; start defaults to the midpoint of the bounds and each parameter may appear only once\",\"items\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Declared schematic parameter to optimize\"},\"low\":{\"type\":\"number\",\"description\":\"Lower bound in absolute base units\"},\"high\":{\"type\":\"number\",\"description\":\"Upper bound in absolute base units\"},\"start\":{\"type\":\"number\",\"description\":\"Optional starting value in absolute base units (default: the midpoint of low and high)\"}},\"required\":[\"name\",\"low\",\"high\"],\"additionalProperties\":false}},\"maxIterations\":{\"type\":\"integer\",\"minimum\":1,\"default\":1000,\"description\":\"Maximum accepted descent steps (default 1000)\"},\"tolerance\":{\"type\":\"number\",\"default\":1e-8,\"description\":\"Positive finite convergence tolerance in normalized unit-box coordinates (default 1e-8)\"},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Simulation temperature in degrees Celsius, converted to kelvin (+273.15) for the objective evaluations and the persisted re-run (electrically real for models that consume a temperature, such as BSIM4/Verilog-A; with the default temperature-insensitive open_demo_level1 package a present value changes only the history descriptor and persisted run identity, while modelPackage open_demo_bsim4 makes it electrically real); finite and above -273.15 required; absent measures with no temperature (legacy run identity and byte-identical output)\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances in every measure evaluation and persisted re-run; absent or explicit open_demo_level1 is byte-identical legacy (the default), open_demo_bsim4 is electrically real and composes with temperatureCelsius\"},\"supplySource\":{\"type\":\"string\",\"description\":\"Name of the one voltage source whose DC value the supply override replaces in every objective evaluation and the persisted re-run; must be given together with supplyVolts (exactly one present is refused naming the missing partner); an unknown, non-voltage-source, or waveform source is a named objective error surfacing the spice refusal as-is (a null objective when it errors before any value was accepted); absent (with supplyVolts) is byte-identical legacy\"},\"supplyVolts\":{\"type\":\"number\",\"description\":\"DC voltage in volts (any finite sign, including 0) overriding the named supplySource source; must be given together with supplySource; absent (with supplySource) is byte-identical legacy\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged); absent keeps the default scaffold\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"pssPeriod\":{\"type\":\"number\",\"description\":\"Driven PSS stimulus period in seconds; must be given together with pssTimeStep (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssTimeStep\":{\"type\":\"number\",\"description\":\"Driven PSS fixed integration step in seconds; must be given together with pssPeriod (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoPeriod\":{\"type\":\"number\",\"description\":\"Autonomous PSS initial period guess in seconds (the period is solved, not given); must be given together with pssAutoTimeStep (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); steps per period = round(pssAutoPeriod/pssAutoTimeStep) from a raw ratio of at least 2 fitting u32; present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoTimeStep\":{\"type\":\"number\",\"description\":\"Autonomous PSS step divisor in seconds (steps per period = round(pssAutoPeriod/pssAutoTimeStep), at least 2); must be given together with pssAutoPeriod (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbPeriod\":{\"type\":\"number\",\"description\":\"HB stimulus period in seconds; must be given together with hbHarmonics (finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbHarmonics\":{\"type\":\"integer\",\"description\":\"HB retained harmonic count, an integer 1 to 10; must be given together with hbPeriod (exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcSource\":{\"type\":\"string\",\"description\":\"Name of the independent source the DC sweep varies in every measure and persisted re-run (a schematic instance name, resolved to its flattened element); must be given together with dcStart, dcStop and dcStep (all four together required; any one present without all four is refused naming the first present and first missing key); mutually exclusive with pssPeriod/pssTimeStep, pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics (any such pair present with any DC key is refused naming both); present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStart\":{\"type\":\"number\",\"description\":\"First swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStop and dcStep (all four together required); dcStop must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStop\":{\"type\":\"number\",\"description\":\"Last swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStart and dcStep (all four together required); must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStep\":{\"type\":\"number\",\"description\":\"DC sweep increment in volts (finite and positive required); must be given together with dcSource, dcStart and dcStop (all four together required); dcStop must be greater than or equal to dcStart and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Measure first with non-persisted objective evaluations, then (only when the objective is finite) re-run the best parameters once persisted under <activeProject>/.icstudio/results and return persistedRun after historyLength (null when the objective is null, or when the re-run fails with persistError naming the store error); absent or false stores nothing and returns no persistedRun key\"}},\"required\":[\"schematic\",\"measure\",\"target\",\"parameters\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.sensitivity\",\"title\":\"Compute experiment parameter sensitivities\",\
\"description\":\"Compute the relative sensitivity d(output)/d(parameter) * parameter / output of the operating-point voltage of a measure node with respect to 1 to 64 declared schematic parameters of a stored schematic, at their declared nominal values parsed as SPICE literals (so 1k is 1000). Each gradient is a central finite difference (f(x+h) - f(x-h)) / (2h) with h = stepScale * 1e-6 * (1 + |x|); every evaluation takes an in-memory overridden copy flattened over the project library and runs an operating point (moderate accuracy, dense solver; the nominal and perturbed evaluations never persist -- when persist is true and every gradient succeeded, the identical nominal operating point is re-run once persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged). Every requested parameter must be declared on the schematic and may appear only once. The optional temperatureCelsius argument (degrees Celsius, converted to kelvin +273.15) runs every evaluation (nominal, perturbed, and the persisted nominal re-run) at that temperature -- electrically real for models that consume a temperature (BSIM4/Verilog-A); with the default open_demo_level1 package, whose card has no temperature coefficient, a present temperature here changes only the history descriptor and persisted run identity, while the optional modelPackage argument can select open_demo_bsim4, for which the temperature is electrically real (absent or explicit open_demo_level1 is byte-identical legacy). The paired optional supplySource/supplyVolts arguments override the named voltage source's DC value (any finite sign, including 0) in every evaluation (nominal, perturbed, and the persisted nominal re-run); exactly one present is refused naming the missing partner, and an unknown or waveform source surfaces the spice named error in the nominal evaluation, failing the whole call with nothing persisted. Absent measures with no temperature and no supply override and is byte-identical to the legacy shape. The optional devicePackage/pdkRegistry arguments select the structural DevicePackage validating primitive parameters in every measure/persist evaluation (a scaffold name alone, or a pack name with a project-relative pdkRegistry, which requires devicePackage); validation-only, so absent/explicit-default is byte-identical legacy. The paired optional pssPeriod/pssTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner) run every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent is the legacy operating-point measure (byte-identical). The paired optional pssAutoPeriod/pssAutoTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner; mutually exclusive with the driven pssPeriod/pssTimeStep pair, both pairs present refused naming both pairs) run every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage with temperature/supply/package composition unchanged; absent (with the driven pair also absent) is the legacy operating-point measure (byte-identical). The paired optional hbPeriod/hbHarmonics arguments (finite positive period in seconds and integer harmonics 1 to 10; exactly one present is refused naming the missing partner; mutually exclusive with either PSS pair, both pairs present refused naming both pairs) run every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs also absent) is the legacy operating-point measure (byte-identical). The optional dcSource/dcStart/dcStop/dcStep arguments (all four together -- any one present without all four is refused naming the first present and first missing key; mutually exclusive with either PSS pair and with the HB pair, both modes present refused naming both; dcStart/dcStop finite numbers of any sign including negatives, dcStep finite and positive with dcStop >= dcStart and at most 10000 sweep points) run every measure/persist evaluation as a DC sweep of the named source measuring the endpoint (final sweep sample) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs and the HB pair also absent) is the legacy operating-point measure (byte-identical). Returns {schematic,measure,nominal,stepScale,sensitivities:[{parameter,value,gradient,nominal,nonFinite}...][,persistedRun[,persistError]]} with entries in sorted parameter order, nominal the nominal output and each entry nominal that parameter's nominal value; a non-finite sensitivity (for example a zero nominal output) is value null with nonFinite true, never an invalid JSON number. persistedRun appears only when persist is true, immediately after sensitivities (the stored nominal run id; a failed persisted re-run after successful gradients still succeeds with persistedRun null and persistError naming the store error, and persistError appears only in that case). There are no partial results: any evaluation failure fails the whole call.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"measure\":{\"type\":\"string\",\"description\":\"Node whose operating-point voltage is measured\"},\"parameters\":{\"type\":\"array\",\"items\":{\"type\":\"string\"},\"minItems\":1,\"maxItems\":64,\"description\":\"Declared schematic parameters to measure, 1 to 64 non-empty strings, each at most once\"},\"stepScale\":{\"type\":\"number\",\"default\":1,\"description\":\"Positive finite finite-difference step scale (default 1)\"},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Simulation temperature in degrees Celsius, converted to kelvin (+273.15) for every evaluation (nominal, perturbed, and the persisted nominal re-run) (electrically real for models that consume a temperature, such as BSIM4/Verilog-A; with the default temperature-insensitive open_demo_level1 package a present value changes only the history descriptor and persisted run identity, while modelPackage open_demo_bsim4 makes it electrically real); finite and above -273.15 required; absent measures with no temperature (legacy run identity and byte-identical output)\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances in every measure evaluation and persisted re-run; absent or explicit open_demo_level1 is byte-identical legacy (the default), open_demo_bsim4 is electrically real and composes with temperatureCelsius\"},\"supplySource\":{\"type\":\"string\",\"description\":\"Name of the one voltage source whose DC value the supply override replaces in every evaluation (nominal, perturbed, and the persisted nominal re-run); must be given together with supplyVolts (exactly one present is refused naming the missing partner); an unknown, non-voltage-source, or waveform source is a named whole-call nominal-evaluation failure surfacing the spice refusal as-is; absent (with supplyVolts) is byte-identical legacy\"},\"supplyVolts\":{\"type\":\"number\",\"description\":\"DC voltage in volts (any finite sign, including 0) overriding the named supplySource source; must be given together with supplySource; absent (with supplySource) is byte-identical legacy\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged); absent keeps the default scaffold\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"pssPeriod\":{\"type\":\"number\",\"description\":\"Driven PSS stimulus period in seconds; must be given together with pssTimeStep (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssTimeStep\":{\"type\":\"number\",\"description\":\"Driven PSS fixed integration step in seconds; must be given together with pssPeriod (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoPeriod\":{\"type\":\"number\",\"description\":\"Autonomous PSS initial period guess in seconds (the period is solved, not given); must be given together with pssAutoTimeStep (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); steps per period = round(pssAutoPeriod/pssAutoTimeStep) from a raw ratio of at least 2 fitting u32; present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoTimeStep\":{\"type\":\"number\",\"description\":\"Autonomous PSS step divisor in seconds (steps per period = round(pssAutoPeriod/pssAutoTimeStep), at least 2); must be given together with pssAutoPeriod (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbPeriod\":{\"type\":\"number\",\"description\":\"HB stimulus period in seconds; must be given together with hbHarmonics (finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbHarmonics\":{\"type\":\"integer\",\"description\":\"HB retained harmonic count, an integer 1 to 10; must be given together with hbPeriod (exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcSource\":{\"type\":\"string\",\"description\":\"Name of the independent source the DC sweep varies in every measure and persisted re-run (a schematic instance name, resolved to its flattened element); must be given together with dcStart, dcStop and dcStep (all four together required; any one present without all four is refused naming the first present and first missing key); mutually exclusive with pssPeriod/pssTimeStep, pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics (any such pair present with any DC key is refused naming both); present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStart\":{\"type\":\"number\",\"description\":\"First swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStop and dcStep (all four together required); dcStop must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStop\":{\"type\":\"number\",\"description\":\"Last swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStart and dcStep (all four together required); must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStep\":{\"type\":\"number\",\"description\":\"DC sweep increment in volts (finite and positive required); must be given together with dcSource, dcStart and dcStop (all four together required); dcStop must be greater than or equal to dcStart and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Measure first with non-persisted nominal and perturbed evaluations, then (only when every gradient succeeded) re-run the nominal operating point once persisted under <activeProject>/.icstudio/results and return persistedRun after sensitivities (null with persistError naming the store error when the re-run fails); absent or false stores nothing and returns no persistedRun key\"}},\"required\":[\"schematic\",\"measure\",\"parameters\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.yield\",\"title\":\"Estimate experiment yield\",\
\"description\":\"Estimate the yield of a stored schematic over deterministic Monte Carlo samples: for each sample, in draw order, an in-memory copy with every varied parameter overridden by its drawn value (absolute base units, formatted with Display and no suffix scaling, so uniform 1000 to 3000 for a resistor is ohms) is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured sample is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. Variations are objects {parameter, uniform:{low,high}} or {parameter, normal:{mean,stddev}} with exactly one finite distribution per entry and each parameter varied only once, and every varied parameter must be declared on the schematic. The spec {low,high} bounds the measured voltage inclusively (low <= high; equal bounds mean an exact-value pass); a failed measure counts as not passing and is tallied in failedMeasures, with the total number of draws as the denominator. The optional temperatureCelsius argument (degrees Celsius, converted to kelvin +273.15) runs each measure at that temperature -- electrically real for models that consume a temperature (BSIM4/Verilog-A); with the default open_demo_level1 package, whose card has no temperature coefficient, a present temperature here changes only the history descriptor and persisted run identity, while the optional modelPackage argument can select open_demo_bsim4, for which the temperature is electrically real (absent or explicit open_demo_level1 is byte-identical legacy). The paired optional supplySource/supplyVolts arguments override the named voltage source's DC value (any finite sign, including 0) in every measure and persisted re-run; exactly one present is refused naming the missing partner, and an unknown or waveform source surfaces the spice named error as that draw's failed measure (not passing, counted in failedMeasures) with nothing persisted for that draw. Absent measures with no temperature and no supply override and is byte-identical to the legacy shape. The optional devicePackage/pdkRegistry arguments select the structural DevicePackage validating primitive parameters in every measure/persist evaluation (a scaffold name alone, or a pack name with a project-relative pdkRegistry, which requires devicePackage); validation-only, so absent/explicit-default is byte-identical legacy. The paired optional pssPeriod/pssTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner) run every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent is the legacy operating-point measure (byte-identical). The paired optional pssAutoPeriod/pssAutoTimeStep arguments (finite positive seconds; exactly one present is refused naming the missing partner; mutually exclusive with the driven pssPeriod/pssTimeStep pair, both pairs present refused naming both pairs) run every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage with temperature/supply/package composition unchanged; absent (with the driven pair also absent) is the legacy operating-point measure (byte-identical). The paired optional hbPeriod/hbHarmonics arguments (finite positive period in seconds and integer harmonics 1 to 10; exactly one present is refused naming the missing partner; mutually exclusive with either PSS pair, both pairs present refused naming both pairs) run every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs also absent) is the legacy operating-point measure (byte-identical). The optional dcSource/dcStart/dcStop/dcStep arguments (all four together -- any one present without all four is refused naming the first present and first missing key; mutually exclusive with either PSS pair and with the HB pair, both modes present refused naming both; dcStart/dcStop finite numbers of any sign including negatives, dcStep finite and positive with dcStop >= dcStart and at most 10000 sweep points) run every measure/persist evaluation as a DC sweep of the named source measuring the endpoint (final sweep sample) node voltage with temperature/supply/package composition unchanged; absent (with both PSS pairs and the HB pair also absent) is the legacy operating-point measure (byte-identical). Returns {schematic,measure,spec:{low,high},seed,samples,passing,failedMeasures,yield,confidenceInterval95[,persistedRuns:[runId|null...]]}, where yield is passing / samples and confidenceInterval95 is the Wilson 95% interval; persistedRuns appears only when persist is true, immediately after confidenceInterval95 (one entry per sample in draw order, null where the measure failed; a persistence failure on an otherwise measured sample fails that measure), and the tool succeeds even when no sample passes or every measure fails.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Stored schematic name\"},\"measure\":{\"type\":\"string\",\"description\":\"Node whose operating-point voltage is measured\"},\"seed\":{\"type\":\"integer\",\"minimum\":0,\"description\":\"Unsigned 64-bit PRNG seed\"},\"samples\":{\"type\":\"integer\",\"minimum\":1,\"maximum\":256,\"description\":\"Number of samples to draw, 1 to 256\"},\"variations\":{\"type\":\"array\",\"minItems\":1,\"description\":\"Varied declared schematic parameters, at least one entry; each entry is {parameter, uniform:{low,high}} or {parameter, normal:{mean,stddev}} with exactly one distribution object holding finite numbers in absolute base units; each parameter may appear only once\",\"items\":{\"type\":\"object\",\"properties\":{\"parameter\":{\"type\":\"string\",\"description\":\"Declared schematic parameter to vary\"},\"normal\":{\"type\":\"object\",\"properties\":{\"mean\":{\"type\":\"number\"},\"stddev\":{\"type\":\"number\"}},\"required\":[\"mean\",\"stddev\"],\"additionalProperties\":false,\"description\":\"Normal distribution in absolute base units\"},\"uniform\":{\"type\":\"object\",\"properties\":{\"low\":{\"type\":\"number\"},\"high\":{\"type\":\"number\"}},\"required\":[\"low\",\"high\"],\"additionalProperties\":false,\"description\":\"Uniform distribution in absolute base units\"}},\"required\":[\"parameter\"],\"additionalProperties\":false}},\"spec\":{\"type\":\"object\",\"properties\":{\"low\":{\"type\":\"number\",\"description\":\"Inclusive lower bound on the measured voltage\"},\"high\":{\"type\":\"number\",\"description\":\"Inclusive upper bound on the measured voltage; low <= high (equal means an exact-value pass)\"}},\"required\":[\"low\",\"high\"],\"additionalProperties\":false,\"description\":\"Inclusive measured-voltage spec bounds; low <= high\"},\"temperatureCelsius\":{\"type\":\"number\",\"description\":\"Simulation temperature in degrees Celsius, converted to kelvin (+273.15) for the measure runs (electrically real for models that consume a temperature, such as BSIM4/Verilog-A; with the default temperature-insensitive open_demo_level1 package a present value changes only the history descriptor and persisted run identity, while modelPackage open_demo_bsim4 makes it electrically real); finite and above -273.15 required; absent measures with no temperature (legacy run identity and byte-identical output)\"},\"modelPackage\":{\"type\":\"string\",\"enum\":[\"open_demo_level1\",\"open_demo_bsim4\"],\"default\":\"open_demo_level1\",\"description\":\"Compact device-model package bound to MOSFET instances in every measure evaluation and persisted re-run; absent or explicit open_demo_level1 is byte-identical legacy (the default), open_demo_bsim4 is electrically real and composes with temperatureCelsius\"},\"supplySource\":{\"type\":\"string\",\"description\":\"Name of the one voltage source whose DC value the supply override replaces in every measure and persisted re-run; must be given together with supplyVolts (exactly one present is refused naming the missing partner); an unknown, non-voltage-source, or waveform source is a named failed measure (not passing, counted in failedMeasures) surfacing the spice refusal as-is; absent (with supplyVolts) is byte-identical legacy\"},\"supplyVolts\":{\"type\":\"number\",\"description\":\"DC voltage in volts (any finite sign, including 0) overriding the named supplySource source; must be given together with supplySource; absent (with supplySource) is byte-identical legacy\"},\"devicePackage\":{\"type\":\"string\",\"description\":\"Structural DevicePackage selection: a sky130_style/gf180_style scaffold alone, or a PDK pack name when pdkRegistry is given; validation-only (passing run ids unchanged); absent keeps the default scaffold\"},\"pdkRegistry\":{\"type\":\"string\",\"description\":\"PDK pack registry directory relative to the active project ('..' and absolute paths are rejected); requires devicePackage\"},\"pssPeriod\":{\"type\":\"number\",\"description\":\"Driven PSS stimulus period in seconds; must be given together with pssTimeStep (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssTimeStep\":{\"type\":\"number\",\"description\":\"Driven PSS fixed integration step in seconds; must be given together with pssPeriod (both finite and positive required; exactly one present is refused naming the missing partner); present runs every measure/persist evaluation as driven PSS measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoPeriod\":{\"type\":\"number\",\"description\":\"Autonomous PSS initial period guess in seconds (the period is solved, not given); must be given together with pssAutoTimeStep (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); steps per period = round(pssAutoPeriod/pssAutoTimeStep) from a raw ratio of at least 2 fitting u32; present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"pssAutoTimeStep\":{\"type\":\"number\",\"description\":\"Autonomous PSS step divisor in seconds (steps per period = round(pssAutoPeriod/pssAutoTimeStep), at least 2); must be given together with pssAutoPeriod (both finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep, both pairs present refused naming both pairs); present runs every measure/persist evaluation as autonomous PSS measuring the endpoint (tau = T, the solved period) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbPeriod\":{\"type\":\"number\",\"description\":\"HB stimulus period in seconds; must be given together with hbHarmonics (finite and positive required; exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"hbHarmonics\":{\"type\":\"integer\",\"description\":\"HB retained harmonic count, an integer 1 to 10; must be given together with hbPeriod (exactly one present is refused naming the missing partner; mutually exclusive with pssPeriod/pssTimeStep and with pssAutoPeriod/pssAutoTimeStep, either PSS pair present with any HB key refused naming both pairs); present runs every measure/persist evaluation as harmonic balance measuring the endpoint (tau = T) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcSource\":{\"type\":\"string\",\"description\":\"Name of the independent source the DC sweep varies in every measure and persisted re-run (a schematic instance name, resolved to its flattened element); must be given together with dcStart, dcStop and dcStep (all four together required; any one present without all four is refused naming the first present and first missing key); mutually exclusive with pssPeriod/pssTimeStep, pssAutoPeriod/pssAutoTimeStep and hbPeriod/hbHarmonics (any such pair present with any DC key is refused naming both); present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStart\":{\"type\":\"number\",\"description\":\"First swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStop and dcStep (all four together required); dcStop must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStop\":{\"type\":\"number\",\"description\":\"Last swept DC value in volts (any finite sign, including 0 and negatives); must be given together with dcSource, dcStart and dcStep (all four together required); must be greater than or equal to dcStart for the positive dcStep and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"dcStep\":{\"type\":\"number\",\"description\":\"DC sweep increment in volts (finite and positive required); must be given together with dcSource, dcStart and dcStop (all four together required); dcStop must be greater than or equal to dcStart and the sweep must not exceed 10000 points; present runs every measure/persist evaluation as a DC sweep measuring the endpoint (final sweep sample) node voltage; absent is the legacy operating-point measure (byte-identical)\"},\"persist\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Measure first with a non-persisted run, then re-run each successfully measured sample persisted under <activeProject>/.icstudio/results and return persistedRuns after confidenceInterval95 (null for a failed measure); absent or false stores nothing and returns no persistedRuns key\"}},\"required\":[\"schematic\",\"measure\",\"seed\",\"samples\",\"variations\",\"spec\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.list\",\"title\":\"List saved experiments\",\
\"description\":\"Return the saved experiment setups stored under the active project (.icstudio/experiments/<name>.json) as {experiments:[{name,kind}...]}, sorted by name, with each kind read from its stored document. A corrupt stored file fails the whole call with a named error; a missing experiments directory lists empty.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.show\",\"title\":\"Show saved experiment\",\
\"description\":\"Open the saved experiment setup name under the active project and return its stored document {kind,spec:{...}} as canonical JSON (object keys sorted, number source text preserved). An unknown name is a named error, and a corrupt or oversized stored file fails the call naming the setup.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Saved experiment setup name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.save\",\"title\":\"Save experiment setup\",\
\"description\":\"Store a new saved experiment setup under the active project (.icstudio/experiments/<name>.json), create-only: an existing setup of the same name is refused and nothing is written. The spec argument is the stored document object {kind,spec:{...}} using the per-kind argument names of the experiment.corners|montecarlo|optimize|sensitivity|yield tools; it is shallow-validated exactly as the CLI experiment save validates (known kind, required fields with the right JSON types, exactly one of uniform or normal per variation), and the stored bytes are the canonical re-emission (keys sorted recursively, number text preserved; extra spec keys preserved and ignored at run time, except an optional persist boolean on any kind (a wrong-typed persist is refused by name), an optional modelPackage string on any kind (a wrong-typed or unknown modelPackage is refused by name), and the paired optional supplySource/supplyVolts on any kind (exactly one present, a wrong-typed or empty supplySource, or a wrong-typed or non-finite supplyVolts is refused by name), and an optional devicePackage string on any kind with an optional pdkRegistry string requiring it (a wrong-typed or empty devicePackage/pdkRegistry, or a pdkRegistry without devicePackage, is refused by name), which experiment.run threads through). Returns {name,kind}.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"New saved experiment setup name\"},\"spec\":{\"type\":\"object\",\"properties\":{\"kind\":{\"type\":\"string\",\"enum\":[\"corners\",\"montecarlo\",\"optimize\",\"sensitivity\",\"yield\"],\"description\":\"Experiment kind\"},\"spec\":{\"type\":\"object\",\"description\":\"Per-kind arguments: corners {schematic,param,values,measure,temperatureCelsius?,modelPackage?,supplySource?,supplyVolts?,devicePackage?,pdkRegistry?,persist?}; montecarlo {schematic,measure,seed,samples,variations,temperatureCelsius?,modelPackage?,supplySource?,supplyVolts?,devicePackage?,pdkRegistry?,persist?}; optimize {schematic,measure,target,parameters,maxIterations?,tolerance?,temperatureCelsius?,modelPackage?,supplySource?,supplyVolts?,devicePackage?,pdkRegistry?,persist?}; sensitivity {schematic,measure,parameters,stepScale?,temperatureCelsius?,modelPackage?,supplySource?,supplyVolts?,devicePackage?,pdkRegistry?,persist?}; yield {schematic,measure,seed,samples,variations,spec:{low,high},temperatureCelsius?,modelPackage?,supplySource?,supplyVolts?,devicePackage?,pdkRegistry?,persist?}\"}},\"required\":[\"kind\",\"spec\"],\"additionalProperties\":false,\"description\":\"Stored document {kind,spec} to save\"}},\"required\":[\"name\",\"spec\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"experiment.delete\",\"title\":\"Delete saved experiment\",\
\"description\":\"Remove the saved experiment setup name from under the active project (.icstudio/experiments/<name>.json) and return {name,deleted:true}; an unknown name is a named error. The stored document is not validated before deletion.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Saved experiment setup name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"experiment.run\",\"title\":\"Run saved experiment\",\
\"description\":\"Load the saved experiment setup name under the active project, shallow-validate it exactly as a save, and execute it through the corresponding experiment tool (corners, montecarlo, optimize, sensitivity, or yield) with its stored per-kind arguments, returning that tool's structured result unchanged. Nothing is persisted unless the stored spec sets persist:true, which persists runs and reports persistedRun/persistedRuns exactly as the corresponding tool with persist:true does; the stored setup is unchanged (the annotations mirror the experiment tools); an unknown name is a named error and a corrupt stored file fails the call naming the setup.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Saved experiment setup name\"}},\"required\":[\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"experiment.history\",\"title\":\"Read experiment run history\",\
\"description\":\"Return the experiment run-history records stored under the active project (.icstudio/experiments/history.jsonl) as {entries,total,shown}, in log order, mirroring the CLI experiment history command: entries are the stored records, total is the exact number matching the filters, and shown is the number actually returned. Optional exact-match filters schematic and kind (an unknown kind lists the kinds) and an optional positive-integer limit showing only the last N matching records. A missing history file is an empty history; a corrupt line fails the call naming the line. The one-shot experiment tools and experiment.run append one history line per completed run.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Exact-match filter on the record schematic name\"},\"kind\":{\"type\":\"string\",\"enum\":[\"corners\",\"montecarlo\",\"optimize\",\"sensitivity\",\"yield\"],\"description\":\"Exact-match filter on the record kind\"},\"limit\":{\"type\":\"integer\",\"minimum\":1,\"description\":\"Positive integer; show only the last N matching records\"}},\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
 {\"name\":\"experiment.check\",\"title\":\"Check experiment history against spec bounds\",\
 \"description\":\"Evaluate the experiment run-history records stored under the active project (.icstudio/experiments/history.jsonl) against caller-supplied spec bounds, mirroring the CLI experiment check command, and return {total,evaluated,passed,failed,skipped,entries:[{seq,kind,schematic,status,reason}...]} with entries in seq order and every matching entry shown (no cap). At least one bound is required: minYield (finite number a yield entry must reach), meanRange {low,high} (finite numbers, low <= high, inclusive range a corners/montecarlo summary mean or a sensitivity nominal must lie in), or maxObjective (finite number an optimize entry must not exceed). Optional exact-match filters schematic and kind (an unknown kind lists the kinds); an entry whose kind has no given bound is skipped naming the missing bound, and a corners/montecarlo entry with no successful corner/sample fails as no successful corners/samples. The tool result succeeds even when failed > 0 (the CLI exit status is CLI-only); a missing history file is an empty history with every count zero; a corrupt line fails the call naming the line.\",\
 \"inputSchema\":{\"type\":\"object\",\"properties\":{\"schematic\":{\"type\":\"string\",\"description\":\"Exact-match filter on the record schematic name\"},\"kind\":{\"type\":\"string\",\"enum\":[\"corners\",\"montecarlo\",\"optimize\",\"sensitivity\",\"yield\"],\"description\":\"Exact-match filter on the record kind\"},\"minYield\":{\"type\":\"number\",\"description\":\"Minimum recorded yield fraction a yield entry must reach (finite number; at least one of minYield, meanRange, maxObjective is required)\"},\"meanRange\":{\"type\":\"object\",\"properties\":{\"low\":{\"type\":\"number\",\"description\":\"Inclusive lower bound\"},\"high\":{\"type\":\"number\",\"description\":\"Inclusive upper bound; low <= high\"}},\"required\":[\"low\",\"high\"],\"additionalProperties\":false,\"description\":\"Inclusive [low,high] range a corners/montecarlo summary mean or a sensitivity nominal must lie in (finite numbers; at least one of minYield, meanRange, maxObjective is required)\"},\"maxObjective\":{\"type\":\"number\",\"description\":\"Maximum recorded objective an optimize entry must not exceed (finite number; at least one of minYield, meanRange, maxObjective is required)\"}},\"additionalProperties\":false},\
 \"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"project.copyLibrary\",\"title\":\"Copy project library\",\
\"description\":\"Copy the library source to newName (re-deriving every id below it) through the revision-checked transactional project service, duplicating its view links and library-technology assignment under the new name, and return the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"source\":{\"type\":\"string\",\"description\":\"Library to copy\"},\"newName\":{\"type\":\"string\",\"description\":\"New library name\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"source\",\"newName\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.renameLibrary\",\"title\":\"Rename project library\",\
\"description\":\"Rename the library oldName to newName, keeping its identity and every id below it, through the revision-checked transactional project service, rekeying its view links and library-technology assignment to the new name, and return the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"oldName\":{\"type\":\"string\",\"description\":\"Library to rename\"},\"newName\":{\"type\":\"string\",\"description\":\"New library name\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"oldName\",\"newName\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.deleteLibrary\",\"title\":\"Delete project library\",\
\"description\":\"Delete the library name through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. A library with cells requires cascade:true; without it a named error reports the exact cell count and nothing is written. With cascade the whole subtree is removed and its view links and library-technology assignment are dropped. Requires expectedRevision; a stale revision is a named execution error.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"name\":{\"type\":\"string\",\"description\":\"Library to delete\"},\"cascade\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Remove a non-empty library (default false)\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"name\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.copyCell\",\"title\":\"Copy project cell\",\
\"description\":\"Copy the cell cell of library library to newCell in newLibrary (default: library itself), re-deriving the cell and view ids, through the revision-checked transactional project service; the source cell view links are duplicated under the destination cell. Returns the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Source library\"},\"cell\":{\"type\":\"string\",\"description\":\"Source cell\"},\"newCell\":{\"type\":\"string\",\"description\":\"New cell name\"},\"newLibrary\":{\"type\":\"string\",\"description\":\"Destination library (default: library)\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"cell\",\"newCell\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.renameCell\",\"title\":\"Rename project cell\",\
\"description\":\"Rename the cell oldName in library library to newName, keeping its identity and every view id below it, through the revision-checked transactional project service, rekeying its view links under the new cell name, and return the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Library containing the cell\"},\"oldName\":{\"type\":\"string\",\"description\":\"Cell to rename\"},\"newName\":{\"type\":\"string\",\"description\":\"New cell name\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"oldName\",\"newName\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.deleteCell\",\"title\":\"Delete project cell\",\
\"description\":\"Delete the cell cell of library library through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. A cell with views requires cascade:true; without it a named error reports the exact view count and nothing is written. With cascade the cell and its views are removed and its view links are dropped. Requires expectedRevision; a stale revision is a named execution error.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Library containing the cell\"},\"cell\":{\"type\":\"string\",\"description\":\"Cell to delete\"},\"cascade\":{\"type\":\"boolean\",\"default\":false,\"description\":\"Remove a cell that has views (default false)\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"cell\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.copyView\",\"title\":\"Copy project view\",\
\"description\":\"Copy the view name of the cell cell of library library to newName in newCell of newLibrary (each destination defaulting to its source: newLibrary defaults to library and newCell defaults to cell), re-deriving the view id and preserving its kind, through the revision-checked transactional project service; the source view link is duplicated under the destination view. Returns the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Source library\"},\"cell\":{\"type\":\"string\",\"description\":\"Source cell\"},\"name\":{\"type\":\"string\",\"description\":\"Source view\"},\"newName\":{\"type\":\"string\",\"description\":\"New view name\"},\"newLibrary\":{\"type\":\"string\",\"description\":\"Destination library (default: library)\"},\"newCell\":{\"type\":\"string\",\"description\":\"Destination cell (default: cell)\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"cell\",\"name\",\"newName\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.renameView\",\"title\":\"Rename project view\",\
\"description\":\"Rename the view oldName of the cell cell in library library to newName, keeping its identity and kind, through the revision-checked transactional project service, rekeying its view link under the new view name, and return the post-commit project summary at the bumped revision. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Library containing the view\"},\"cell\":{\"type\":\"string\",\"description\":\"Cell containing the view\"},\"oldName\":{\"type\":\"string\",\"description\":\"View to rename\"},\"newName\":{\"type\":\"string\",\"description\":\"New view name\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"cell\",\"oldName\",\"newName\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"project.deleteView\",\"title\":\"Delete project view\",\
\"description\":\"Delete the view name of the cell cell of library library through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. Views are leaves, so no cascade argument exists: deleting an existing view is always allowed, the emptied cell remains, and its view link is dropped. Requires expectedRevision; a stale revision is a named execution error and nothing is written.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Library containing the view\"},\"cell\":{\"type\":\"string\",\"description\":\"Cell containing the view\"},\"name\":{\"type\":\"string\",\"description\":\"View to delete\"},\"expectedRevision\":{\"type\":\"integer\",\"description\":\"Expected current project revision\"}},\"required\":[\"library\",\"cell\",\"name\",\"expectedRevision\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":true,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"library.attachTechnology\",\"title\":\"Attach technology to library\",\
\"description\":\"Record the stored technology name as the technology of the project library library in the per-library assignment registry (.icstudio/library-technology.json) and return {library,technology}; with the optional cell argument it instead records the per-cell rung for that cell and returns {library,cell,technology}, the cell rung outranking the library rung in the layout.route and drc.run effective-technology precedence (sidecar > cell > library > workspace) while leaving the library rung untouched. The library (and the cell, when given) is validated in the authoritative project snapshot and the technology in the technology store before anything is written; an unknown library, cell, or technology is a named error and leaves the registry untouched. Attaching replaces any previous assignment of the addressed rung and bumps no project revision.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Project library name\"},\"cell\":{\"type\":\"string\",\"description\":\"Optional cell name: attach the per-cell rung for this cell instead of the library rung\"},\"name\":{\"type\":\"string\",\"description\":\"Stored technology name to assign to the library (or cell)\"}},\"required\":[\"library\",\"name\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":false,\"openWorldHint\":false}},\
{\"name\":\"library.detachTechnology\",\"title\":\"Detach technology from library\",\
\"description\":\"Clear the per-library technology assignment of the project library library from the per-library assignment registry (.icstudio/library-technology.json) and return {library,technology:null}; with the optional cell argument only that cell's rung assignment is cleared (returning {library,cell,technology:null} and leaving the library rung untouched, so the cell falls back to it in the sidecar > cell > library > workspace effective-technology precedence). Idempotent: a library (or cell) with no assignment succeeds unchanged, but an unknown library (or cell) is a named error and leaves the registry untouched. No project revision is bumped.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Project library name\"},\"cell\":{\"type\":\"string\",\"description\":\"Optional cell name: address the per-cell rung for this cell instead of the library rung\"}},\"required\":[\"library\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":false,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}},\
{\"name\":\"library.attachedTechnology\",\"title\":\"Show library technology\",\
\"description\":\"Return {library,technology,exists} for the project library library from the per-library assignment registry (.icstudio/library-technology.json): technology is the assigned stored technology name, or null when the library has no assignment, and exists is whether the technology store currently lists that name (false when nothing is assigned or the named technology is no longer stored); with the optional cell argument it instead echoes the cell rung entry {library,cell,technology,exists} for that cell (the cell rung outranks the library rung in the sidecar > cell > library > workspace effective-technology precedence, but this read reports exactly the addressed rung). An unknown library (or cell, when given) is a named error.\",\
\"inputSchema\":{\"type\":\"object\",\"properties\":{\"library\":{\"type\":\"string\",\"description\":\"Project library name\"},\"cell\":{\"type\":\"string\",\"description\":\"Optional cell name: address the per-cell rung for this cell instead of the library rung\"}},\"required\":[\"library\"],\"additionalProperties\":false},\
\"annotations\":{\"readOnlyHint\":true,\"destructiveHint\":false,\"idempotentHint\":true,\"openWorldHint\":false}}\
]}";

const PROMPTS: &str = "{\"prompts\":[\
{\"name\":\"icstudio.m0.status\",\"title\":\"Review ICStudio programme status\",\
\"description\":\"Evaluate capability evidence without overstating implementation.\",\"arguments\":[]},\
{\"name\":\"icstudio.project.review\",\"title\":\"Review active project hierarchy\",\
\"description\":\"Inspect the bounded revision-addressed project summary.\",\"arguments\":[]},\
{\"name\":\"icstudio.recipe.inverter\",\"title\":\"Characterize an inverter with guards\",\
\"description\":\"Guided inspect, dry-run, revision-checked commit, simulate, and optional DRC flow with per-step provenance.\",\"arguments\":[]}\
]}";

const PROMPT_STATUS: &str = "{\"description\":\"Evidence-first milestone review\",\
\"messages\":[{\"role\":\"user\",\"content\":{\"type\":\"text\",\"text\":\"Read icstudio://status, call \
capability.report, identify unverified claims, and report the truth score. Do not infer solver or \
editor functionality that is not supported by evidence.\"}}]}";

const PROMPT_PROJECT: &str = "{\"description\":\"Revision-safe project review\",\
\"messages\":[{\"role\":\"user\",\"content\":{\"type\":\"text\",\"text\":\"Call project.inspect and report the \
active project ID, revision, and hierarchy counts. Treat the returned revision as immutable context \
and do not request mutations.\"}}]}";

const PROMPT_INVERTER: &str = "{\"description\":\"Guarded inverter characterization\",\
\"messages\":[{\"role\":\"user\",\"content\":{\"type\":\"text\",\"text\":\"Call agent.recipe with recipe \
'inverter_characterize', the stored inverter schematic, and optionally a stored layout. The recipe inspects \
the schematic, dry-runs a semantic patch without writing, commits it once with the inspected revision as \
the guard, simulates the operating point, and runs DRC when a layout is named. Report every provenance \
entry and stop when ok is false; never retry a failed step with a guessed revision.\"}}]}";

/// MCP stdio gateway.
pub struct McpServer {
    root: PathBuf,
    active_project: Option<PathBuf>,
}

impl McpServer {
    pub fn new(root: PathBuf, active_project: Option<PathBuf>) -> Self {
        McpServer {
            root,
            active_project,
        }
    }

    /// `ICSTUDIO_PROJECT_ROOT`, defaulting to the current directory.
    pub fn project_root_from_environment() -> PathBuf {
        std::env::var_os("ICSTUDIO_PROJECT_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// `ICSTUDIO_ACTIVE_PROJECT`, absent when unset.
    pub fn active_project_from_environment() -> Option<PathBuf> {
        std::env::var_os("ICSTUDIO_ACTIVE_PROJECT").map(PathBuf::from)
    }

    /// Serves requests until the input ends. Notifications produce no response.
    pub fn serve(&self, input: &mut dyn BufRead, output: &mut dyn Write) -> std::io::Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            if input.read_line(&mut line)? == 0 {
                return Ok(());
            }
            if trim(&line).is_empty() {
                continue;
            }
            let request = match JsonRpcRequest::parse(&line) {
                Ok(request) => request,
                Err(message) => {
                    emit(output, &error_response("null", -32600, &message))?;
                    continue;
                }
            };
            let Some(id) = request.id.clone() else {
                continue;
            };
            emit(output, &self.respond(&id, &request))?;
        }
    }

    fn respond(&self, id: &str, request: &JsonRpcRequest) -> String {
        match request.method.as_str() {
            "initialize" => self.initialize(id, &request.params),
            "ping" => success(id, "{}"),
            "resources/list" => self.resources_list(id),
            "resources/read" => self.resources_read(id, &request.params),
            "tools/list" => success(id, TOOLS),
            "tools/call" => self.tools_call(id, &request.params),
            "prompts/list" => success(id, PROMPTS),
            "prompts/get" => self.prompts_get(id, &request.params),
            other => error_response(id, -32601, &format!("method not found: {other}")),
        }
    }

    fn initialize(&self, id: &str, params: &icstudio_platform::Members) -> String {
        let requested = match request::required_string(params, "protocolVersion") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if requested != icstudio_platform::MCP_PROTOCOL_VERSION {
            return error_response(
                id,
                -32602,
                &format!(
                    "unsupported MCP protocol revision {requested}; locked revision is {}",
                    icstudio_platform::MCP_PROTOCOL_VERSION
                ),
            );
        }
        success(
            id,
            &format!(
                "{{\"protocolVersion\":\"{}\",\
\"capabilities\":{{\"resources\":{{\"subscribe\":false,\"listChanged\":false}},\
\"tools\":{{\"listChanged\":false}},\"prompts\":{{\"listChanged\":false}},\"logging\":{{}}}},\
\"serverInfo\":{{\"name\":\"icstudio-mcp\",\"version\":\"0.1.0\"}},\
\"instructions\":\"M1 read-only project gateway. Project mutations and solver execution are not exposed.\"}}",
                icstudio_platform::MCP_PROTOCOL_VERSION
            ),
        )
    }

    fn resources_list(&self, id: &str) -> String {
        let mut resources = vec![resource_entry(
            "icstudio://status",
            "ICStudio programme status",
            "Evidence-backed capability and truth state",
        )];
        if let Some(active) = &self.active_project {
            if let Ok(service) = TransactionalProjectService::open(active) {
                let revision = service.snapshot().revision.0;
                resources.push(resource_entry(
                    &format!("icstudio://project/revision/{revision}"),
                    "Active ICStudio project",
                    &format!("Authoritative project hierarchy summary at revision {revision}"),
                ));
            }
            // M2 extension: result resources are appended after the recorded
            // M1 entries, so the recorded transcript stays a byte-exact prefix.
            resources.push(resource_entry(
                "icstudio://results",
                "Persisted simulation results",
                "Run ids stored under the active project's result database",
            ));
            if let Ok(runs) = ResultStore::list(&results::results_root(active)) {
                for run in runs.iter().take(results::MAX_LISTED_RUNS) {
                    resources.push(resource_entry(
                        &format!("icstudio://result/{run}"),
                        &format!("Simulation result {run}"),
                        "Bounded manifest, signal statistics, and decimated previews",
                    ));
                }
            }
            resources.push(resource_entry(
                "icstudio://drc",
                "Design-rule reports",
                "Run ids stored under the active project's DRC report directory",
            ));
            if let Ok(runs) = drc::list_runs(active) {
                for run in runs.iter().take(drc::MAX_LISTED_RUNS) {
                    resources.push(resource_entry(
                        &format!("icstudio://drc/{run}"),
                        &format!("DRC report {run}"),
                        "Bounded violation summary and first 32 markers",
                    ));
                }
            }
            resources.push(resource_entry(
                "icstudio://lvs",
                "LVS reports",
                "Run ids stored under the active project's LVS report directory",
            ));
            if let Ok(runs) = lvs::list_runs(active) {
                for run in runs.iter().take(lvs::MAX_LISTED_RUNS) {
                    resources.push(resource_entry(
                        &format!("icstudio://lvs/{run}"),
                        &format!("LVS report {run}"),
                        "Bounded match summary and first 16 mismatches",
                    ));
                }
            }
            resources.push(resource_entry(
                "icstudio://pex",
                "Parasitic extraction reports",
                "Run ids stored under the active project's PEX report directory",
            ));
            if let Ok(runs) = pex::list_runs(active) {
                for run in runs.iter().take(pex::MAX_LISTED_RUNS) {
                    resources.push(resource_entry(
                        &format!("icstudio://pex/{run}"),
                        &format!("PEX report {run}"),
                        "Bounded parasitic summary and first 16 nets",
                    ));
                }
            }
            resources.push(resource_entry(
                "icstudio://branches",
                "Project branches",
                "Independent branch snapshots for bounded exploration",
            ));
            resources.push(resource_entry(
                "icstudio://jobs",
                "Job statuses",
                "Bounded status records from the active project's job registry",
            ));
        }
        success(id, &format!("{{\"resources\":[{}]}}", resources.join(",")))
    }

    fn resources_read(&self, id: &str, params: &icstudio_platform::Members) -> String {
        let uri = match request::required_string(params, "uri") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        if uri == "icstudio://status" {
            return self.programme_status(id);
        }
        if uri == "icstudio://project" || uri.starts_with("icstudio://project/revision/") {
            return self.project_resource(id, &uri);
        }
        if uri == "icstudio://results" {
            return self.results_index(id);
        }
        if let Some(run_id) = uri.strip_prefix("icstudio://result/") {
            return self.result_resource(id, run_id);
        }
        if uri == "icstudio://drc" {
            return self.drc_index(id);
        }
        if let Some(run_id) = uri.strip_prefix("icstudio://drc/") {
            return self.drc_resource(id, run_id);
        }
        if uri == "icstudio://lvs" {
            return self.lvs_index(id);
        }
        if let Some(run_id) = uri.strip_prefix("icstudio://lvs/") {
            return self.lvs_resource(id, run_id);
        }
        if uri == "icstudio://pex" {
            return self.pex_index(id);
        }
        if let Some(run_id) = uri.strip_prefix("icstudio://pex/") {
            return self.pex_resource(id, run_id);
        }
        if uri == "icstudio://branches" {
            return self.branches_resource(id);
        }
        if uri == "icstudio://jobs" {
            return self.jobs_resource(id);
        }
        error_response(id, -32002, &format!("unknown resource: {uri}"))
    }

    /// `icstudio://results`: the sorted persisted run ids of the active project.
    fn results_index(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match ResultStore::list(&results::results_root(active)) {
            Ok(runs) => text_resource(id, "icstudio://results", &results::index_json(&runs)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `icstudio://result/{runId}`: one bounded result read.
    fn result_resource(&self, id: &str, run_id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let unknown = || error_response(id, -32002, &format!("unknown result run: {run_id}"));
        if !results::valid_run_id(run_id) {
            return unknown();
        }
        let directory = results::results_root(active).join(run_id);
        if !directory.join(ResultStore::MANIFEST).is_file() {
            return unknown();
        }
        match ResultStore::open(&directory) {
            Ok(stored) => match results::bounded_result_json(&stored) {
                Ok(body) => text_resource(id, &format!("icstudio://result/{run_id}"), &body),
                Err(error) => error_response(id, -32001, &error.to_string()),
            },
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    fn programme_status(&self, id: &str) -> String {
        let capabilities =
            std::fs::read_to_string(self.root.join(icstudio_platform::CAPABILITIES_PATH));
        let truth = std::fs::read_to_string(self.root.join(icstudio_platform::TRUTH_PATH));
        match (capabilities, truth) {
            (Ok(capabilities), Ok(truth)) => {
                let body = format!(
                    "{{\"capabilities\":{},\"truth\":{}}}",
                    capabilities.trim(),
                    truth.trim()
                );
                text_resource(id, "icstudio://status", &body)
            }
            (Err(error), _) | (_, Err(error)) => error_response(id, -32001, &error.to_string()),
        }
    }

    fn project_resource(&self, id: &str, uri: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let service = match TransactionalProjectService::open(active) {
            Ok(service) => service,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let revision = service.snapshot().revision.0;
        let prefix = "icstudio://project/revision/";
        if let Some(requested) = uri.strip_prefix(prefix) {
            let requested_revision = match requested.parse::<u64>() {
                Ok(value) => value,
                Err(_) => {
                    return error_response(
                        id,
                        -32602,
                        &format!(
                            "invalid project revision '{requested}': For input string: \"{requested}\""
                        ),
                    );
                }
            };
            if requested_revision != revision {
                return error_response(
                    id,
                    -32004,
                    &format!(
                        "project revision conflict: requested {requested_revision}, current {revision}"
                    ),
                );
            }
        }
        text_resource(
            id,
            &format!("{prefix}{revision}"),
            &service.snapshot().summary_json(),
        )
    }

    fn tools_call(&self, id: &str, params: &icstudio_platform::Members) -> String {
        let name = match request::required_string(params, "name") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        match name.as_str() {
            "capability.report" => self.capability_tool(id),
            "project.inspect" => self.project_inspect_tool(id),
            "agent.recipe" => {
                let arguments = match tools::tool_arguments(params) {
                    Ok(arguments) => arguments,
                    Err(message) => return error_response(id, -32602, &message),
                };
                recipe::agent_recipe_tool(self, id, &arguments)
            }
            "schematic.create"
            | "schematic.inspect"
            | "schematic.import"
            | "schematic.export"
            | "schematic.patch"
            | "symbol.generate"
            | "simulate"
            | "experiment.corners"
            | "experiment.montecarlo"
            | "experiment.optimize"
            | "experiment.sensitivity"
            | "experiment.yield"
            | "experiment.list"
            | "experiment.show"
            | "experiment.save"
            | "experiment.delete"
            | "experiment.run"
            | "experiment.history"
            | "experiment.check"
            | "drc.run"
            | "lvs.run"
            | "pex.run"
            | "layout.create"
            | "layout.inspect"
            | "layout.patch"
            | "layout.export"
            | "layout.import"
            | "layout.route"
            | "layout.attachTechnology"
            | "layout.detachTechnology"
            | "rf.sparams"
            | "fastspice.report"
            | "digital.simulate"
            | "em.extract"
            | "thermal.solve"
            | "emir.solve"
            | "reliability.solve"
            | "photonics.solve"
            | "pex.field"
            | "em3d.solve"
            | "tapeout.package"
            | "tapeout.verify"
            | "waveform.import_vcd"
            | "waveform.import_fst"
            | "waveform.export_vcd"
            | "waveform.export_fst"
            | "waveform.export"
            | "waveform.stats"
            | "lef.inspect"
            | "lef.emit"
            | "lef.technology"
            | "technology.list"
            | "technology.show"
            | "technology.import"
            | "technology.export"
            | "technology.update"
            | "technology.attached"
            | "technology.attach"
            | "technology.detach"
            | "technology.canonicalize"
            | "pdk.importSymbols"
            | "project.copyLibrary"
            | "project.renameLibrary"
            | "project.deleteLibrary"
            | "project.copyCell"
            | "project.renameCell"
            | "project.deleteCell"
            | "project.copyView"
            | "project.renameView"
            | "project.deleteView"
            | "library.attachTechnology"
            | "library.detachTechnology"
            | "library.attachedTechnology" => {
                let arguments = match tools::tool_arguments(params) {
                    Ok(arguments) => arguments,
                    Err(message) => return error_response(id, -32602, &message),
                };
                match name.as_str() {
                    "schematic.create" => self.schematic_create_tool(id, &arguments),
                    "schematic.inspect" => self.schematic_inspect_tool(id, &arguments),
                    "schematic.import" => self.schematic_import_tool(id, &arguments),
                    "schematic.export" => self.schematic_export_tool(id, &arguments),
                    "schematic.patch" => self.schematic_patch_tool(id, &arguments),
                    "symbol.generate" => self.symbol_generate_tool(id, &arguments),
                    "experiment.corners" => self.experiment_corners_tool(id, &arguments),
                    "experiment.montecarlo" => self.experiment_montecarlo_tool(id, &arguments),
                    "experiment.optimize" => self.experiment_optimize_tool(id, &arguments),
                    "experiment.sensitivity" => self.experiment_sensitivity_tool(id, &arguments),
                    "experiment.yield" => self.experiment_yield_tool(id, &arguments),
                    "experiment.list" => self.experiment_list_tool(id, &arguments),
                    "experiment.show" => self.experiment_show_tool(id, &arguments),
                    "experiment.save" => self.experiment_save_tool(id, &arguments),
                    "experiment.delete" => self.experiment_delete_tool(id, &arguments),
                    "experiment.run" => self.experiment_run_tool(id, &arguments),
                    "experiment.history" => self.experiment_history_tool(id, &arguments),
                    "experiment.check" => self.experiment_check_tool(id, &arguments),
                    "drc.run" => self.drc_run_tool(id, &arguments),
                    "lvs.run" => self.lvs_run_tool(id, &arguments),
                    "pex.run" => self.pex_run_tool(id, &arguments),
                    "layout.create" => self.layout_create_tool(id, &arguments),
                    "layout.inspect" => self.layout_inspect_tool(id, &arguments),
                    "layout.patch" => self.layout_patch_tool(id, &arguments),
                    "layout.export" => self.layout_export_tool(id, &arguments),
                    "layout.import" => self.layout_import_tool(id, &arguments),
                    "layout.route" => self.layout_route_tool(id, &arguments),
                    "layout.attachTechnology" => self.layout_attach_technology_tool(id, &arguments),
                    "layout.detachTechnology" => self.layout_detach_technology_tool(id, &arguments),
                    "rf.sparams" => self.rf_sparams_tool(id, &arguments),
                    "fastspice.report" => self.fastspice_report_tool(id, &arguments),
                    "digital.simulate" => self.digital_simulate_tool(id, &arguments),
                    "em.extract" => self.em_extract_tool(id, &arguments),
                    "thermal.solve" => self.thermal_solve_tool(id, &arguments),
                    "emir.solve" => self.emir_solve_tool(id, &arguments),
                    "reliability.solve" => self.reliability_solve_tool(id, &arguments),
                    "photonics.solve" => self.photonics_solve_tool(id, &arguments),
                    "pex.field" => self.pex_field_tool(id, &arguments),
                    "em3d.solve" => self.em3d_solve_tool(id, &arguments),
                    "tapeout.package" => self.tapeout_package_tool(id, &arguments),
                    "tapeout.verify" => self.tapeout_verify_tool(id, &arguments),
                    "waveform.import_vcd" => self.waveform_import_vcd_tool(id, &arguments),
                    "waveform.import_fst" => self.waveform_import_fst_tool(id, &arguments),
                    "waveform.export_vcd" => self.waveform_export_vcd_tool(id, &arguments),
                    "waveform.export_fst" => self.waveform_export_fst_tool(id, &arguments),
                    "waveform.export" => self.waveform_export_tool(id, &arguments),
                    "waveform.stats" => self.waveform_stats_tool(id, &arguments),
                    "lef.inspect" => self.lef_inspect_tool(id, &arguments),
                    "lef.emit" => self.lef_emit_tool(id, &arguments),
                    "lef.technology" => self.lef_technology_tool(id, &arguments),
                    "technology.list" => self.technology_list_tool(id, &arguments),
                    "technology.show" => self.technology_show_tool(id, &arguments),
                    "technology.import" => self.technology_import_tool(id, &arguments),
                    "technology.export" => self.technology_export_tool(id, &arguments),
                    "technology.update" => self.technology_update_tool(id, &arguments),
                    "technology.attached" => self.technology_attached_tool(id, &arguments),
                    "technology.attach" => self.technology_attach_tool(id, &arguments),
                    "technology.detach" => self.technology_detach_tool(id, &arguments),
                    "technology.canonicalize" => self.technology_canonicalize_tool(id, &arguments),
                    "pdk.importSymbols" => self.pdk_import_symbols_tool(id, &arguments),
                    "project.copyLibrary" => self.project_copy_library_tool(id, &arguments),
                    "project.renameLibrary" => self.project_rename_library_tool(id, &arguments),
                    "project.deleteLibrary" => self.project_delete_library_tool(id, &arguments),
                    "project.copyCell" => self.project_copy_cell_tool(id, &arguments),
                    "project.renameCell" => self.project_rename_cell_tool(id, &arguments),
                    "project.deleteCell" => self.project_delete_cell_tool(id, &arguments),
                    "project.copyView" => self.project_copy_view_tool(id, &arguments),
                    "project.renameView" => self.project_rename_view_tool(id, &arguments),
                    "project.deleteView" => self.project_delete_view_tool(id, &arguments),
                    "library.attachTechnology" => {
                        self.library_attach_technology_tool(id, &arguments)
                    }
                    "library.detachTechnology" => {
                        self.library_detach_technology_tool(id, &arguments)
                    }
                    "library.attachedTechnology" => {
                        self.library_attached_technology_tool(id, &arguments)
                    }
                    _ => self.simulate_tool(id, &arguments),
                }
            }
            "branch.create" | "branch.list" | "branch.compare" | "review.package"
            | "job.status" | "job.cancel" => {
                let arguments = match tools::tool_arguments(params) {
                    Ok(arguments) => arguments,
                    Err(message) => return error_response(id, -32602, &message),
                };
                match name.as_str() {
                    "branch.create" => self.branch_create_tool(id, &arguments),
                    "branch.list" => self.branch_list_tool(id),
                    "branch.compare" => self.branch_compare_tool(id, &arguments),
                    "review.package" => self.review_package_tool(id, &arguments),
                    "job.status" => self.job_status_tool(id, &arguments),
                    _ => self.job_cancel_tool(id, &arguments),
                }
            }
            other => error_response(id, -32602, &format!("unknown tool: {other}")),
        }
    }

    fn capability_tool(&self, id: &str) -> String {
        let report = match ProgrammeEvidence::capability_report_markdown(&self.root) {
            Ok(report) => report,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let score = match ProgrammeEvidence::truth_score(&self.root) {
            Ok(score) => score,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        success(
            id,
            &format!(
                "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\
\"structuredContent\":{{\"truthScore\":{score:.2},\"maximumScore\":100,\"milestone\":\"M1\",\"claim\":\"{}\"}},\
\"isError\":false}}",
                escape(&report),
                escape(CLAIM)
            ),
        )
    }

    fn project_inspect_tool(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let service = match TransactionalProjectService::open(active) {
            Ok(service) => service,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let summary = service.snapshot().summary_json();
        success(
            id,
            &format!(
                "{{\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"structuredContent\":{summary},\"isError\":false}}",
                escape(&summary)
            ),
        )
    }

    fn prompts_get(&self, id: &str, params: &icstudio_platform::Members) -> String {
        let name = match request::required_string(params, "name") {
            Ok(value) => value,
            Err(message) => return error_response(id, -32602, &message),
        };
        match name.as_str() {
            "icstudio.m0.status" => success(id, PROMPT_STATUS),
            "icstudio.project.review" => success(id, PROMPT_PROJECT),
            "icstudio.recipe.inverter" => success(id, PROMPT_INVERTER),
            other => error_response(id, -32602, &format!("unknown prompt: {other}")),
        }
    }
}

/// One JSON entry of a `resources/list` result.
fn resource_entry(uri: &str, name: &str, description: &str) -> String {
    format!(
        "{{\"uri\":\"{}\",\"name\":\"{}\",\"description\":\"{}\",\"mimeType\":\"application/json\"}}",
        escape(uri),
        escape(name),
        escape(description)
    )
}

fn text_resource(id: &str, uri: &str, body: &str) -> String {
    success(
        id,
        &format!(
            "{{\"contents\":[{{\"uri\":\"{}\",\"mimeType\":\"application/json\",\"text\":\"{}\"}}]}}",
            escape(uri),
            escape(body)
        ),
    )
}

fn success(id: &str, result: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}")
}

fn error_response(id: &str, code: i32, message: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"error\":{{\"code\":{code},\"message\":\"{}\"}}}}",
        escape(message)
    )
}

fn emit(output: &mut dyn Write, response: &str) -> std::io::Result<()> {
    writeln!(output, "{response}")?;
    output.flush()
}

/// Stdio entry point; configured by the `ICSTUDIO_*` environment variables.
pub fn main_entry() -> std::io::Result<()> {
    let server = McpServer::new(
        McpServer::project_root_from_environment(),
        McpServer::active_project_from_environment(),
    );
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    server.serve(&mut input, &mut output)
}
