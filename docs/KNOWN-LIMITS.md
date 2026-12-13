# ICStudio known limits

This is the honest supported/unsupported matrix. ICStudio is pre-alpha: these
are documented limits of bounded reference implementations, not qualified
foundry signoff claims. Nothing here should be read as "production-ready".

Sources (every row is traceable):

- `.project/validation/accuracy-envelopes.toml` - per-engine supported
  analyses, accuracy limits, unsupported constructs, each with a code or test
  source;
- `.project/validation/acceptance-review.toml` - the M6/M7 acceptance review
  and the P0 backlog record (statuses `implemented`, `partially-implemented`,
  `external-validation-pending`, `not-implemented`);
- `.project/validation/mcp-audit.toml`, `schemas/pdk-v1.txt`, and the crate
  module docs.

Scope: this review is macOS-only. Linux/Windows CI jobs are cited as recorded,
not re-verified here.

---

## 1. Per-engine matrix

| Engine | Supported (what works) | Documented accuracy limits | Not supported |
|---|---|---|---|
| **SPICE** (`icstudio-spice`) | DC operating point (Newton with source stepping); DC sweep of one independent source; small-signal AC at one frequency and log sweeps; transient (backward Euler) from the operating point; noise at the operating point; two-port S-parameters; FastSPICE partitioning and block Gauss-Seidel; bounded PSS (`rust/icstudio-spice/src/pss.rs`), harmonic balance (`rust/icstudio-spice/src/hb.rs`), PAC, PXF and PNoise (bounded periodic references); AMS co-simulation and four-state digital events | Newton accepts a step when every unknown satisfies `|delta| <= tol + reltol*|value|` (vntol for voltages, abstol for branch currents); accuracy modes liberal/moderate/conservative fix reltol `1e-3/1e-6/1e-9`, abstol `1e-6/1e-9/1e-12`, vntol `1e-6/1e-9/1e-12` and 50/200/500 iterations; DC solve uses dense LU with a `1e-12` shunt conductance to ground; transient companion model is backward Euler (first order); diode exponential is bounded at its critical voltage; device models are bounded (Shockley diode, Level-1 MOSFET, BSIM4-class subset) | Sparse or iterative linear solvers and "production device models and Verilog-A" per the accuracy envelope; PML or open boundaries in the FDTD reference (see EM3D) |
| **DRC** (`icstudio-drc`) | Minimum width; edge-to-edge minimum spacing (same or two layers); enclosure of one layer by another; exact polygon/path shapes (`rust/icstudio-drc/src/engine.rs:7-11` — polygons stay exact `Polygon`s and paths stay exact `PathGeometry` footprints, nothing reduced to a bounding box) | Exact integer database units - no numeric tolerance; hierarchy is flattened through every instance transform before checking | Foundry-grade rule decks and advanced layer-specific rules |
| **LVS** (`icstudio-lvs`) | Flattened net and MOSFET extraction from a text deck; resistor/capacitor extraction and recognition from deck `resistor`/`capacitor` roles (`rust/icstudio-lvs/src/deck.rs`, `extract.rs` resistor recognition at line 1818 and capacitor recognition at line 1875); structural graph matching of layout against netlist | MOSFET W/L compared with a 5% relative tolerance; bulk terminal is not extracted, so the netlist bulk net is unconstrained; `L = min(extent)`, `W = max(extent)` of the gate/diffusion overlap in database units | Text labels (the layout model has no text geometry; label directives name nets by layer); body contacts (bulk terminal is not extracted) |
| **PEX** (`icstudio-pex`) | Per-net resistance and ground capacitance; mutual coupling between declared conductor layers; SPICE back-annotation (re-parsed by the netlist parser); 2.5D electrostatic capacitance; 3D finite-volume capacitance; RC extraction over exact polygons/paths (`rust/icstudio-pex/src/extract.rs:4-8,23-45` — rectangles, polygons and path footprints keep exact form) | Resistance is `sheet * L / W` summed over shapes (a series-chain convention, not a solved resistor network; for polygons `L` is the longer bounding-box extent and `W = area / L`, a documented approximation — `extract.rs:29-32`); hierarchy flattened; the EM-surface flattening view (`flatten_rectangles`, `extract.rs:113-118`) still reduces paths/polygons to bounding rectangles even though `extract` keeps them exact; coupling is positive-area overlap times declared density and listed under both nets; electrostatic solvers use a first-order finite-volume stencil, so accuracy improves with mesh refinement | A solved per-shape resistor network and full 3D fringing in the 2.5D cross-section |
| **EM/IR** (`icstudio-pex::emir`) | Static IR drop and node voltages; current density and electromigration ratio; Black-equation MTTF | Each net is solved as `G v = i` by preconditioned conjugate gradients with a documented tolerance; branch current density `J = |I| / (width * thickness)`; default MTTF parameters are generic reference values, not foundry data | Inter-layer vias (shapes connect only on the same layer/datatype); current spreading across a conductor width (one axis per shape) |
| **Thermal** (`icstudio-pex::thermal`) | Steady conduction (Dirichlet bottom, Robin top); transient conduction by backward Euler | Finite-volume tensor grid with constant per-layer material properties, no temperature dependence or anisotropy; interface-aligned vertical grid makes 1D slab cases mesh-exact up to CG tolerance; caps: 1e6 thermal nodes, 1e5 transient steps, 8 sampled fields | Adaptive remeshing; temperature-dependent or anisotropic conductivity |
| **Photonics** (`icstudio-pex::photonics`) | Three-layer slab TE/TM guided modes; add-drop microring compact model; Mach-Zehnder compact model | Bisection stops at a `1e-12` core-index bracket or 200 halvings; at most 64 slab modes and the normalized V is half the usual full-thickness V; confinement factor is a first-order field fraction; compact models use the group index as the only dispersion model | Full vectorial eigenmode solve; material dispersion beyond a constant group index |
| **EM 3D** (`icstudio-pex::em3d`) | Yee FDTD time stepping with soft Gaussian sources and probes; one-sided DFT, spectral peak detection, and wave impedance | Explicit Yee scheme with a Courant-bounded time step and documented cell caps; numerical dispersion is second order in cell size (the parity study measures the observed order) | Open/absorbing boundaries: only perfect-electric-conductor and periodic faces exist |
| **Models** (`icstudio-models`) | BSIM4-class subset drain current; threshold voltage and subthreshold swing; terminal derivatives gm/gds/gmb | Long-channel limit matches the Level-1 square law with `KP = U0_SI * Cox` within 2% on the parity grid; derivatives are central finite differences with `h(v) = 1e-6 * max(|v|, 0.1 V)` | Short-channel threshold roll-off, quantization, poly depletion, gate tunnelling, overlap capacitances; charge-based transient model; PMOS polarity handling (the card is n-channel; the caller mirrors the bias); BSIM4 conformance (the subset is explicitly not conformant) |
| **Experiment** (`icstudio-experiment`) | Corner sweeps in input order; seeded Monte Carlo parameter sampling; deterministic summary statistics; bounded optimization, sensitivity, and yield estimation | Sampling is frozen as `splitmix64-boxmuller-v1` (changing it requires a new version string); percentiles use nearest-rank and stddev uses the `n-1` denominator; yield interval is the 95% Wilson score interval | Non-deterministic sampling or unordered output (draws follow sample order then variation order) |
| **MCP** (`icstudio-mcp`) | Locked protocol revision handshake and required methods (initialize, ping, resources, tools, prompts); newline-delimited JSON-RPC 2.0 over stdio with silent notifications; revision-checked schematic/layout patches, guarded recipes, branches, review packages, bounded job status | Reads one line at a time with no line-length cap (memory is proportional to the largest input line; the strict JSON reader is the bound); bounded responses (64 list entries, 16 frequency samples, 16 digital nets with 32 transitions, 32 job records); every project-state tool requires an active project, revision-checked tools require `expectedRevision` (stale `-32004`, missing `-32602`) | Cross-host interoperability (no second MCP host binary is installed); server-initiated requests or subscriptions (`subscribe: false`, `listChanged: false`) |

Two SPICE envelope entries are conservative relative to the P0 record: the
envelope lists "sparse or iterative linear solvers" and "production device
models and Verilog-A" as unsupported, while the P0 record (rank 5) documents a
BiCGStab/ILU(0) sparse path with a dense fallback and (rank 4) a bounded
Verilog-A front end (backward-Euler companion `ddt`/`idt` and
`@(initial_step)` ship in `rust/icstudio-spice/src/veriloga.rs`; loops,
voltage contributions, and other events are still absent).
The envelope states the qualified envelope; the P0 record states what exists
partially. Neither is a claim of production capability.

## 2. PDK, device, and model limits

- **PDK packs are structural and unqualified.** `DevicePackage` and `PdkPack`
  carry technology metadata, layer-purpose GDS mappings, model references, and
  primitive device descriptors only - no executable PCells, rule decks,
  compact-model evaluation, display rules, connectivity, symbols, or corners.
  `DevicePackage::sky130_style()` and `gf180_style()` are clean-room scaffolds
  with placeholder layer numbers, not the real open PDKs, and both are
  `qualified = false` (`rust/icstudio-pdk/src/device.rs`).
- **No qualified PDK exists.** The M7 gate `M7-open-pdk-blockers` is blocked on
  real open-PDK data (sky130/open_pdks layers, devices, models, decks);
  constitution section 9.3 defines a PDK as qualified only when its published
  qualification suite passes schematic, simulation, layout, DRC, LVS,
  extraction, and post-layout tests.
- **Model packages are demo sets.** `open_demo_level1` and `open_demo_bsim4`
  are clean-room demonstration packages marked unqualified; the BSIM4 subset
  is n-channel only.
- **PCells are structural.** The four built-in device cells (`nmos`, `pmos`,
  `resistor`, `capacitor`) generate rectangle geometry from a structural
  package; there are no PDK symbol libraries, no Sky130-specific PCells, and
  no PCell GDS comparison against KLayout.

## 3. Waveform formats

| Format | Status | Detail |
|---|---|---|
| VCD | Supported, bounded | `rust/icstudio-results/src/vcd.rs`: `read_vcd`/`write_vcd` over the neutral four-state `VcdTrace`; at most 256 declared signals and 1,000,000 stored changes/samples; real-valued changes are rejected; `x`/`z` map to NaN; timestamps are kept in file units |
| FST | Supported, bounded subset | `rust/icstudio-results/src/vcd.rs`: `read_fst` (line 829) / `write_fst` (line 1235) over a bounded subset — big-endian TLV blocks, zlib hierarchy/geometry tables, and value-change blocks 1/5/8 (`FST_BL_VCDATA`/`FST_BL_VCDATA_DYN_ALIAS`/`FST_BL_VCDATA_DYN_ALIAS2`); scalar/vector/real variable-type subset; string (`GEN_STRING`, 21) and sparse-array (`VCD_SPARRAY`, 19) variable types are named whole-read refusals; same 256-signal / 1,000,000-change bounds as VCD; real-GTKWave interop unverified (not yet validated against real GTKWave files, `vcd.rs:70-72`) |
| Others (GHW, ...) | Not supported | No reader exists in the Rust sources |

Note: the P0 backlog record still says "no VCD/FST reader in the Rust sources"
(`acceptance-review.toml`, rank 8). Both halves of that statement are now
stale - the bounded VCD reader/writer above exists, and a bounded FST
subset now ships (`read_fst`/`write_fst`, blocks 1/5/8; string (21) and
sparse-array (19) variables are whole-read refusals). Real-GTKWave interop
is unverified: the subset has not yet been validated against real GTKWave
files (`vcd.rs:70-72,1232-1234`), and any KLayout/GTKWave cross-check is
in flight — it is not claimed done here. A bounded gate-level Verilog
front end ships (`rust/icstudio-spice/src/verilog.rs`); there is still no
Icarus/Verilator integration and no VCD/FST import into the workbench
waveform view.

## 4. Cross-check tools pending

The external validation note in `acceptance-review.toml` records that real
open-PDK data and KLayout cross-validation were not performed because neither
the data nor the tool is present in this environment. They are
*external-validation-pending*, not done.

| Cross-check | Status | Blocks |
|---|---|---|
| KLayout GDS comparison of PCells | Pending (KLayout not installed) | P0 rank 1 |
| gdstk / KLayout OASIS round trip | Pending | P0 rank 7 |
| Magic / Netgen PDK-correct extraction oracle | Pending | P0 rank 10 |
| OpenVAF OSDI model validation | Pending | P0 rank 4 |
| ngspice / Xyce differential tests | Adapters exist (`rust/icstudio-spice/src/oracle.rs`); they skip when the binary is absent | P0 rank 5 |
| Icarus / Verilator co-simulation | Not implemented | P0 rank 8 |
| Real sky130 / open_pdks data | Pending | M7 open-PDK gate, P0 ranks 3 and 10 |

## 5. MCP and release-surface limits

- No second independent MCP host is installed, so cross-host interoperability
  is not claimed (`.project/validation/mcp-audit.toml`,
  `second_host_installed = false`).
- No Streamable HTTP transport, authentication, progress, cancellation, or
  logging notifications on the current stdio surface.
- The benchmark baseline is **unsigned** (`signature = "unsigned"`); signing
  requires the user-provided `ICSTUDIO_BASELINE_KEY`.
- Release binaries are ad-hoc linker-signed; there is no Developer ID signing
  or notarization.
- Milestone credit is recorded, not independently audited: `.project/truth.json`
  records 82/100 with M0-M6 accepted (M6 under the ADR-0004 deviation) and
  M7-M8 not started. The same record's `known_risks` says M2-M8 have no
  CI-backed acceptance yet, and `.project/validation/acceptance-review.toml`
  still lists internal work and external blockers.

## 6. P0 backlog status

From `acceptance-review.toml` `[p0_backlog]`: 10 items, 2 implemented, 5
partially implemented, 2 external-validation-pending, 1 not implemented.

| Rank | Item | Priority | Status | Remaining gap |
|---|---|---|---|---|
| 1 | PCell execution | P0 | partially-implemented | Sky130-specific PCells beyond the four built-in device cells; GDS comparison against KLayout |
| 2 | Symbol editor / PDK symbols | P0 | partially-implemented | PDK symbol libraries and interactive symbol-editor UX; Xschem netlist comparison not run |
| 3 | PDK pack integration | P0 | partially-implemented | Real open_pdks/sky130 layer, device, model, deck data (the corpus uses placeholder mappings and generic decks) |
| 4 | BSIM4/CMG/Verilog-A | P0 | partially-implemented | Full BSIM4/CMG (the subset is non-conformant) and the full Verilog-A/OSDI surface (bounded front end ships with backward-Euler companion `ddt`/`idt` and `@(initial_step)` in `rust/icstudio-spice/src/veriloga.rs:7-8`; loops, voltage contributions, and other events are still absent); OSDI validation against OpenVAF pending |
| 5 | Sparse solver / adaptive transient | P0 | implemented | Sparse path is iterative BiCGStab with ILU(0) and a dense fallback, not sparse LU; external oracle comparisons skip when the binary is absent |
| 6 | ERC / antenna | P0 | implemented | Library-level rules only (16 integration tests); no CLI or MCP surface for ERC, and `CAP-ERC` remains planned |
| 7 | OASIS I/O | P1 | external-validation-pending | Round trip against gdstk and KLayout not run; the reader rejects CBLOCK, repetition, and some name tables |
| 8 | Digital HDL front end + VCD/FST | P1 | not-implemented | Bounded gate-level Verilog front end ships (`rust/icstudio-spice/src/verilog.rs`); no Icarus/Verilator integration; FST bounded subset ships (blocks 1/5/8, string (21)/sparse (19) whole-read refusals, real-GTKWave interop unverified; VCD is bounded-supported); waveform view covers ICStudio result sets only |
| 9 | Analog layout automation / router | P1 | partially-implemented | No placement or analog layout automation; router is multi-layer Manhattan A* (adjacent-layer vias, preferred-direction costs, `rust/icstudio-project/src/router.rs:35-56`) with a greedy Steiner heuristic — single-layer is the legacy default only, when `layers` is empty (`router.rs:40-41`); no-placement caveat stays |
| 10 | Qualified open-PDK flow | P1 | external-validation-pending | Flow not run on a real open PDK; no foundry-style decks or KLayout/Netgen cross-check; no post-PEX back-annotated simulation step in the recorded end-to-end flow |

## 7. What would remove these limits

External inputs the repository cannot supply by itself
(`acceptance-review.toml` `[user_only_blockers]`): a baseline signing key, an
independent domain expert, a second independent MCP host, independent QA,
OpenStack runner access, real open-PDK data, external cross-check tools
(KLayout / Magic / Netgen / ngspice / Xyce where absent), and a release signing
identity with notarization. Until then, treat every number and every "supported"
entry above as scoped exactly as written.
