# ICStudio

ICStudio is an MIT-licensed, local-first custom-IC design and signoff platform under active clean-room development, aiming at a Virtuoso-class flow built only from public material. The authoritative stack is **Rust + gpui + gpui-kit** (ADR-0002): one Cargo workspace rooted at `rust/`, one shared project model, and a native desktop workbench.

Authoritative documents:

- [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md) - the product, solver, architecture, legal and milestone contract;
- [`AGENTS.md`](AGENTS.md) - commands, rules and workflow for coding agents;
- [`.project/decisions/ADR-0002-rust-gpui-pivot.toml`](.project/decisions/ADR-0002-rust-gpui-pivot.toml) - the Rust + gpui + gpui-kit stack decision.

## Documentation

- [`docs/MCP.md`](docs/MCP.md) - the MCP surface: tool/resource/prompt catalogues, permissions, host setup, recipes and conformance evidence;
- [`docs/PDK-SDK.md`](docs/PDK-SDK.md) - device packages, PDK packs, PCell ABI and model packages;
- [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) - running the parity harness, accuracy envelopes, audit JSON and convergence studies;
- [`docs/KNOWN-LIMITS.md`](docs/KNOWN-LIMITS.md) - the supported/unsupported matrix per engine and the P0 backlog status.

## Visuals

The gpui workbench running on Windows with the recorded oracle demo project opened:

![ICStudio workbench window](assets/preview/icstudio-workbench.png)

*Real screenshot, not a rendering: window capture of the `icstudio-ui` window started with `--project <oracle demo copy>` (3440x1392 px). The workbench is early: the toolbar, tabbed sidebar, grid canvas, inspector and status bar are real, but with no schematic, layout or result set open the canvas shows its empty state.*

The schematic and layout canvases, painted from the deterministic draw-list goldens:

| Schematic scene | Layout scene |
|---|---|
| ![Schematic draw list](assets/preview/schematic_scene.svg) | ![Layout draw list](assets/preview/layout_scene.svg) |

*These two are renderings, not live screenshots: `assets/render_golden.py` paints `rust/icstudio-ui/tests/golden/{schematic_scene,layout_scene}.json` into SVG at the recorded coordinates, colours and text.*

### Run it yourself

```bash
cd rust
cargo run -p icstudio-ui -- --project <project-root>            # desktop workbench
cargo run -p icstudio-ui -- --headless --project <project-root>
cargo test -p icstudio-ui                                      # scenes, goldens, workbench
```

A project root is a directory containing `.icstudio/project.icst`; `rust/oracle/project/expected-final.icst` is the recorded demo snapshot. Regenerate the SVG previews from the repository root with `python3 assets/render_golden.py`.

## Current implementation state

ICStudio is **pre-alpha**. Live truth is **21.00/100** in [`.project/truth.json`](.project/truth.json), the authoritative source for milestone status; this section summarizes it.

- **M0–M1 `accepted`** at checkpoint `CP-RUST-M0-M1` (8.00/100, backed by cross-platform GitHub Actions CI run `47992682890` on `1e3bfc4`): Rust + gpui stack and factory (M0) and design kernel / headless skeleton (M1).
- **M2 `accepted`** at checkpoint `CP-RUST-M2-GATES` (CI run `51560230019` on `d193e5b`): schematic-to-reference-simulation slice.
- **M3–M7 `in-progress`** (0.0 completion credit until their remaining mandatory gates close): the Rust workspace implements schematic/layout/waveform/ADE/SPICE/DRC/LVS/PEX/multi-physics slices, CLI/MCP parity, and the `icstudio-ui` desktop workbench (verified locally at `0a5807d`, including macOS computer-use GUI QA and 4097 workspace tests), while [`.project/validation/acceptance-review.toml`](.project/validation/acceptance-review.toml) records remaining internal work and external blockers (real open-PDK data, independent QA, signed baselines, second MCP host, external KLayout/ngspice/OpenVAF cross-checks).
- **M8 `not-started`** (0.0 completion credit; [`.project/validation/m8-release-gates.toml`](.project/validation/m8-release-gates.toml) records `release_ready = false`). Historical tag `v1.0.0-rc.1` records a reproducible macOS build ([`.project/validation/artifact-reproducibility.toml`](.project/validation/artifact-reproducibility.toml)) rather than a 1.0 release.

The Java 25 + Swing stack (ADR-0001) was retired under ADR-0002; the Rust workspace is the only stack.

## Workspace

| Crate | What it does |
|---|---|
| `icstudio-project` | Project model, deterministic codec and store, GDSII record framing |
| `icstudio-command` | Revision-checked transactions, write-ahead journal, crash recovery |
| `icstudio-geometry` | Exact signed 64-bit rectangles and the reference spatial index |
| `icstudio-connectivity` | Connectivity contract types (net merging), plus PDK-free ERC and antenna-ratio checks |
| `icstudio-experiment` | Experiment contract types |
| `icstudio-pdk` | PDK metadata, layers, model references, primitive-device packages |
| `icstudio-netlist` | Structural SPICE netlist IR, bounded parser and canonical writer |
| `icstudio-results` | Exact IEEE-754 result codec and store |
| `icstudio-platform` | Strict JSON, programme evidence services, licence policy |
| `icstudio-worker` | Versioned RPC envelopes and the isolated worker process |
| `icstudio-cli` | Headless command-line surface over the shared services |
| `icstudio-mcp` | Model Context Protocol stdio gateway over the shared services |
| `icstudio-schematic` | Schematic IR, connectivity and hierarchical netlisting |
| `icstudio-spice` | Native SPICE engine (MNA, Newton iteration, DC/AC/transient) |
| `icstudio-models` | Compact MOS device models (Level-1 / BSIM4-subset cards) and device-model packages for the native SPICE engine |
| `icstudio-waveform` | Waveform calculator over exact result signals |
| `icstudio-drc` | Native design-rule checking over the layout model |
| `icstudio-lvs` | Native layout-versus-schematic extraction and matching |
| `icstudio-pex` | Parasitic extraction and back-annotation |
| `icstudio-parity` | Parity and convergence audit harness for the solver stack (registry of engine checks and convergence studies, recorded audit JSON) |
| `icstudio-ui` | gpui + gpui-kit workbench (project, schematic, layout, waveform) |

## Developer commands

The toolchain is stable Rust 1.100.1, pinned in [`rust/rust-toolchain.toml`](rust/rust-toolchain.toml) with the clippy and rustfmt components. The Cargo workspace lives in `rust/`, so either run commands from there or pass `--manifest-path rust/Cargo.toml`:

```bash
cd rust
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt --all -- --check
```

Production desktop targets are **Windows 11, macOS, and Linux** (`docs/CONSTITUTION.md` §7.3). Linux needs the system libraries CI installs (X11/Wayland, Vulkan, fontconfig); the apt line and the Xvfb/Vulkan-ICD note for a headless GUI are in [`CONTRIBUTING.md`](CONTRIBUTING.md#1-prerequisites).

The [`justfile`](justfile) wraps the same tasks: `just bootstrap`, `just test-fast`, `just verify`, `just ci`.

CLI, MCP gateway and workbench:

```bash
# Headless CLI (every mutation takes --expected-revision)
cargo run -p icstudio-cli -- project create --path demo.icstudio --name demo
cargo run -p icstudio-cli -- project show --path demo.icstudio
cargo run -p icstudio-cli -- truth

# MCP stdio gateway; configure ICSTUDIO_PROJECT_ROOT and ICSTUDIO_ACTIVE_PROJECT
cargo run -p icstudio-mcp

# Desktop workbench, or its authoritative headless summary
cargo run -p icstudio-ui -- --project demo.icstudio
cargo run -p icstudio-ui -- --headless --project demo.icstudio
```

Every mutating command validates the caller's expected revision, so a stale edit fails instead of silently overwriting newer project state.

## Conformance oracle

`rust/oracle/` holds the recorded M1 kernel corpus (project, geometry, PDK, netlist, results, formats, RPC, worker, MCP, CLI and evidence transcripts). The Rust test suite replays it as a differential oracle, comparing byte-for-byte or message-for-message. Do not edit the fixtures.

## Contributing

Contributions are welcome under the MIT licence. Start with [CONTRIBUTING.md](CONTRIBUTING.md) for prerequisites, build/test commands, the clean-room rules, code style and the workpack/checkpoint workflow, and see [ROADMAP.md](ROADMAP.md) for the honest state of the road to 1.0 and the post-1.0 plan.

## Licence

Project-owned code and documentation are licensed under the [MIT License](LICENSE). gpui and gpui-kit are Apache-2.0; every dependency needs licence evidence and must pass the policy in `icstudio_platform::licence::LicencePolicy` (`cargo run -p icstudio-cli -- license-check`). See `docs/CONSTITUTION.md` for third-party, clean-room, PDK, model and solver provenance requirements.
