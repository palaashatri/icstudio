# Exercise harness (issue #13 fixtures)

Reproducible, committed replacements for the private scratch projects that
the Cadence-exercise replication record cites. Everything here runs through
the shipped surfaces only — `icstudio-cli simulate` and the MCP tools
`drc.run`, `lvs.run`, `pex.run` — with committed fixture files. No
uncommitted helper binaries and no private scratch paths are involved.

## How to run

From the repository root:

```sh
bash .project/validation/exercise-harness/run.sh
# or: sh .project/validation/exercise-harness/run.sh
```

The script:

1. Builds the shipped binaries with `cargo build -p icstudio-cli -p icstudio-mcp`
   in `rust/` (uses the pinned toolchain in `rust/rust-toolchain.toml`).
2. Creates a scratch project with `icstudio-cli project create` under a
   `mktemp -d` directory, and copies the fixture schematics/layouts into the
   project's `.icstudio/schematics/` and `.icstudio/layouts/` stores.
3. Runs each exercise below, printing the tool JSON and `PASS`/`FAIL` per
   exercise. Exit status is non-zero if any exercise fails.
4. Deletes the scratch directory on exit. Set `KEEP_SCRATCH=1` to keep it
   (the script prints its path) for inspection of logs and persisted reports.

Requirements: `cargo`, and POSIX `sh` with `awk`, `sed`, `grep`, `mktemp`.
A first build may need the Cargo registry cache.

## Fixtures and what each proves

Schematics are the durable `.icsch` text format
(`ICSTUDIO_SCHEMATIC\t1`, tab-separated; see
`rust/icstudio-schematic/src/codec.rs`). Instance parameters `w`/`l` and the
voltage-source `waveform=pulse:...` parameter are shipped schematic syntax
(see `parse_waveform` in `rust/icstudio-spice/src/netlist.rs`).

| Fixture | Used by | Proves |
|---|---|---|
| `fixtures/inverter.icsch` | inverter op, dc | OP: `out=1.8 V` at `in=0`. DC sweep of `VIN` 0→1.8 V (`--output-node out`): transfer curve rails at both ends, `sweptNode` names `in`. |
| `fixtures/inverter_pulse.icsch` | inverter tran | Same inverter with a `waveform=pulse:0,1.8,...` stimulus: transient `out` spans 0→1.8 V following the input pulse. |
| `fixtures/nand.icsch` | NAND op (0,0) | OP: `y=1.8 V` pull-up case. |
| `fixtures/nand_high.icsch` | NAND op (1.8,1.8) | OP: `y≈0 V` series-NMOS pull-down case. |
| `fixtures/nand_pulse.icsch` | NAND tran | Two overlapping input pulses (a high ≈0–6 ns, b high ≈3–9 ns): `y` spans both rails, pulling low only in the overlap. |
| `fixtures/current_mirror.icsch` | current mirror op, dc | Matched NMOS pair (w=2u, l=0.15u), diode-connected reference with 10kΩ, equal 10kΩ load: OP `out` copies `n1`; DC sweep of `VDD` 0.6→1.8 V tracks with `transfer` on `n1`, ending at the OP value. |
| `fixtures/inverter_layout.icsch` | LVS, PEX | Cell-only inverter (ports `in/out/vdd/vss`, w=100n, l=10n, no testbench sources) matching the layout geometry below. |
| `fixtures/layouts/inv.gds` | DRC, LVS, PEX | Hand-built inverter layout (shared poly stripe over NMOS/PMOS diffusion, contacts, labelled metal). See “Layout generator” below. |
| `fixtures/layouts/inv_bad.gds` | DRC (negative) | Same layout plus one isolated 5-dbu-wide metal strip: must yield exactly one `W1 min_width` violation. |
| `fixtures/decks/inverter.drc` | DRC | Generic 3-rule deck (M1/POLY width/spacing at 10 dbu). Not a foundry deck. |
| `fixtures/decks/inverter.lvs` | LVS | Generic extraction deck (metal/contact/gate/diffusion + `in/out/vdd/vss` labels). |
| `fixtures/decks/inverter.pex` | PEX | Generic extraction deck (M1 0.1 Ω/sq, 1.0 fF/µm², via contact, same labels). |

Expected results at the time of writing (the script re-checks these as
ranges rather than exact old-record numbers): inverter DC output falls
between the 0.6 V and 0.9 V sweep points; NAND and inverter transient
outputs span essentially 0–1.8 V; the mirror OP has `n1 = out ≈ 0.50 V`
(reference current `(1.8 − n1)/10k ≈ 130 µA`); DRC `inv` is clean
(3 rules, 16 shapes), LVS matches 2/2 devices, PEX reports 4 nets with
positive total resistance.

## Layout generator (provenance for the `.gds` fixtures)

There is no shipped CLI/MCP command that creates a layout from scratch, so
`inv.gds` / `inv_bad.gds` are committed binaries. They were produced by the
small standalone crate in `fixtures/generator/` (not part of the workspace,
not used by `run.sh`), which builds the geometry through the shipped
`icstudio_project::write_gds` writer. The writer is deterministic (zeroed
timestamps), so regeneration reproduces the files byte-for-byte:

```sh
# from this directory:
cargo run --manifest-path fixtures/generator/Cargo.toml -- fixtures/layouts
```

Geometry: 1 dbu = 1 nm. Layers: 10 metal, 11 via, 12 poly, 13 diffusion,
14–17 labels (`in`, `out`, `vdd`, `vss`). The poly stripe is 10 dbu wide
(L = 10 nm) crossing diffusion 100 dbu tall (W = 100 nm), matching
`inverter_layout.icsch`. `inv_bad` adds a 5-dbu-wide metal rectangle at
(5000, 5000)–(5005, 6000).

## Known limitations

- **Fixture loading is file copying.** While CLI/MCP `schematic.create` and
  `layout.create` exist for empty views (and `layout.import` imports GDS), the
  harness creates the project with `icstudio-cli project create` and copies the
  committed `.icsch` and `.gds` fixtures into `.icstudio/schematics/` and
  `.icstudio/layouts/`; every simulation and check after that uses shipped
  CLI/MCP surfaces.
- **Demo models and decks only.** Simulations use the built-in
  `sky130_style` structural scaffold (unqualified) with the
  `open_demo_level1` Level-1 cards. DRC/LVS/PEX decks are generic,
  hand-written geometric/extraction decks for the demo geometry — no foundry
  rules, no proprietary PDK data, nothing signoff-grade. PEX sheet/capacitance
  values are deck constants chosen for the exercise, so absolute parasitics
  at nm scale are illustrative.
- **Separate pulse schematics.** The shipped transient stimulus is the
  `waveform=` instance parameter, so pulse variants are distinct committed
  schematics rather than a runtime stimulus override. Constant-input
  schematics are used for OP/DC.
- **Post-layout simulation tested separately.** `pex.run` persists a
  back-annotated SPICE netlist; `run.sh` checks that `backannotated.spice` is
  written from the source-free `inverter_layout.icsch` fixture, while
  post-layout simulation via `icstudio-cli simulate --netlist` (#20) is covered
  in `rust/icstudio-pex/tests/post_layout.rs` and
  `rust/icstudio-parity/tests/composition_pex_simulate.rs`.
- **Idealised mirror.** The diode-connected reference forces equal drain
  voltages, so the mirror copy is shown ideally; channel-length-modulation
  error is not exercised.
- **Simplified stimuli.** No input-slew/load-capacitance sweep or `.measure`
  automation in this CLI/MCP script; interactive GUI runs for inverter, full
  adder, DRC, LVS, and PEX are recorded separately in
  `cadence-exercise-replication.toml`. Target platforms follow
  `docs/CONSTITUTION.md` §7.3 (Windows 11, macOS, Linux).

## Files

- `run.sh` — the harness script (POSIX sh).
- `README.md` — this file.
- `fixtures/*.icsch` — schematic fixtures.
- `fixtures/decks/*.drc|*.lvs|*.pex` — generic rule/extraction decks.
- `fixtures/layouts/*.gds` — committed layout fixtures.
- `fixtures/generator/` — standalone provenance generator for the `.gds` files.
