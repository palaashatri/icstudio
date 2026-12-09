# Contributing to ICStudio

ICStudio is an MIT-licensed, local-first custom-IC design and signoff platform built clean-room from public material. Contributions are welcome, but this is a pre-alpha engineering programme with strict evidence rules: a change counts when its tests pass and its evidence is recorded, not when it looks finished.

Read these first:

- [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md) - the product, solver, architecture, legal and milestone contract (start with sections 1-3 for scope and clean-room rules);
- [`AGENTS.md`](AGENTS.md) - commands, rules and workflow for coding agents and humans alike;
- [`ROADMAP.md`](ROADMAP.md) - where the project is and where it is going.

## 1. Prerequisites

- **macOS** for the current scope. The desktop workbench and the recorded release artifacts are macOS (`aarch64-apple-darwin`), and the M6/M7/M8 evidence review is macOS-only. [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md) §7.3 also names Windows 11 and Linux as production targets, and CI runs Ubuntu and Windows jobs, but those are recorded CI runs, not part of the current acceptance review.
- **Rust 1.100.1** (stable) with Cargo. The repository pins exactly that version in `rust/rust-toolchain.toml` (channel `1.100.1` plus the `clippy` and `rustfmt` components), so `rustup` selects it automatically; CI installs the same version (`.github/workflows/ci.yml`, "Install pinned Rust toolchain"). An older stable toolchain fails in a dependency with an unhelpful `trim_prefix_suffix` error, which is why the pin exists.
- **Linux system libraries** (the UI crates link X11/Wayland, Vulkan and fontconfig). On Debian/Ubuntu:
  ```bash
  sudo apt-get update
  sudo apt-get install -y libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev \
    libx11-xcb-dev libxcb1-dev libxcb-render0-dev libxcb-shape0-dev \
    libxcb-xfixes0-dev libegl1-mesa-dev libgl1-mesa-dev libvulkan-dev \
    mesa-vulkan-drivers pkg-config libfontconfig1-dev
  ```
  Running the GUI headlessly additionally needs Xvfb plus a Vulkan ICD (lavapipe, shipped by `mesa-vulkan-drivers`). These are the packages CI installs; they were not re-derived here.
- **`just`** (the justfile runner) is optional but convenient; the Cargo commands are canonical.
- **Docker** is optional: `Dockerfile.build` is a reproducible Linux Rust factory image (`rust:1.100.1-slim-bookworm`).
- No Java or Maven. The Java 25 + Swing application was retired and removed under ADR-0002; the Rust workspace is the only stack.
- External tools (ngspice, Xyce, KLayout, Magic, Netgen) are optional oracles only: the oracle-comparison tests skip when the binary is absent (recorded in the P0 rank 5 note of `.project/validation/acceptance-review.toml`).

## 2. Build, test and lint

The Cargo workspace is rooted at `rust/`. Run commands from there (or pass `--manifest-path rust/Cargo.toml`):

```bash
cd rust
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

A single crate, for example:

```bash
cargo test -p icstudio-platform
```

The [`justfile`](justfile) wraps the same tasks and is run from the repository root:

```bash
just bootstrap        # fetch locked dependencies
just build            # cargo build --workspace
just test-fast        # cargo test --workspace
just verify           # tests + clippy -D warnings + fmt --check
just ci               # verify + validate + license-check + truth + baseline-check
just validate         # validate .project/, schemas and the MCP lock
just truth            # print the conservative truth score
just capabilities     # print the capability matrix
just license-check    # MIT project licence + dependency allowlist
just package 0.1.0    # deterministic release archive (also: just installers 0.1.0)
just release-check    # ci + SBOM gate + verification of packaged artifacts
```

Running the products:

```bash
cd rust
cargo run -p icstudio-cli -- project show --path demo.icstudio
cargo run -p icstudio-cli -- truth
cargo run -p icstudio-ui -- --headless --project demo.icstudio
cargo run -p icstudio-mcp     # configure ICSTUDIO_PROJECT_ROOT / ICSTUDIO_ACTIVE_PROJECT
```

The Linux factory image used by CI:

```bash
docker build --file Dockerfile.build --tag icstudio-implementation:ci .
docker run --rm icstudio-implementation:ci truth
```

## 3. Repository layout

| Path | What it is |
|---|---|
| `rust/` | The authoritative Cargo workspace (21 member crates, `rust/Cargo.toml`, committed `rust/Cargo.lock`) |
| `rust/oracle/` | Recorded M1 conformance corpus replayed as a differential oracle - **do not edit the fixtures** |
| `rust/icstudio-parity/` | Parity harness: registry of checks, convergence studies and the benchmark baseline verifier |
| `rust/icstudio-*/` | One crate per subsystem: project, command, geometry, connectivity, experiment, pdk, netlist, results, platform, worker, cli, mcp, schematic, spice, models, waveform, drc, lvs, pex, ui |
| `schemas/` | Language-neutral project/RPC/result/PDK/UI-snapshot contracts; `schemas/FROZEN` and `.project/validation/schema-freeze.toml` freeze them |
| `.project/` | Engineering state: `truth.json`, `capabilities.json`, `workpacks/`, `decisions/` (ADRs), `checkpoints/`, `validation/`, `benchmarks/`, `design/` |
| `docs/` | `CONSTITUTION.md`, `MCP.md`, `PDK-SDK.md`, `BENCHMARKS.md`, `KNOWN-LIMITS.md` |
| `assets/` | Branding, preview images and `render_golden.py` |
| `toolchains/` | Locked toolchain/protocol manifests (`mcp.lock`) |
| `justfile`, `Dockerfile.build` | Convenience recipes and the reproducible Linux factory image |

`docs/CONSTITUTION.md` §6 sketches the long-term repository layout; the working tree currently contains the subset above, so trust `ls` over the sketch.

## 4. Clean-room rules

ICStudio is built only from public material. Before you write code, read §3 of the constitution.

**Never use:** proprietary Cadence, Synopsys or Siemens binaries or documentation behind a licence wall; leaked code, rule decks, PDKs, models or documentation; NDA material; decompiled or disassembled commercial binaries; commercial test suites; behaviour obtained by violating licence terms.

**Allowed inputs:** public standards and specifications, peer-reviewed papers and books, public product descriptions for broad capabilities, open-source implementations under compatible licences, open PDKs and openly licensed models, public benchmark suites, independently created circuits/layouts/meshes/expected results, analytical and manufactured-solution tests, and black-box comparison with tools that legally permit it.

Additional rules:

- GPL/LGPL/MPL tools stay **external processes or differential-test oracles** unless a legal review approves otherwise; never copy or statically link their code into MIT components.
- Proprietary dialects are out of bounds (Spectre netlists, SKILL/OCEAN). Use open formats: SPICE3, Verilog-A LRM, GDSII/OASIS, LEF/DEF, Liberty, VCD/FST, SPEF, SDC.
- PDK data ships as separately versioned external packs with their own notices - never vendored into the MIT repository.
- Record provenance in the workpack's `clean_room` section (`proprietary_inputs_used: false`, `public_sources: [...]`). If you may have been contaminated, disclose it; maintainers may isolate you from the affected track.

## 5. No fake capability

This is the core evidence rule (constitution §13.2, §16):

- A solver, editor or format counts only when its **acceptance tests pass**. Scaffolds and interfaces are `planned`, not `implemented`.
- **Tests before claims.** Do not raise `.project/truth.json` or a capability status in `.project/capabilities.json` without the evidence the constitution asks for. Truth only moves at accepted checkpoints, and accepted checkpoints are immutable: record new evidence in a new checkpoint, never by editing an existing hashed state.
- Describe only what you verified. If a check was not run, say "not run"; never present an estimate as a measurement.
- CI regenerates the capability report and parity audit from state (`cargo run -p icstudio-cli -- capabilities`, `cargo run -p icstudio-parity -- --audit ...`, `--verify-baseline .project/benchmarks/baseline.toml`). Do not hand-write evidence.

## 6. Workpacks, validation records and checkpoints

Every task is a bounded work package: `.project/workpacks/WP-XXXX.yaml`, with the manifest fields from constitution §13.4 - `id`, `title`, `capability`, `milestone`, `status` (`proposed|blocked|ready|active|review|accepted|rejected|paused`), `priority`, `owner`, `reviewer`, `qa_owner`, `depends_on`, `contracts`, `allowed_paths`, `forbidden_paths`, `acceptance` (commands, tests, performance budget), `clean_room`, `artifacts`, `checkpoint`. If the allowed paths are insufficient or the contracts are ambiguous, stop and propose a manifest amendment instead of editing unrelated areas.

Validation records live in `.project/validation/` as TOML/JSON with an explicit status vocabulary and evidence paths, for example:

- `.project/validation/m8-release-gates.toml` - M8 release-gate status (`evidenced`, `partially-evidenced`, `failed`) with the evidence behind each gate;
- `.project/validation/artifact-reproducibility.toml` - two-build SHA-256 comparison;
- `.project/validation/acceptance-review.toml` - M6/M7 gate review and the external-blocker list;
- `.project/validation/parity-audit.json` and `.project/benchmarks/baseline.toml` - parity results and the frozen baseline.

A validation record may only cite paths that exist and outcomes that were actually produced. "Evidenced" requires a test or recorded artifact; otherwise use `partially-evidenced` or leave it open.

Checkpoints (constitution §18):

```bash
just checkpoint CP-<MILESTONE>-<LABEL>   # snapshot accepted state
just resume-check CP-<MILESTONE>-<LABEL> # verify tree compatibility
```

Checkpoint manifests are JSON under `.project/checkpoints/`. Architecture or stack changes go through an ADR in `.project/decisions/` (for example ADR-0002 for the Rust + gpui stack).

## 7. Branch and pull-request workflow

- **Never push to `main`.**
- Use a short-lived branch: `wp/WP-XXXX-short-name` (constitution §13.5), or `implementation/<area>` / `claude/<topic>` as listed in `AGENTS.md`.
- One workpack per PR where possible; update its `status` and evidence in the same PR.
- In the PR description, list the commands you ran and their results.
- `docs/CONSTITUTION.md` §13.6 defines three merge trains: fast (docs/tests), core (shared libraries), schema (formats, RPC, PDK, results, public API). Schema-train changes need architecture approval, migration tests and two independent reviewers.
- Definition of done (from `AGENTS.md`): `cargo test --workspace`, `cargo clippy --workspace --all-targets` and `cargo fmt --all -- --check` pass; new behaviour has tests; `.project/` reflects the change; nothing claims more than the tests show. Cross-platform CI is required before milestone credit.

## 8. Code style

- Rust edition **2024**; each crate declares `license = "MIT"` and `publish = false`.
- **No `unsafe`**: every crate manifest sets `[lints.rust] unsafe_code = "forbid"`.
- Write `//!` module documentation and `///` item documentation, and keep them true when behaviour changes.
- **Deterministic and exact**: integer geometry, stable 128-bit IDs, revision-checked transactions, deterministic serialization and ordering. No floating-point geometry and no non-deterministic ordering in persisted data.
- Pin dependencies and provide licence evidence; the SBOM licence policy (`icstudio-platform::LicencePolicy`) must pass (`just license-check`).
- Add tests with the code: unit tests, integration tests under `<crate>/tests/`, and oracle replay where a recorded corpus exists.
- Do not add planning or status Markdown files. Engineering state goes in `.project/` or the constitution. (`CONTRIBUTING.md` and `ROADMAP.md` exist because the M8 milestone objective explicitly asks for contributor onboarding and a post-1.0 roadmap.)

## 9. Licence and sign-off

Contributions are accepted under the MIT licence (inbound = outbound, no CLA). Sign off commits with the Developer Certificate of Origin:

```bash
git commit -s
```

Original code, schemas, examples and documentation are MIT; third-party material keeps its own licence and must carry provenance.

## 10. Where to ask questions

- Read the docs first: [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md), [`AGENTS.md`](AGENTS.md), [`docs/MCP.md`](docs/MCP.md), [`docs/PDK-SDK.md`](docs/PDK-SDK.md), [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md), [`docs/KNOWN-LIMITS.md`](docs/KNOWN-LIMITS.md) and the ADRs in `.project/decisions/`.
- Open an issue or discussion on the project's GitHub repository. No chat or support channel is recorded in this repository, so GitHub is the documented venue.
- For a change that spans contracts or the stack, open an ADR/workpack proposal before writing code.
