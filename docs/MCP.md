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
| `tools/list` | Returns the 29 tool definitions with input schemas and annotations |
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
mutating tools are exactly the six with `readOnlyHint: false`
(`.project/validation/mcp-audit.toml`, case
`mutating_tool_inventory_matches_permission_model`):

| Mutating tool | What it changes |
|---|---|
| `schematic.patch` | Stored schematic, through the revision-checked `SchematicStore` |
| `layout.patch` | Stored layout, through the revision-checked `LayoutStore::save_at` |
| `agent.recipe` | Commits one revision-checked schematic patch (and optionally persists derived DRC output) |
| `branch.create` | A branch snapshot under `<project>/.icstudio` |
| `review.package` | A review package under `<project>/.icstudio` |
| `job.cancel` | One job's status record under `<project>/.icstudio/jobs` |

Rules enforced by the gateway and the stores (mcp-audit `[permission_model]`):

- **Active project.** Every tool that reads or writes project state requires
  `ICSTUDIO_ACTIVE_PROJECT`; without it the answer is `-32003`.
- **Revision guards.** `schematic.patch` and `layout.patch` require an explicit
  `expectedRevision`; a missing value is `-32602`, a stale one `-32004`. The
  guarded recipe commits with the revision it just inspected and verifies the
  store moved to exactly `R + 1`.
- **Path containment.** No tool accepts a filesystem path. Every name
  (schematic, layout, branch, review id, job id, result run id) is validated as
  one safe path component by the store it addresses; traversal, absolute paths,
  NULs, and oversized names are rejected. Resource URIs carrying a hostile run
  id are answered `-32002`.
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

## 5. Tool catalogue (29 tools)

Every tool answers with MCP `content` (one text block) plus
`structuredContent`, except where noted. Inputs are `arguments` members.

### 5.1 Programme and project

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `capability.report` | Evidence-backed capability matrix and truth score | none | Markdown capability report; `structuredContent` `{truthScore, maximumScore: 100, milestone: "M1", claim}` | `-32001` |
| `project.inspect` | Same project/revision summary as the CLI | none | `{schemaVersion, projectId, name, revision, libraries, cells, views}` | `-32003`, `-32001` |

### 5.2 Schematic and simulation

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `schematic.inspect` | Inspect a stored schematic | `name` | `{name, revision, ports, instances, parameters}`, each list at most 64 entries | `-32602`, `-32003`, `-32001` |
| `schematic.patch` | All-or-nothing semantic patch | `name`, `expectedRevision`, `operations`, `dryRun?` | Dry run: `{dryRun: true, describe, revision, nextRevision, netlist}` with at most 32 netlist instances. Commit: `{dryRun: false, describe, revision}` | `-32602`, `-32003`, `-32001`, `-32004` |
| `simulate` | Netlist and run native SPICE: `op`, `dc`, `tran`, `ac`, `noise` | `name`, `analysis`; `package` (`sky130_style`\|`gf180_style`), `modelPackage` (`open_demo_level1`\|`open_demo_bsim4`), sweep fields, `accuracy`, `persist` | At most 16 samples and 16 signals, each with `min`/`max`/`first`/`last`; `persistedRun` when persisted | `-32602`, `-32003`, `-32001` |
| `rf.sparams` | Two-port S-parameters at the operating point | `schematic`, `port1`, `port2` (two different nets each), `z0?`, `start?`, `stop?`, `points?` (1-512) | At most 16 strided frequency samples (endpoints included) with S11/S21/S12/S22 magnitudes; reciprocity and unitarity worst cases | `-32602`, `-32003`, `-32001` |
| `fastspice.report` | Partitioning and block Gauss-Seidel operating point | `schematic`, `accuracy?` | Counts, convergence, at most 16 block summaries | `-32602`, `-32003`, `-32001` |
| `digital.simulate` | Four-state event simulation of an inline gate netlist | `circuit`, `inputs?` (logic string or `[time, logic]` array per net), `stopTime?`, `maxEvents?` (1-1000000) | At most 16 nets with at most 32 transitions each, first/last time, truncation flags | `-32602`, `-32001` |

`schematic.patch` operations (each rejects unknown fields):

| Operation | Required fields |
|---|---|
| `add_instance` | `name`, `master`, `terminals`; optional `modelOrValue`, `parameters` |
| `remove_instance` | `name` |
| `add_port` / `remove_port` | `name` |
| `set_parameter` / `remove_parameter` | `name` (and `value` for set) |
| `set_instance_parameter` | `instance`, `name`, `value` |

### 5.3 Physical verification

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `drc.run` | Compile an `ICSTUDIO_DRC` deck and check a stored layout | `layout`, `rules`, `persist?` | Violation summary: counts, per-rule totals, at most 32 violation entries; `persistedRun` when persisted | `-32602`, `-32003`, `-32001` |
| `lvs.run` | Extract a stored layout, compare with a stored schematic's flattened netlist | `layout`, `schematic`, `rules`, `persist?` | Match summary with at most 16 mismatches; `persistedRun` | `-32602`, `-32003`, `-32001` |
| `pex.run` | RC extraction with an `ICSTUDIO_PEX` deck, optional back-annotation | `layout`, `rules`, `schematic?`, `persist?` | Totals plus at most 16 per-net entries; persists `report.json` and `backannotated.spice` | `-32602`, `-32003`, `-32001` |
| `em.extract` | Capacitance matrix from a stored layout | `layout`, `mode` (`electrostatic`\|`mom`), `refinement?` (1-8 electrostatic, 1-4 MoM) | At most 16 conductors, 16x16 matrix with six significant digits, smallest eigenvalue, passivity flag | `-32602`, `-32003`, `-32001` |

### 5.4 Layout

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `layout.inspect` | Bounded layout summary | `name` | `{name, revision, top, cells, layers}` with at most 64 cells and 64 layer entries | `-32602`, `-32003`, `-32001` |
| `layout.patch` | All-or-nothing edit through `LayoutStore::save_at` | `name`, `expectedRevision`, `operations`, `dryRun?` | Dry run: `{dryRun: true, describe, revision, nextRevision, top, cells, layers}`. Commit: `{dryRun: false, describe, revision}` | `-32602`, `-32003`, `-32001`, `-32004` |

`layout.patch` operations (each rejects unknown fields):

| Operation | Required fields |
|---|---|
| `add_rectangle` | `cell`, `layer`, `datatype`, `x`, `y`, `w`, `h` |
| `remove_shape` | `cell`, `index` |
| `move_shape` | `cell`, `index`, `dx`, `dy` |

A dry run previews against the current revision; `expectedRevision` is
enforced only when committing.

### 5.5 Solvers

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `thermal.solve` | Steady or transient finite-volume thermal conduction over a stored layout | `layout`, `powerDensityWPerUm2?`, `stack?` (at most 32 layers), `transient?`, `persist?` | Max temperature and rise, node count, residual, at most 16 sampled time points and 16 sampled source regions; `persistedRun` | `-32602`, `-32003`, `-32001` |
| `emir.solve` | Static IR drop and electromigration on one net | `layout`, `supplyNet?`, `supplyVoltage?`, `loadCurrentA?`, `currentDensityLimitAPerUm2?`, `temperatureK?`, `persist?` | Max IR drop, worst EM ratio, at most 32 violated branches and 64 sampled nodes, dissipated power, residual; `persistedRun` | `-32602`, `-32003`, `-32001` |
| `reliability.solve` | HCI/BTI aging from EM/IR currents and temperature or a mission profile | `layout`, `temperatureK?`, `supplyVoltage?`, `stressTimeS?`, `vthLimitMv?`, `profile?` (at most 1024 segments), `persist?` | At most 16 sampled devices, worst threshold shift and lifetime, HCI/BTI damage fractions, max temperature; `persistedRun` | `-32602`, `-32003`, `-32001` |
| `photonics.solve` | Slab waveguide modes, microring, or Mach-Zehnder compact model | `model` (`slab`\|`ring`\|`mzi`), `parameters`, `persist?` | At most 16 slab modes, 16 resonances, and 32 transmission samples with six significant digits; `persistedRun` | `-32602`, `-32001`; `-32003` when persisting |
| `pex.field` | 3D finite-difference field capacitance over a stored layout | `layout`, `refinement?` (1-4), `maxOrder?` (1-16), `persist?` | At most 16 conductors, 16x16 matrix with six significant digits, at most 8 dominant eigenvalues, passivity, worst PCG iterations/residual; `persistedRun` | `-32602`, `-32003`, `-32001` |
| `em3d.solve` | Bounded 3D Yee-grid FDTD reference run | `grid` (3 cells, product at most 32768), `cellsPerWavelength?` (4-64), `steps?` (1-4096), `courant?`, `source?`, `probes?` (at most 16), `frequencies?` (at most 16), `persist?` | Probe E/H series, DFT wave impedance, resonance peaks (at most 16); `persistedRun` | `-32602`, `-32001`; `-32003` when persisting |

The `slab` parameters are `nCore`, `nClad`, optional `nCladLower`/`nCladUpper`,
`thicknessUm`, `wavelengthUm`, `polarization` (`te`\|`tm`); `ring` uses
`radiusUm`, `groupIndex`, optional `lossDbPerCm`, `couplingKappa`,
`centerWavelengthUm`, `spanNm`; `mzi` uses `deltaLUm`, `groupIndex`, optional
`centerWavelengthUm`, `spanNm`. Unknown parameter names are rejected.

### 5.6 Agent recipes

| Tool | Purpose | Input | Output | Errors |
|---|---|---|---|---|
| `agent.recipe` | Guarded multi-step workflow with per-step provenance | `recipe` (`inverter_characterize` only), `schematic`, `layout?` | `{recipe, steps[], finalRevision, ok}`; each step `{step, tool, requestId, revision?, runId?, violations?, error?}` | `-32602`, `-32003`, `-32001`, `-32004` |

A failure of the very first step is returned as a JSON-RPC error; a later
failure is recorded in `steps` with `ok: false`.

### 5.7 Collaboration and jobs

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `branch.create` | Copy the active snapshot into an independent branch | `name` (1-128 safe ASCII) | `{name, revision}` | `-32602`, `-32002`, `-32003`, `-32001` |
| `branch.list` | Sorted branch names with snapshot revisions | none | `{branches: [...], truncated}`, at most 64 entries | `-32002`, `-32003`, `-32001` |
| `branch.compare` | Semantic project diff from `a` to `b` | `a`, `b` | `{a, b, diff}` (added/removed libraries, cells, views) | `-32602`, `-32002`, `-32003`, `-32001` |
| `review.package` | Deterministic review package under the active project | `id` (1-128 safe ASCII), `a`, `b`, `notes?` (at most 4096 bytes) | Canonical manifest (FNV-1a-64 content hash) | `-32602`, `-32002`, `-32003`, `-32001` |
| `job.status` | One bounded job status record | `id` | `{id, kind, state, detail, revision}` | `-32602`, `-32002`, `-32003`, `-32001` |
| `job.cancel` | Cancel a job unless done | `id` | `{id, state, cancelled}` | `-32602`, `-32002`, `-32003`, `-32001` |

Job states are `queued`, `running`, `done`, `failed`, `cancelled`; listing is
capped at 32 records (`MAX_LISTED_JOBS`, `rust/icstudio-mcp/src/jobs.rs`).

### 5.8 Tapeout

| Tool | Purpose | Input | Bounded output | Errors |
|---|---|---|---|---|
| `tapeout.package` | Collect GDSII, netlist, latest verification reports and model versions into a staged package with a SHA-256 manifest | `design` | Design name and file count | `-32602`, `-32003`, `-32001` |
| `tapeout.verify` | Re-hash the package, reject unlisted/missing files, require clean DRC and matched LVS, round-trip the GDSII | `design` | `{design, files, allHashesMatch, drcClean, lvsMatched, gdsRoundTrip, ready, reasons}` | `-32602`, `-32003`, `-32001` |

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
