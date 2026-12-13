# ICStudio roadmap

This is the post-1.0 roadmap and the honest state of the road to 1.0. It is **intent, not commitment**: there are no dates, no scope guarantees and no promised feature order. Priorities change through workpacks and ADRs, and the machine-readable state in [`.project/truth.json`](.project/truth.json) always wins over prose.

## 1. Where the project is today

`.project/truth.json` records **82.0/100**: M0-M6 are accepted, M7 and M8 are not started.

| Milestone | Weight | Recorded status |
|---|---|---|
| M0 Constitution and reproducible factory | 2 | accepted |
| M1 Design kernel and headless skeleton | 6 | accepted |
| M2 Schematic to reference simulation | 13 | accepted |
| M3 Layout, transient and verification loop | 18 | accepted |
| M4 ADE experiments and open-PDK beta | 15 | accepted |
| M5 Parallel solver expansion I | 14 | accepted |
| M6 All solver classes represented | 14 | accepted (with ADR-0004 deviation) |
| M7 Convergence, acceleration and parity audit | 8 | not-started |
| M8 Tapeout evidence and 1.0 release | 10 | not-started |

The 82.0 is the summed weight of the accepted milestones (2+6+13+18+15+14+14); M7 (8) and M8 (10) contribute nothing yet. The score counts only accepted checkpoints.

Recorded evidence behind that state includes 32/32 parity checks across 11 engine families, 6/6 convergence studies, 44/44 MCP audit cases, 31/31 security/recovery cases and a 10/10 schema freeze (see [`.project/validation/acceptance-review.toml`](.project/validation/acceptance-review.toml), [`.project/validation/mcp-audit.toml`](.project/validation/mcp-audit.toml), [`.project/validation/security-audit.toml`](.project/validation/security-audit.toml) and [`.project/validation/schema-freeze.toml`](.project/validation/schema-freeze.toml)). Those numbers are quoted from the records; they were not re-measured here.

**Release candidate:** `v1.0.0-rc.1` exists as a reproducible macOS build. Two clean builds (target directory deleted between them) produced **12/12 byte-identical artifacts by SHA-256**, including the four binaries, checksum files, the package archive and the `ICStudio.app` installer archive ([`.project/validation/artifact-reproducibility.toml`](.project/validation/artifact-reproducibility.toml)). The tag CI run `48031622178` is recorded green ([`.project/validation/ci-evidence.toml`](.project/validation/ci-evidence.toml)). Reproducibility is evidenced for the same machine, source path and toolchain only; it is not cross-machine, and `icstudio-ui` embeds absolute dependency paths, so cross-checkout reproducibility is not demonstrated.

**1.0 has not been declared.** [`.project/validation/m8-release-gates.toml`](.project/validation/m8-release-gates.toml) records `release_ready = false` and `version_declared = false`.

> Note: `README.md`'s "Current implementation state" section now agrees with `.project/truth.json` (82/100, M0-M6 accepted); the truth record remains authoritative.

## 2. What 1.0 means

1.0 means the **M8 release-gate set of [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md) §17 is accepted with evidence** - not that the product has every Virtuoso feature. The M8 objectives are: complete one or more open-PDK shuttle-ready designs; run independent verification cross-checks; archive GDS/OASIS, reports, models, manifests and hashes; ship desktop installers and headless containers; publish architecture, PDK SDK, benchmark methods and known limits; publish the MCP catalogue, permission model, host setup, conformance evidence and agent recipes; and create contributor onboarding and this post-1.0 roadmap.

The eight release gates, and their recorded status:

| Gate (constitution §17) | Recorded status |
|---|---|
| Full schematic-to-GDS flow reproducible from a clean environment | evidenced - two clean runs produce a byte-identical tapeout manifest |
| Native solver path used for all mandatory capability demonstrations | evidenced - all 32 parity checks exercise native engines |
| External tools used only as optional corroborating oracles | evidenced - covered by the native-solver-path record |
| No critical data-loss, crash, security or correctness defect | partially-evidenced - audits pass, but there has been no independent external audit |
| Release artifacts reproduce bit-for-bit where platform permits | evidenced - 12/12 artifacts for the 1.0.0-rc.1 macOS build |
| Capability matrix clearly distinguishes Tier 1, 2 and 3 | evidenced - machine-checked against truth and the capability ledger |
| Clean installation reproduces the qualified end-to-end design through desktop, CLI, SDK and MCP with equivalent manifests | evidenced - packaged macOS install driven end to end |
| Tapeout package passes all available independent checks | evidenced - hash match, zero DRC violations, matched LVS and GDSII round trip in `tapeout.verify` |

Recorded summary: 6 evidenced, 1 partially-evidenced, 0 failed. The only partial gate is `no-critical-defect`, because no independent external audit exists. That is why the rc exists but 1.0 is not declared.

## 3. What blocks acceptance now

### 3.1 External blockers

From the `[user_only_blockers]` section of [`.project/validation/acceptance-review.toml`](.project/validation/acceptance-review.toml) - things the repository cannot supply by itself:

| Blocker | What it blocks |
|---|---|
| Benchmark baseline signing key (`ICSTUDIO_BASELINE_KEY`) | `M7-signed-baselines` - the archived baseline is `unsigned` |
| Independent domain expert | `M7-parity-matrix-domain-review` - the parity matrix is currently self-reviewed |
| Second independent MCP host | `M7-mcp-two-hosts` - `second_host_installed = false` |
| Independent QA | `M6-independent-qa` - CI reproduction is by the same project, not independent |
| OpenStack runner access | `M6-openstack-runners` - M6 is accepted only on the ADR-0004 deviation (single-host macOS evidence); the gate stays partially-evidenced |
| Real open-PDK data (sky130 / open_pdks layers, devices, models, decks) | `M7-open-pdk-blockers` and P0 ranks 3, 8 and 10 - only the structural `sky130_style` scaffold and generic decks exist |
| External cross-check tools (KLayout; Magic/Netgen; ngspice/Xyce where not installed) | P0 ranks 1, 7 and 10 - PCell GDS comparison, OASIS round trip and PDK-correct extraction have no external reference |
| Release signing identity and notarization (Developer ID) | `CAP-RELEASE` - the binaries are ad-hoc linker-signed; this is a release capability, not an M6/M7 mandatory gate |

### 3.2 Internal remaining work

- M6 Tier-1 benchmarks for reliability/aging and optimization/sensitivity/yield (`M6-tier1-benchmarks`).
- A per-solver MCP plan/launch/observe/cancel/summarize corpus (`M6-mcp-solver-lifecycle`).
- M7 evidence is not yet reflected in truth: M7 validation records exist (MCP audit, security audit, schema freeze, parity audit, accuracy envelopes), but `truth.json` still records M7 as not-started with completion 0.0. The acceptance review lists this as a recorded-state conflict; under the evidence rules it is reconciled through a checkpoint with evidence, not a hand edit.
- M8 itself: shuttle-ready open-PDK design, independent verification cross-checks, archives, signed installers, and the remaining release documentation.

## 4. Post-1.0 work

These horizons are ordered by intent, not time. "Post-1.0" means after the M8 gate set is accepted. The priority ladder in [`.project/design/open-source-eda-capability-map.md`](.project/design/open-source-eda-capability-map.md) and the P0 backlog in [`.project/validation/acceptance-review.toml`](.project/validation/acceptance-review.toml) are the working source for near-term ordering.

### Near term - close the open-PDK loop and polish what exists

- **Real open-PDK packs and cross-checks.** Load real `open_pdks`/sky130 layers, devices, models and decks into `icstudio-pdk` (P0 rank 3), execute sky130 PCells and compare GDS against KLayout (rank 1), and wire schematic -> layout -> DRC/LVS/PEX -> back-annotated simulation -> waveform on sky130 in CI (rank 10). Second PDKs (gf180mcu, IHP sg13g2) are P1 portability work. This is currently gated on obtaining the PDK data and the cross-check tools.
- **Model and AMS depth.** Full BSIM4/BSIM-CMG and a wider Verilog-A/OSDI surface remain future work - the bounded Verilog-A front end (`rust/icstudio-spice/src/veriloga.rs`) has backward-Euler companion `ddt`/`idt` and `@(initial_step)` (`veriloga.rs:7-8`), but loops and voltage contributions are still absent (P0 rank 4). A bounded gate-level Verilog front end ships (`rust/icstudio-spice/src/verilog.rs`) and VCD/FST import is bounded-supported for the digital/AMS track (P1 rank 8): FST is a bounded subset (`read_fst`/`write_fst` in `rust/icstudio-results/src/vcd.rs`, value-change blocks 1/5/8, string (21)/sparse (19) whole-read refusals), with real-GTKWave interop unverified - a KLayout/GTKWave cross-check is in flight and is not claimed done. Multi-bit signal support is the natural extension of today's four-state event simulator, but it is not yet a separately recorded backlog item.
- **UI polish from the study.** The UI study's gap analysis records an early workbench: no canvas modes, keymap, multi-select, marker database or waveform cursors. [`.project/design/open-eda-ui-study.md`](.project/design/open-eda-ui-study.md) §7 lists ten concrete changes, starting with a `CanvasMode` state machine, a context-scoped keymap and command palette, an ordered `SelectionSet`, hierarchy-aware selection, net-highlight groups, a unified ERC/DRC/LVS marker browser, a staged inspector, waveform cursors/measurements and dockable panels.
- **Surface the ERC/antenna engine.** The rule set is implemented and tested at library level, but no CLI or MCP surface was found and `CAP-ERC` is still `planned` (P0 rank 6).
- **Finish OASIS interoperability.** Read/write exists and round-trips in-tree, but an external round trip against gdstk/KLayout is still pending; the reader deliberately rejects CBLOCK, repetition and some name tables (P1 rank 7).

### Mid term - make the solvers fast and the coverage broad

- **Faster solvers.** The sparse path is BiCGStab with ILU(0) plus a dense fallback, not sparse LU (P0 rank 5); PSS/HB/PAC/PXF/PNoise ship as bounded references (shooting PSS in `rust/icstudio-spice/src/pss.rs`, harmonic balance in `rust/icstudio-spice/src/hb.rs`, with PAC/PXF/PNoise alongside), not as qualified RF signoff. Next steps are a true sparse LU path where benchmarks justify it, deeper PSS/HB for RF, FastSPICE scaling, convergence and adaptive-transient work.
- **More EM, thermal and photonic coverage.** Bounded modules already exist in `icstudio-pex` - EM/IR (`emir.rs`), thermal (`thermal.rs`), photonics (`photonics.rs`), reliability (`reliability.rs`) and a bounded 3D Yee FDTD reference (`em3d.rs`) are Supported (bounded) in `docs/KNOWN-LIMITS.md` §1, alongside today's 2.5D planar EM prototype and field-solver PEX - but full 3D EM, field-solver PEX at signoff quality, electrothermal coupling, and qualified EM/IR/thermal/reliability/photonic eigenmode engines are not implemented (truth.json known risks; the capability map §2 lists them as missing/planned). The constitution §10.10-10.14 defines the target behaviour.
- **Digital place-and-route.** No digital P&R exists; OpenROAD/OpenLane are recorded as P2 oracle/inspiration for AMS blocks (capability map §3.2).
- **Analog layout automation.** The router is a multi-layer Manhattan A* prototype (adjacent-layer vias, preferred-direction costs, `rust/icstudio-project/src/router.rs:35-56`) with no placement - single-layer is the legacy default only, when `layers` is empty (`router.rs:40-41`); ALIGN/BAG/Laygo2/MAGICAL/Magic are the studied references (P1 rank 9).

### Long term - the full Virtuoso-class flow

- **Complete the constitution §1 flow:** PDK installation -> library/cell/view -> schematic -> testbench -> analog/RF/digital/AMS simulation -> corners/optimization/Monte Carlo/yield -> layout and PCells -> DRC/ERC/LVS/antenna -> PEX -> post-layout simulation -> EM/IR/thermal/reliability -> GDSII/OASIS release and tapeout evidence.
- **Reach the constitution §2.2 tiers:** Tier 3 for the integrated workbench, schematic, layout, experiment, waveform and open-PDK workflow; Tier 2+ for SPICE, DRC, LVS, RC extraction and basic mixed-signal; Tier 1+ for FastSPICE, advanced RF, 3D EM, EM/IR, thermal, reliability and photonics - each with a tested path upward.
- **Silicon and manufacturing evidence** beyond shuttle-ready design, as fabrication timing allows (constitution §17 notes silicon return is a later evidence update).

## 5. How this roadmap stays honest

- Status changes only through evidence recorded in `.project/` and accepted checkpoints - never by editing this file alone.
- New work is proposed as a workpack (`.project/workpacks/WP-XXXX.yaml`); policy or stack changes need an ADR (`.project/decisions/`).
- If a claim here is not backed by a record in the repository, treat it as intent, not fact.
