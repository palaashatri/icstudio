# ICStudio MCP surface

The Model Context Protocol (MCP) gateway is `icstudio-mcp`: a newline-delimited
JSON-RPC 2.0 server over stdio that exposes the same project services as the
CLI and the desktop workbench. It never parses project files itself; every
project read goes through `TransactionalProjectService` and every project write
through the revision-checked stores (`rust/icstudio-mcp/src/lib.rs` module
documentation).

This document is the reference for the surface as implemented. The locked
protocol revision is **`2025-11-25`** (`icstudio_platform::MCP_PROTOCOL_VERSION`,
`rust/icstudio-platform/src/evidence.rs`; `toolchains/mcp.lock`). ICStudio is
pre-alpha: this is a working reference surface, not a certified MCP
implementation, and cross-host interoperability is not claimed (no second MCP
host binary is installed in the validation environment).

- Source: `rust/icstudio-mcp/src/` (`lib.rs`, `tools.rs`, `recipe.rs`,
  `results.rs`, `drc.rs`, `lvs.rs`, `pex.rs`, `layout.rs`, `collaboration.rs`,
  `jobs.rs`, and the solver modules).
- Recorded evidence: `.project/validation/mcp-audit.toml` (44/44 cases),
  `rust/oracle/mcp/requests.jsonl` and `responses.jsonl`.
- Envelope: `.project/validation/accuracy-envelopes.toml`, engine `mcp`.

---

## 1. Running the gateway

```bash
cd rust
cargo run -p icstudio-mcp            # debug build
cargo build -p icstudio-mcp          # binary at rust/target/debug/icstudio-mcp
```

Environment variables (read in `McpServer::project_root_from_environment` and
`active_project_from_environment`, `rust/icstudio-mcp/src/lib.rs`):

| Variable | Meaning | Default |
|---|---|---|
| `ICSTUDIO_PROJECT_ROOT` | Root used by `capability.report` and `icstudio://status` to find `.project/capabilities.json` and `.project/truth.json` | `.` (current directory) |
| `ICSTUDIO_ACTIVE_PROJECT` | Path of the project every project-reading or project-writing tool operates on | unset |

Without `ICSTUDIO_ACTIVE_PROJECT`, project tools and resources answer
`-32003` ("ICSTUDIO_ACTIVE_PROJECT is not configured"). `capability.report`,
`icstudio://status`, `digital.simulate`, and non-persisting `photonics.solve` /
`em3d.solve` calls do not need it.

The wire format is one JSON object per line (LF or CRLF; blank lines are
ignored). There is no `Content-Length` framing. Notifications (requests without
an `id`) are accepted and produce no response.

## 2. Host setup

The examples below use the absolute path of a built binary. Any MCP host that
speaks stdio works the same way: launch `icstudio-mcp`, send newline-delimited
JSON-RPC.

### Claude Desktop

`claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "icstudio": {
      "command": "/absolute/path/to/rust/target/debug/icstudio-mcp",
      "args": [],
      "env": {
        "ICSTUDIO_PROJECT_ROOT": "/absolute/path/to/icstudio",
        "ICSTUDIO_ACTIVE_PROJECT": "/absolute/path/to/demo.icstudio"
      }
    }
  }
}
```

### VS Code style

`.vscode/mcp.json`:

```json
{
  "servers": {
    "icstudio": {
      "type": "stdio",
      "command": "/absolute/path/to/rust/target/debug/icstudio-mcp",
      "args": [],
      "env": {
        "ICSTUDIO_PROJECT_ROOT": "/absolute/path/to/icstudio",
        "ICSTUDIO_ACTIVE_PROJECT": "/absolute/path/to/demo.icstudio"
      }
    }
  }
}
```

### Generic JSON-RPC over stdio

```bash
printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"manual","version":"0.1"}}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
  | ICSTUDIO_PROJECT_ROOT=. ICSTUDIO_ACTIVE_PROJECT=./demo.icstudio \
      ./rust/target/debug/icstudio-mcp
```

The first response negotiates `{"protocolVersion":"2025-11-25", ...}`. A
different `protocolVersion` is refused with `-32602`. The handshake advertises
`resources` (`subscribe: false`, `listChanged: false`), `tools`
(`listChanged: false`), `prompts` (`listChanged: false`), and `logging`. The
handshake's `instructions` field still carries the M1 description ("M1
read-only project gateway. Project mutations and solver execution are not
exposed.") even though the tool list now includes M2-M7 tools; the tool list
and its annotations are the authoritative description of what is exposed.

## 3. Protocol methods and error codes

Handled in `McpServer::respond` (`rust/icstudio-mcp/src/lib.rs`):

| Method | Behaviour |
|---|---|
| `initialize` | Requires `protocolVersion`; must equal `2025-11-25` |
| `ping` | Returns `{}` |
| `resources/list` | Lists `icstudio://status`, plus project resources when an active project is configured and openable |
| `resources/read` | Reads one resource by `uri` |
| `tools/list` | Returns the 82 tool definitions with input schemas and annotations |
| `tools/call` | Dispatches one tool by `name` and `arguments` |
| `prompts/list` | Returns the 3 prompt definitions |
| `prompts/get` | Returns one prompt by `name` |

Anything else is `-32601` ("method not found").

| Code | Meaning |
|---|---|
| `-32600` | Invalid request: malformed JSON, duplicate top-level field, unsupported top-level field, id that is not a string/integer, or `jsonrpc` not `"2.0"` (malformed lines answer with `id: null`) |
| `-32601` | Unknown method |
| `-32602` | Invalid parameters: unknown tool or prompt, missing/ill-typed argument, invalid revision text, or an engine-rejected request |
| `-32001` | Engine, storage, or project I/O failure; also a failed first recipe step |
| `-32002` | Unknown resource, result/DRC/LVS/PEX run, branch, job, or review package |
| `-32003` | `ICSTUDIO_ACTIVE_PROJECT` is not configured |
| `-32004` | Revision conflict: stale `icstudio://project/revision/{n}` read, or a stale patch commit (`schematic.patch`, `layout.patch`, guarded recipe) |

The gateway does not emit the JSON-RPC `-32700` parse-error code: a line that
cannot be parsed is answered as `-32600`. There is no line-length cap; memory is
proportional to the largest input line (documented in the `mcp` accuracy
envelope).

## 4. Permission and consent model

Every tool declares `readOnlyHint`, `destructiveHint`, `idempotentHint`, and
`openWorldHint` in its input schema. The defaults are read-only; the
mutating tools are exactly the 47 with `readOnlyHint: false` in the `TOOLS`
const (`rust/icstudio-mcp/src/lib.rs`); §5 marks each tool's hint (`false` =
mutating). Category-wise, by name prefix: project (9)
`project.copyLibrary`, `project.renameLibrary`, `project.deleteLibrary`,
`project.copyCell`, `project.renameCell`, `project.deleteCell`,
`project.copyView`, `project.renameView`, `project.deleteView`; layout (7)
`layout.create`, `layout.patch`, `layout.export`, `layout.import`,
`layout.route`, `layout.attachTechnology`, `layout.detachTechnology`;
technology (6) `technology.import`, `technology.export`,
`technology.update`, `technology.attach`, `technology.detach`,
`technology.canonicalize`; schematic (4) `schematic.create`,
`schematic.patch`, `schematic.import`, `schematic.export`; experiment (8)
`experiment.save`, `experiment.delete`, `experiment.corners`,
`experiment.montecarlo`, `experiment.yield`, `experiment.optimize`,
`experiment.sensitivity`, `experiment.run` (the run family appends a
history line on every completed run); library (2)
`library.attachTechnology`, `library.detachTechnology`; and one each:
`agent.recipe`, `branch.create`, `job.cancel`, `review.package`,
`pdk.importSymbols`, `symbol.generate`, `lef.emit`, `tapeout.package`,
`waveform.export`, `waveform.export_vcd`, `waveform.export_fst` (the
waveform exports and tapeout packaging write/truncate their destination
file unconditionally).

Rules enforced by the gateway and the stores (mcp-audit `[permission_model]`):

- **Active project.** Every tool that reads or writes project state requires
  `ICSTUDIO_ACTIVE_PROJECT`; without it the answer is `-32003`.
- **Revision guards.** `schematic.patch` and `layout.patch` require an explicit
  `expectedRevision`; a missing value is `-32602`, a stale one `-32004`. The
  guarded recipe commits with the revision it just inspected and verifies the
  store moved to exactly `R + 1`.
- **Path containment.** Some tools accept a filesystem path, validated as
  project-relative: `waveform.import_fst` (`path`), `layout.export`
  (`path`), and `simulate` (`netlist`, project-relative; likewise
  `verilogA`/`pdkRegistry`). The actual rule (`validate_fst_path`,
  `rust/icstudio-mcp/src/tools.rs:7410`; `validate_layout_path`,
  `rust/icstudio-mcp/src/layout.rs:388`; `validate_netlist_path`,
  `rust/icstudio-mcp/src/tools.rs:7060`) is: non-empty; relative to the
  active project (`path.is_absolute()`, or a `Prefix`/`RootDir` component,
  is rejected); no `..` (`ParentDir`) component — it "escapes the active
  project"; and at least one `Normal` component (it must name a file or
  directory under the active project). CurDir (`.`) components are skipped.
  Absolute or `..` paths answer `-32602`. Every other name (schematic,
  layout, branch, review id, job id, result run id) is validated as one safe
  path component by the store it addresses; traversal, absolute paths,
  NULs, and oversized names are rejected. Resource URIs carrying a hostile
  run id are answered `-32002`.
- **Derived writes only.** `persist` options of `simulate`, `drc.run`,
  `lvs.run`, `pex.run`, `thermal.solve`, `emir.solve`, `reliability.solve`,
  `photonics.solve`, `pex.field`, and `em3d.solve` write derived artifacts under
  `<project>/.icstudio/<kind>/` and never project state. They are therefore
  annotated read-only even though they write files.
- **Read-only defaults.** `capability.report`, `project.inspect`,
  `schematic.inspect`, `layout.inspect`, `branch.list`, `branch.compare`,
  `job.status`, and the solver tools do not modify project state.
- **No output is executed.** Tool output is data; the audit embeds hostile
  strings and checks they round-trip exactly without being interpreted.
- **Consent.** The gateway itself does not prompt; the host is the consent
  boundary. Tool titles, annotations, and the `-32003`/`-32004` guards are what
  a host needs to ask for approval. There is no authentication layer on stdio
  (the local-host model); remote/HTTP transport is not implemented.

## 5. Tool catalogue (82 tools)

Every tool answers with MCP `content` (one text block) plus
`structuredContent`, except where noted. Inputs are `arguments` members.

The table below is mechanically regenerated from the `TOOLS` const in
`rust/icstudio-mcp/src/lib.rs` (82 tools: 35 with `readOnlyHint: true` and
47 with `readOnlyHint: false`, the mutating tools in §4), in `TOOLS` order.
`Description` is the first sentence of each tool's `description`. The
`simulate` analyses are op, dc, tran, ac, noise, pss, pss-auto, hb, pac,
pxf, pnoise.

| Tool | readOnlyHint | Description (first sentence) |
|---|---|---|
| `capability.report` | true | Return the evidence-backed capability matrix and conservative truth score.. |
| `project.inspect` | true | Return the same authoritative project and revision summary exposed by the CLI.. |
| `schematic.create` | false | Create a new empty stored schematic and persist it at revision 1.. |
| `schematic.inspect` | true | Return the bounded revision, ports, instances, and parameters of a stored schematic.. |
| `schematic.patch` | false | Apply semantic operations all-or-nothing; dry runs preview the canonical netlist summary.. |
| `simulate` | true | Simulate a stored schematic (by name) or a SPICE netlist file such as the PEX back-annotated netlist (by netlist, a path relative to the active project; mutually exclusive with name) with the native SPICE engine (op, dc, tran, pss, pss-auto, hb, pac, pxf, pnoise, ac, or noise; hb is bounded single-tone harmonic balance over one stimulus period, requiring period (seconds) and harmonics (retained harmonics, 1 to 10); pac is bounded periodic AC, the small-signal sideband response about the HB trajectory at the LO period (or about a PSS trajectory when pacSteps > 0, steps per LO period; 0/absent = HB legacy; core range 4*harmonics+1..20000 enforced at runtime; pulse LO only in PSS mode), requiring period (seconds), harmonics (retained sidebands each way, 1 to 10), startFrequency/stopFrequency (Hz) and points (log-spaced input frequencies, core cap 64), with inputSource optionally naming the probe independent source (absent or empty selects the first independent source); pxf is bounded periodic transfer functions, the multi-probe pac solved in turn for each independent source named in inputSources (required, 1 to 8 distinct non-blank names, no default probe), requiring the same period, harmonics, startFrequency/stopFrequency and points (core cap 64 points per probe), with pxfSteps optionally selecting a PSS trajectory (steps per LO period; 0/absent = HB legacy; core range 4*harmonics+1..20000 enforced at runtime; pulse LO only in PSS mode), at a cost of one shared trajectory (HB, or PSS shooting when pxfSteps > 0) plus probes*points dense LU solves (experiments accept pxfSteps, selecting a PSS trajectory there too); pnoise is bounded periodic noise, the adjoint full cross-term output density (V^2/Hz) about the HB trajectory at the LO period (or about a PSS trajectory when pnoiseSteps > 0, steps per LO period; 0/absent = HB legacy; core range 4*harmonics+1..20000 enforced at runtime; pulse LO only in PSS mode), requiring period (seconds), harmonics (retained sidebands each way, 1 to 10), startFrequency/stopFrequency (Hz) and points (log-spaced output frequencies, core cap 64), with outputNode optionally naming the output node (absent or empty selects the first non-ground node); with inputSource optionally naming the referral probe for the D1 pair referral (SSB-style: the input-referred density divides the output density by \|G(inputSource,conversionSideband)\|^2 at the derived f_in = f_out - conversionSideband*f0; absent, empty, or whitespace-only turns pnoise referral off, no default probe, unlike pac); conversionSideband optionally selecting the signed conversion sideband kappa (default 0, the carrier sideband, when inputSource is present; present without inputSource rejected; \|kappa\| <= harmonics enforced at runtime by the core; experiments measure referral through pnoiseInputSource/pnoiseConversionSideband); white noise plus MOSFET flicker at the NoiseParameters defaults (POST convention, KF=1e-25 representative not process data; resistors included with flicker zero, MOSFET thermal+flicker included, diode shot+thermal included with diode flicker zero, and capacitor/inductor/Verilog-A noise excluded by name; HB-trajectory experiments at the same defaults, PSS-trajectory experiments via pnoiseSteps at the same defaults); solver selects the dense or sparse linear solver, adaptive enables LTE step control for tran, and temperatureCelsius optionally sets the simulation temperature in degrees Celsius converted to kelvin (+273.15) for the spice temperature hook; absent keeps the engine nominal behaviour and the legacy run identity), returning a bounded summary (at most 16 samples and 16 signals with min/max/first/last per signal); persist stores the exact result set under the active project. |
| `drc.run` | true | Compile a text rule deck (or, with rulesFromAttached:true, a generated partial base deck from the layout effective stored technology: per-layout sidecar first, else the per-cell registry assignment for a cell the layout is linked from, else the per-library registry assignment for a library the layout is linked from, else the workspace-attached stored technology) and check a stored layout, returning a bounded violation summary; persist stores the full report under the active project.. |
| `lvs.run` | true | Extract devices and nets from a stored layout with a text extraction deck, compare them with a stored schematic's flattened netlist, and return a bounded match summary; persist stores the full report under the active project.. |
| `pex.run` | true | Extract resistance, ground capacitance, and coupling from a stored layout with a text PEX deck, optionally back-annotating a stored schematic netlist, and return a bounded summary; persist stores the full report and annotated SPICE text under the active project.. |
| `layout.create` | false | Create a new empty stored layout with one top cell and persist it at revision 1; top defaults to the layout name and dbu defaults to 1e-9.. |
| `layout.inspect` | true | Return the bounded revision, top cell, per-cell shape and instance counts, and layers of a stored layout.. |
| `layout.patch` | false | Apply rectangle add, shape remove, and shape move operations all-or-nothing through the revision-checked layout store; dry runs preview the next revision without writing.. |
| `agent.recipe` | false | Execute a fixed, guarded multi-step workflow over the active project with per-step provenance. |
| `rf.sparams` | true | Solve a stored schematic at its operating point and return bounded two-port S-parameters (magnitudes at up to 16 sampled frequencies) with reciprocity and unitarity worst-case metrics.. |
| `fastspice.report` | true | Partition a stored schematic, group repeated instances, run a partitioned operating point, and return a bounded FastSPICE accuracy report (counts, convergence, and at most 16 block summaries).. |
| `digital.simulate` | true | Parse an inline four-state gate netlist, run the event-driven simulator (inertial delay, DFF), and return a bounded transition summary: at most 16 nets with at most 32 transitions each, plus truncation flags.. |
| `em.extract` | true | Extract a bounded capacitance matrix from a stored layout with either the 2.5D electrostatic finite-difference solver or the planar method of moments, and return at most 16 conductors, a 16x16 matrix with six significant digits, the smallest eigenvalue, and a passivity flag.. |
| `branch.create` | false | Copy the active project's authoritative snapshot into an independent branch for bounded multi-agent exploration.. |
| `branch.list` | true | Return the sorted branch names with their snapshot revisions, bounded to 64 entries.. |
| `branch.compare` | true | Return the semantic project diff (added and removed libraries, cells, and views) from branch a to branch b.. |
| `review.package` | false | Write a deterministic review package (manifest, project diff, branch summaries, FNV-1a-64 content hash) under the active project and return the canonical manifest.. |
| `job.status` | true | Read one job's bounded status record from the active project's job registry.. |
| `job.cancel` | false | Mark a job cancelled unless it is already done; returns the resulting state and whether it was cancelled.. |
| `thermal.solve` | true | Map a stored layout's flattened shapes to planar heat sources (power density times area) on a layered stack, solve steady or transient heat conduction with the finite-volume thermal solver, and return a bounded summary (max temperature and rise, node count, residual, at most 16 sampled time points and 16 sampled source regions); persist stores the full result under the active project.. |
| `emir.solve` | true | Extract the resistive network of a stored layout, solve static IR drop for one net with an ideal supply pad and a load current, and return a bounded summary (max IR drop, worst electromigration ratio, at most 32 violated branches and 64 sampled nodes, dissipated power, residual); persist stores the full result under the active project.. |
| `reliability.solve` | true | Drive HCI and BTI aging from the layout EM/IR branch currents and thermal temperature (or a supplied temperature or mission profile), and return a bounded summary: at most 16 sampled devices, the worst threshold shift and lifetime over all devices, HCI and BTI damage fractions, and the maximum temperature; persist stores the full result under the active project.. |
| `photonics.solve` | true | Solve a slab waveguide eigenmode, a microring, or a Mach-Zehnder compact model and return a bounded summary: at most 16 slab modes, 16 resonances, and 32 transmission samples with six significant digits; persist stores the full JSON under the active project.. |
| `pex.field` | true | Build a 3D tensor mesh over a stored layout's flattened shapes with a dielectric stack derived from the layer heights (uniform vacuum default), solve the finite-difference electrostatic field, reduce it passivity-aware, and return a bounded summary: at most 16 conductors, a 16x16 capacitance matrix with six significant digits, at most 8 dominant eigenvalues, passivity, and the worst PCG iterations/residual; persist stores the full JSON under the active project.. |
| `em3d.solve` | true | Run a bounded 3D Yee-grid FDTD reference simulation on a uniform vacuum box with PEC walls: a soft Gaussian-pulse point source on one E component, point probes recording E/H series, DFT wave impedance at requested frequencies, and resonance peak detection from the probe spectrum. |
| `tapeout.package` | false | Collect the stored layout GDSII, the schematic netlist, the latest DRC/LVS/PEX/EM/thermal/reliability reports, and the model versions into a deterministic, atomically staged package under <activeProject>/.icstudio/tapeout/<design> with a SHA-256 manifest and a README checklist; returns the design name and file count.. |
| `tapeout.verify` | true | Re-hash every packaged file, reject unlisted files and missing required kinds, require a zero-violation DRC report and a matched LVS report, and require the GDSII to round-trip through the layout reader; returns the bounded gate summary {design, files, allHashesMatch, drcClean, lvsMatched, gdsRoundTrip, ready, reasons}.. |
| `waveform.import_vcd` | true | Read a bounded VCD file relative to the active project (absolute paths and '..' are rejected), parse it with the bounded VCD reader (x/z become NaN), and return the same bounded summary as a result read: at most 16 signals with at most 256 preview points each; persist stores the exact result set under <activeProject>/.icstudio/results/<runId> and returns persistedRun.. |
| `waveform.import_fst` | true | Read a bounded FST file relative to the active project (absolute paths and '..' are rejected), parse it with the bounded FST reader (big-endian TLV blocks, zlib hierarchy/geometry, FST_BL_VCDATA/FST_BL_VCDATA_DYN_ALIAS2 value-change blocks; unsupported DYN_ALIAS/LZ4/wrapper/fastlz/lz4-pack and real/string/sparse-array variable types fail the whole read, timescale exponents are not applied so times stay in file units, values map like VCD with x/z and other IEEE-1164 letters as NaN, at most 256 signals and 1000000 changes/samples; not yet validated against real GTKWave files), and return the same bounded summary as a result read: at most 16 signals with at most 256 preview points each; persist stores the exact result set under <activeProject>/.icstudio/results/<runId> and returns persistedRun.. |
| `waveform.export_vcd` | false | Export a persisted result run as a one-bit VCD file at a project-relative .vcd path (absolute paths and '..' are rejected): each sample digitizes to 1 at or above threshold (default: the per-signal midpoint of finite min/max; NaN becomes x) and times are the signal axis values in VCD timescale units, not converted to seconds. |
| `waveform.export_fst` | false | Export a persisted result run as a bounded-subset FST file at a project-relative .fst path (absolute paths and '..' are rejected). |
| `waveform.export` | false | Export a persisted result run at a project-relative output path (absolute paths and '..' are rejected) as CSV (header row plus one row per axis point of the first signal, other signals resampled onto it by linear interpolation when their axes differ, NaN as an empty field) or as a PNG waveform raster (1px traces over a light background, width/height in pixels, default 800x600, at most 4096 each). |
| `waveform.stats` | true | Compute per-signal statistics of a persisted result run over each signal's stored values (count, mean, sample standard deviation, min, max, and nearest-rank p05/p50/p95), mirroring the CLI results stats command. |
| `layout.export` | false | Export a stored layout to a project-relative file (absolute paths and '..' are rejected) as OASIS, GDSII or DEF, creating parent directories and truncating/replacing any existing file. |
| `layout.import` | false | Read a project-relative OASIS, GDSII or DEF file (absolute paths and '..' are rejected; for format def the LEF library resolves explicit lef first, then the workspace-attached stored technology (.icstudio/workspace.json attachedTechnology) when no lef is given, and with neither it is an error; lef is rejected for oasis\|gds and those formats never consult the attachment; a DEF import that uses the workspace-attached fallback records that technology in the new layout's per-layout sidecar, while an explicit lef import never sets it), rename the parsed layout to name (the top cell is unchanged; for DEF the top stays the DEF design name), validate it, and store it at revision 1, refusing to clobber an existing layout of the same name. |
| `layout.route` | false | Route one named net (net) or every associated candidate net (all:true; exactly one of net and all is required) of a stored schematic against a stored layout with the project maze router, appending the segments to the layout's top cell as exactly one revision. |
| `layout.attachTechnology` | false | Record the stored technology name as the per-layout technology of the stored layout (write its .tech sidecar) and return {layout,technology}. |
| `layout.detachTechnology` | false | Clear the per-layout technology sidecar of the stored layout and return {layout,technology:null}, so the layout falls back to the per-cell registry assignment, then the per-library registry assignment, then the workspace-attached stored technology (then none) in the effective-technology precedence for layout.route and drc.run with rulesFromAttached:true (per-layout sidecar first). |
| `schematic.import` | false | Read a project-relative CDL or Spectre netlist file (absolute paths and '..' are rejected), convert every circuit to a stored schematic and save each at revision 1, refusing to write anything if any destination name already exists. |
| `schematic.export` | false | Export a stored schematic, flattened (subcircuit boundaries lost, schematic parameters substituted into the generated devices, no graphical data carried), to a project-relative CDL or Spectre file, creating parent directories and truncating/replacing any existing file. |
| `symbol.generate` | false | Generate a symbol for a stored schematic from its ports (one pin per port, in declaration order, each pin's direction the port's effective direction) and store it as a symbol artifact under the active project (.icstudio/symbols/<schematic>.icsym), mirroring the CLI symbol generate semantics. |
| `lef.inspect` | true | Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and return the same bounded summary as the CLI lef inspect: version, busbitchars, dividerchar, dbuPerMicron, layerCount and at most 64 layers, viaCount and at most 64 vias, and macroCount and at most 64 macros, with exact counts.. |
| `lef.emit` | false | Read and parse a project-relative LEF library file (absolute paths and '..' are rejected), serialize it with the LEF writer before writing anything, and write it to a project-relative output path (absolute paths and '..' are rejected), creating parent directories and truncating/replacing any existing file. |
| `lef.technology` | true | Read and parse a project-relative LEF library file (absolute paths and '..' are rejected), convert it in memory to the local lefdef Technology view (not icstudio_pdk::Technology), and return the same bounded summary as the CLI lef technology: name (default 'lef'), dbuPerMicron, layerCount and at most 64 layers with name, purpose, gdsLayer, gdsDatatype and type, with exact counts. |
| `technology.list` | true | Return the sorted names of the technologies stored under the active project (.icstudio/technology/<name>.lef) as {technologies:[{name}...]}. |
| `technology.show` | true | Open the stored technology name under the active project and return the same bounded summary as lef.inspect (version, busbitchars, dividerchar, dbuPerMicron, layerCount and at most 64 layers, viaCount and at most 64 vias, and macroCount and at most 64 macros, with exact counts); an unknown name is a named error. |
| `technology.import` | false | Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and store it as a new technology name under the active project (.icstudio/technology/<name>.lef), create-only: an existing technology of the same name is refused and nothing is written. |
| `technology.export` | false | Open the stored technology name under the active project, serialize it with the LEF writer before writing anything, and write it to a project-relative output path (absolute paths and '..' are rejected), creating parent directories and truncating/replacing any existing file. |
| `technology.update` | false | Read and parse a project-relative LEF library file (absolute paths and '..' are rejected) and replace the stored technology name under the active project (.icstudio/technology/<name>.lef) only when its current revision equals expectedRevision, bumping the revision by one; a stale or zero expectedRevision is a revision-conflict error and nothing is written, and an unknown name is a named error. |
| `technology.attached` | true | Return the stored-technology name recorded as attached for the active project workspace session (.icstudio/workspace.json attachedTechnology) as {attached,exists}: attached is that name, or null when nothing is attached (a missing workspace file, or an absent, null, or blank attachedTechnology), and exists is whether the technology store lists that name (false when nothing is attached or the named technology is no longer stored). |
| `technology.attach` | false | Record the stored technology name as attached in the active project workspace session (.icstudio/workspace.json attachedTechnology), preserving every other session key and creating a minimal GUI-shaped session file when none exists yet; an unknown name is a named error and the workspace file is untouched. |
| `technology.detach` | false | Clear the attached technology in the active project workspace session (.icstudio/workspace.json attachedTechnology), writing the GUI detached representation (the key present with an explicit null) and preserving every other session key. |
| `technology.canonicalize` | false | Open the stored technology name under the active project (.icstudio/technology/<name>.lef), convert it through the LEF technology view and the canonical icstudio_pdk Technology bridge, serialize it with the PDK codec, and write the sibling <name>.ictech in the same technology-store directory (the path layout.route derives for its canonical rung). |
| `pdk.importSymbols` | false | Import generated device symbols for every device in a PDK pack into the active project's symbol store (.icstudio/symbols/<device>.icsym) through the same core import the CLI uses, returning {imported:[...],skipped:[...]} with imported the newly imported device names and skipped the input device names not newly imported (identical existing symbols are skipped unchanged; a conflicting existing symbol or a generation failure aborts with a named error and nothing written). |
| `experiment.corners` | false | Sweep one declared schematic parameter of a stored schematic over 1 to 64 literal string values: for each value, in input order, an in-memory overridden copy is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured corner is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. |
| `experiment.montecarlo` | false | Draw deterministic Monte Carlo samples for a stored schematic: for each sample, in draw order, an in-memory copy with every varied parameter overridden by its drawn value (absolute base units, formatted with Display and no suffix scaling, so uniform 1000 to 3000 for a resistor is ohms) is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured sample is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. |
| `experiment.optimize` | false | Minimize the squared error between the operating-point voltage of a measure node and a target over one or more bounded declared schematic parameters of a stored schematic, using projected steepest descent with an Armijo backtracking line search in normalized unit-box coordinates u = (actual - low) / (high - low) with bounds (0, 1). |
| `experiment.sensitivity` | false | Compute the relative sensitivity d(output)/d(parameter) * parameter / output of the operating-point voltage of a measure node with respect to 1 to 64 declared schematic parameters of a stored schematic, at their declared nominal values parsed as SPICE literals (so 1k is 1000). |
| `experiment.yield` | false | Estimate the yield of a stored schematic over deterministic Monte Carlo samples: for each sample, in draw order, an in-memory copy with every varied parameter overridden by its drawn value (absolute base units, formatted with Display and no suffix scaling, so uniform 1000 to 3000 for a resistor is ohms) is flattened over the project library and run at an operating point (moderate accuracy, dense solver; the measure is taken from a first non-persisted run and, when persist is true, only a successfully measured sample is re-run persisted under <activeProject>/.icstudio/results, and the stored schematic is unchanged), and the voltage of the measure node is read. |
| `experiment.list` | true | Return the saved experiment setups stored under the active project (.icstudio/experiments/<name>.json) as {experiments:[{name,kind}...]}, sorted by name, with each kind read from its stored document. |
| `experiment.show` | true | Open the saved experiment setup name under the active project and return its stored document {kind,spec:{...}} as canonical JSON (object keys sorted, number source text preserved). |
| `experiment.save` | false | Store a new saved experiment setup under the active project (.icstudio/experiments/<name>.json), create-only: an existing setup of the same name is refused and nothing is written. |
| `experiment.delete` | false | Remove the saved experiment setup name from under the active project (.icstudio/experiments/<name>.json) and return {name,deleted:true}; an unknown name is a named error. |
| `experiment.run` | false | Load the saved experiment setup name under the active project, shallow-validate it exactly as a save, and execute it through the corresponding experiment tool (corners, montecarlo, optimize, sensitivity, or yield) with its stored per-kind arguments, returning that tool's structured result unchanged. |
| `experiment.history` | true | Return the experiment run-history records stored under the active project (.icstudio/experiments/history.jsonl) as {entries,total,shown}, in log order, mirroring the CLI experiment history command: entries are the stored records, total is the exact number matching the filters, and shown is the number actually returned. |
| `experiment.check` | true | Evaluate the experiment run-history records stored under the active project (.icstudio/experiments/history.jsonl) against caller-supplied spec bounds, mirroring the CLI experiment check command, and return {total,evaluated,passed,failed,skipped,entries:[{seq,kind,schematic,status,reason}...]} with entries in seq order and every matching entry shown (no cap). |
| `project.copyLibrary` | false | Copy the library source to newName (re-deriving every id below it) through the revision-checked transactional project service, duplicating its view links and library-technology assignment under the new name, and return the post-commit project summary at the bumped revision. |
| `project.renameLibrary` | false | Rename the library oldName to newName, keeping its identity and every id below it, through the revision-checked transactional project service, rekeying its view links and library-technology assignment to the new name, and return the post-commit project summary at the bumped revision. |
| `project.deleteLibrary` | false | Delete the library name through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. |
| `project.copyCell` | false | Copy the cell cell of library library to newCell in newLibrary (default: library itself), re-deriving the cell and view ids, through the revision-checked transactional project service; the source cell view links are duplicated under the destination cell. |
| `project.renameCell` | false | Rename the cell oldName in library library to newName, keeping its identity and every view id below it, through the revision-checked transactional project service, rekeying its view links under the new cell name, and return the post-commit project summary at the bumped revision. |
| `project.deleteCell` | false | Delete the cell cell of library library through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. |
| `project.copyView` | false | Copy the view name of the cell cell of library library to newName in newCell of newLibrary (each destination defaulting to its source: newLibrary defaults to library and newCell defaults to cell), re-deriving the view id and preserving its kind, through the revision-checked transactional project service; the source view link is duplicated under the destination view. |
| `project.renameView` | false | Rename the view oldName of the cell cell in library library to newName, keeping its identity and kind, through the revision-checked transactional project service, rekeying its view link under the new view name, and return the post-commit project summary at the bumped revision. |
| `project.deleteView` | false | Delete the view name of the cell cell of library library through the revision-checked transactional project service, returning the post-commit project summary at the bumped revision. |
| `library.attachTechnology` | false | Record the stored technology name as the technology of the project library library in the per-library assignment registry (.icstudio/library-technology.json) and return {library,technology}; with the optional cell argument it instead records the per-cell rung for that cell and returns {library,cell,technology}, the cell rung outranking the library rung in the layout.route and drc.run effective-technology precedence (sidecar > cell > library > workspace) while leaving the library rung untouched. |
| `library.detachTechnology` | false | Clear the per-library technology assignment of the project library library from the per-library assignment registry (.icstudio/library-technology.json) and return {library,technology:null}; with the optional cell argument only that cell's rung assignment is cleared (returning {library,cell,technology:null} and leaving the library rung untouched, so the cell falls back to it in the sidecar > cell > library > workspace effective-technology precedence). |
| `library.attachedTechnology` | true | Return {library,technology,exists} for the project library library from the per-library assignment registry (.icstudio/library-technology.json): technology is the assigned stored technology name, or null when the library has no assignment, and exists is whether the technology store currently lists that name (false when nothing is assigned or the named technology is no longer stored); with the optional cell argument it instead echoes the cell rung entry {library,cell,technology,exists} for that cell (the cell rung outranks the library rung in the sidecar > cell > library > workspace effective-technology precedence, but this read reports exactly the addressed rung). |

Notes from the prior catalogue, preserved as prose (not tool rows):

- `schematic.patch` operations (each rejects unknown fields):
  `add_instance` (`name`, `master`, `terminals`; optional `modelOrValue`,
  `parameters`), `remove_instance` (`name`), `add_port`/`remove_port`
  (`name`), `set_parameter`/`remove_parameter` (`name`, and `value` for
  set), `set_instance_parameter` (`instance`, `name`, `value`).
- `layout.patch` operations (each rejects unknown fields):
  `add_rectangle` (`cell`, `layer`, `datatype`, `x`, `y`, `w`, `h`),
  `remove_shape` (`cell`, `index`), `move_shape` (`cell`, `index`, `dx`,
  `dy`). A dry run previews against the current revision; `expectedRevision`
  is enforced only when committing.
- `photonics.solve`: the `slab` parameters are `nCore`, `nClad`, optional
  `nCladLower`/`nCladUpper`, `thicknessUm`, `wavelengthUm`, `polarization`
  (`te`|`tm`); `ring` uses `radiusUm`, `groupIndex`, optional `lossDbPerCm`,
  `couplingKappa`, `centerWavelengthUm`, `spanNm`; `mzi` uses `deltaLUm`,
  `groupIndex`, optional `centerWavelengthUm`, `spanNm`. Unknown parameter
  names are rejected.
- Job states are `queued`, `running`, `done`, `failed`, `cancelled`; listing
  is capped at 32 records (`MAX_LISTED_JOBS`, `rust/icstudio-mcp/src/jobs.rs`).

## 6. Resource catalogue

Listed by `resources/list` in this order (`McpServer::resources_list`):

| URI | Listed when | Payload |
|---|---|---|
| `icstudio://status` | always | `{capabilities, truth}` read from `.project/capabilities.json` and `.project/truth.json` |
| `icstudio://project/revision/{revision}` | active project is configured and opens | Authoritative project summary at that revision |
| `icstudio://results` | active project | `{runIds: [...]}` of persisted simulation results |
| `icstudio://result/{runId}` | one per persisted run, at most 64 | Bounded manifest, summary, signal count, truncation flag, and at most 16 signals with statistics and at most 256 decimated preview points |
| `icstudio://drc` | active project | `{runIds: [...]}` of persisted DRC reports |
| `icstudio://drc/{runId}` | one per persisted run, at most 64 | Bounded violation summary with at most 32 markers |
| `icstudio://lvs` | active project | `{runIds: [...]}` of persisted LVS reports |
| `icstudio://lvs/{runId}` | one per persisted run, at most 64 | Bounded match summary and at most 16 mismatches |
| `icstudio://pex` | active project | `{runIds: [...]}` of persisted PEX reports |
| `icstudio://pex/{runId}` | one per persisted run, at most 64 | Bounded parasitic summary and at most 16 nets |
| `icstudio://branches` | active project | Sorted branches with snapshot revisions (at most 64) |
| `icstudio://jobs` | active project | At most 32 job status records |

`resources/read` additionally accepts `icstudio://project`, which returns the
same summary as the current `icstudio://project/revision/{revision}`. A
revision URI that is not the current revision answers `-32004`; a non-numeric
revision answers `-32602`; an unlisted URI answers `-32002`; a project
resource without an active project answers `-32003`.

Non-finite numbers are rendered as JSON `null` in result resources.

## 7. Prompt catalogue

`prompts/list` returns exactly three prompts (`PROMPTS` in
`rust/icstudio-mcp/src/lib.rs`); `prompts/get` returns one user message.

| Prompt | Title | Message (verbatim) |
|---|---|---|
| `icstudio.m0.status` | Review ICStudio programme status | "Read icstudio://status, call capability.report, identify unverified claims, and report the truth score. Do not infer solver or editor functionality that is not supported by evidence." |
| `icstudio.project.review` | Review active project hierarchy | "Call project.inspect and report the active project ID, revision, and hierarchy counts. Treat the returned revision as immutable context and do not request mutations." |
| `icstudio.recipe.inverter` | Characterize an inverter with guards | "Call agent.recipe with recipe 'inverter_characterize', the stored inverter schematic, and optionally a stored layout. The recipe inspects the schematic, dry-runs a semantic patch without writing, commits it once with the inspected revision as the guard, simulates the operating point, and runs DRC when a layout is named. Report every provenance entry and stop when ok is false; never retry a failed step with a guessed revision." |

## 8. Agent recipe: `inverter_characterize`

Implemented in `rust/icstudio-mcp/src/recipe.rs`; the only recipe name is
`INVERTER_RECIPE = "inverter_characterize"`. A recipe is a small state machine
whose steps call the same tool implementations the MCP surface exposes - there
is no second code path.

| Phase | Tool | What it does | Provenance |
|---|---|---|---|
| `inspect` | `schematic.inspect` | Reads the stored schematic and its revision `R`; snapshots the stored schematic and picks the first instance as the patch target | `{step: "inspect", tool: "schematic.inspect", requestId, revision: R}` |
| `dry_run` | `schematic.patch` | Previews `set_instance_parameter(instance, "w", "2u")` with `dryRun: true`; re-opens the store and proves it is byte-identical to the snapshot | `{step: "dry_run", tool: "schematic.patch", requestId, revision: R}` |
| `commit` | `schematic.patch` | Applies the same patch with `expectedRevision: R`; requires the store to land at exactly `R + 1` | `{step: "commit", tool: "schematic.patch", requestId, revision: R+1}` |
| `simulate` | `simulate` | Operating point (`analysis: "op"`) with `persist: true` | `{step: "simulate", tool: "simulate", requestId, revision, runId?}` |
| `drc` | `drc.run` | Only when a layout was named: structural baseline deck (`sky130_style` layer map), `persist: true` | `{step: "drc", tool: "drc.run", requestId, revision, violations, runId?}` |

Semantics:

- The dry run is a real no-write proof, not just a preview: if the stored
  schematic changed between inspect and dry run, the recipe aborts with
  `-32004`.
- The single mutation is the atomic revision-checked commit. On any failure the
  recipe stops (`ok: false`, `phase: done`); later steps never run.
- The result is `{recipe, steps, finalRevision, ok}`. `finalRevision` is
  refreshed from the store after a failure.
- `requestId` values are `<tool-call id>.<step number>` (for example `7.1`).
- Unknown recipe names are `-32602`; an unknown schematic fails at the first
  step and is returned as a JSON-RPC error.

The prompt `icstudio.recipe.inverter` wraps the same flow for LLM hosts. The
guarded sequence is exercised by
`rust/icstudio-mcp/tests/mcp_recipe.rs::inverter_recipe_runs_the_guarded_sequence`,
`stale_revision_aborts_before_the_commit_writes`,
`unknown_recipe_is_rejected`, and `unknown_schematic_is_rejected`, and by
`rust/icstudio-mcp/tests/mcp_inverter_flow.rs::inverter_flow_from_initialize_to_bounded_result_resource`.

## 9. Conformance evidence

- `.project/validation/mcp-audit.toml` - 44/44 cases, generated by
  `icstudio-parity` (`rust/icstudio-parity/src/mcp_audit.rs`) from four
  reports: `compatibility()`, `authorization()`, `injection()`, `transcript()`.
- `rust/oracle/mcp/requests.jsonl` - the locked transcript: 27 request lines,
  one of which is a notification.
- `rust/oracle/mcp/responses.jsonl` - the recorded M1 responses. The audit
  replays the requests and checks each response is well-formed JSON-RPC 2.0
  with exactly one outcome; the M2+ surface extends `tools/list`,
  `resources/list`, and `prompts/list` after the recorded entries, and
  `rust/icstudio-mcp/tests/mcp_oracle.rs::transcript_matches_the_m1_gateway_line_for_line`
  proves the recorded lines are a byte-exact prefix (`assert_m2_tools_extension`,
  `assert_m2_resources_extension`, `assert_prompts_extension`).
- Audit case names (from `mcp-audit.toml`): `locked_revision_matches_toolchain_lock`,
  `initialize_accepts_locked_revision`, `initialize_rejects_other_revision`,
  `initialize_requires_protocol_version`, `ping_answers`,
  `resources_list_answers`, `resources_read_answers`, `tools_list_answers`,
  `tools_call_answers`, `prompts_list_answers`, `prompts_get_answers`,
  `notification_produces_no_response`, `duplicate_top_level_field_is_rejected`,
  `unknown_top_level_field_is_rejected`, `invalid_id_fraction_is_rejected`,
  `invalid_id_null_is_rejected`, `unknown_method_is_rejected`,
  `crlf_line_is_accepted`, `blank_lines_are_ignored`,
  `oversized_line_is_rejected_without_panic`, `oversized_valid_line_is_answered`,
  `mutating_tools_require_active_project`,
  `schematic_patch_requires_expected_revision`,
  `layout_patch_requires_expected_revision`,
  `schematic_patch_rejects_stale_revision`,
  `layout_patch_rejects_stale_revision`,
  `schematic_patch_commits_at_the_explicit_revision`,
  `hostile_schematic_names_are_rejected`, `hostile_layout_names_are_rejected`,
  `hostile_branch_job_and_review_names_are_rejected`,
  `result_uri_traversal_is_rejected`,
  `project_reads_are_served_from_the_active_project`,
  `project_reads_without_active_project_are_rejected`,
  `mutating_tool_inventory_matches_permission_model`,
  `no_read_escapes_the_active_project_root`, `responses_are_strict_json`,
  `hostile_strings_round_trip_exactly`, `hostile_result_uri_is_rejected`,
  `no_tool_output_is_executed`, `transcript_response_count_matches`,
  `transcript_responses_are_well_formed_jsonrpc`,
  `transcript_negotiates_the_locked_revision`,
  `transcript_preserves_string_and_nested_ping_ids`,
  `second_independent_host_is_not_installed`.
- Rust acceptance test:
  `rust/icstudio-parity/tests/audits.rs::the_mcp_audit_passes_and_matches_its_record`
  (and `audit_records_are_platform_stable`).
- Per-family gateway tests live in `rust/icstudio-mcp/tests/` (`mcp_m2`,
  `mcp_drc`, `mcp_lvs`, `mcp_pex`, `mcp_layout`, `mcp_rf`, `mcp_fastspice`,
  `mcp_digital`, `mcp_em`, `mcp_em3d`, `mcp_emir`, `mcp_thermal`,
  `mcp_reliability`, `mcp_photonics`, `mcp_pex_field`, `mcp_tapeout`,
  `mcp_models`, `mcp_m5`, `mcp_recipe`, `mcp_inverter_flow`,
  `manifest_equivalence`, `mcp_oracle`).
- Shared-service equivalence: `manifest_equivalence.rs` proves the CLI, the
  MCP gateway, and the SDK-facing `icstudio-spice` function produce the same
  run id and byte-identical summary JSON for op, DC, transient, AC, and noise.

Known conformance limits (also in `.project/validation/accuracy-envelopes.toml`):

- No second independent MCP host is installed, so cross-host interoperability
  is not claimed; the audit driver is raw JSON-RPC over stdio.
- No server-initiated requests or subscriptions (`subscribe: false`,
  `listChanged: false`).
- No Streamable HTTP transport, progress, cancellation, or logging notifications
  on this surface.
- The gateway has no line-length cap; the strict JSON reader is the only bound.
