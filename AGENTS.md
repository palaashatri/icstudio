# AGENTS.md — ICStudio

ICStudio is an MIT-licensed, local-first custom-IC design and signoff environment (long-term goal: a clean-room alternative to a Virtuoso-class flow). It is **pre-alpha**: the Rust workspace has a project and geometry kernel, native SPICE/DRC/LVS/PEX engines, a CLI and MCP surface, and a gpui workbench with schematic, layout, and waveform views, but the full qualified design flow and tapeout evidence do not exist yet.

This file is the short instruction sheet for coding agents. The full product, solver, architecture, legal and milestone contract is [`docs/CONSTITUTION.md`](docs/CONSTITUTION.md). Machine-readable state lives in `.project/` (`truth.json`, `capabilities.json`, `workpacks/`, `decisions/`, `checkpoints/`).

## Current state

- **One authoritative stack: Rust + gpui + gpui-kit** (ADR-0002, `.project/decisions/ADR-0002-rust-gpui-pivot.toml`). The Cargo workspace is rooted at `rust/Cargo.toml`; the desktop is `icstudio-ui` (gpui-kit 0.12.0), and `icstudio-cli`/`icstudio-mcp` delegate to the same Rust services.
- The Java 25 + Swing application of ADR-0001 was **retired and removed** at migration phase R3. There is no `java/`, `pom.xml`, `mvnw`, or Maven wrapper; the Java history remains in git and in the ADR record. The recorded M1 behaviour survives as the conformance corpus at `rust/oracle/`.
- Live truth is **8.00/100** (`.project/truth.json`): **M0–M1 are `accepted`** (`CP-RUST-M0-M1`, CI run `47992682890`), **M2–M7 are `in-progress`** (`0.0` completion credit pending cross-platform CI on the updated branch and closure of remaining mandatory gates in `.project/validation/acceptance-review.toml`), and **M8 is `not-started`**.
- Start milestone work through a workpack. Do not raise a status in `truth.json` or `capabilities.json` without the evidence the constitution requires, including cross-platform CI across Windows 11, macOS, and Linux (`docs/CONSTITUTION.md` §7.3).

## Commands

Toolchain: Rust 1.100.1, pinned in `rust/rust-toolchain.toml` (with clippy and rustfmt), so `rustup` selects it automatically. Run commands from `rust/`. Linux system libraries (and Xvfb plus a Vulkan ICD for a headless GUI) are listed in [`CONTRIBUTING.md`](CONTRIBUTING.md#1-prerequisites).

```bash
cargo build --workspace
cargo test --workspace
cargo test -p icstudio-platform
cargo clippy --workspace --all-targets
cargo fmt --all                 # apply formatting
cargo fmt --all -- --check      # verify formatting
cargo run -p icstudio-cli -- project show --path DIR
cargo run -p icstudio-ui -- --headless --project DIR
cargo run -p icstudio-mcp
```

The root `justfile` wraps the same Cargo tasks (`just verify`, `just ci`, `just package <version>`, `just installers <version>`); the Cargo commands above are canonical.

## Repository layout

| Path | What it is |
|---|---|
| `rust/icstudio-project` | Project model, deterministic codec, store, and GDSII record framing |
| `rust/icstudio-command` | Revision-checked transactions, write-ahead journal, crash recovery |
| `rust/icstudio-geometry` | Exact integer rectangles and the reference spatial index |
| `rust/icstudio-connectivity`, `icstudio-experiment` | Net merging / ERC & antenna checks; corners, MC, yield, optimize, sensitivity |
| `rust/icstudio-pdk`, `icstudio-netlist`, `icstudio-results` | PDK metadata, structural SPICE IR, exact-bit result store |
| `rust/icstudio-platform` | Strict JSON reader, programme evidence services, SBOM licence policy |
| `rust/icstudio-worker` | Versioned RPC envelopes and the isolated worker process |
| `rust/icstudio-cli`, `icstudio-mcp` | Headless CLI and MCP gateway over the same services |
| `rust/icstudio-schematic`, `icstudio-spice`, `icstudio-waveform`, `icstudio-models` | Schematic IR/netlisting/symbols, native SPICE engine, waveform calculator, Level-1/BSIM4-subset/PCell models |
| `rust/icstudio-drc`, `icstudio-lvs`, `icstudio-pex`, `icstudio-parity` | Native DRC, LVS, parasitic/multi-physics extraction, parity & audit harness |
| `rust/icstudio-ui` | gpui + gpui-kit workbench, project/schematic/layout/waveform views |
| `rust/oracle` | Recorded M1 conformance corpus (differential oracle; do not edit fixtures) |
| `schemas/` | Language-neutral project, RPC, result, PDK and UI-snapshot contracts |
| `.project/` | Truth, capabilities, workpacks, ADRs, checkpoints |
| `docs/CONSTITUTION.md` | Full contract |

## Rules

1. **Clean room.** Never use Cadence, Synopsys or Siemens binaries, docs behind licence walls, leaked material, or proprietary PDK content. Public specs, papers, and open-source tools with compatible licences only (constitution §3).
2. **No fake capability.** A solver, editor or format counts only when its acceptance tests pass. Scaffolds and interfaces are `planned`, not `implemented`. Do not raise `.project/truth.json` or capability statuses without the evidence the constitution asks for.
3. **One authoritative state.** CLI, UI and MCP read and write the same project model through the same services; conformance tests check that they agree.
4. **Deterministic and exact.** Integer geometry, stable 128-bit IDs, revision-checked transactions, deterministic serialization. Do not introduce floating-point geometry or non-deterministic ordering in persisted data.
5. **Pin versions.** Do not add a dependency without licence evidence. Every workspace crate declares `license = "MIT"`; the SBOM licence policy (`icstudio-platform::LicencePolicy`) must pass.
6. Do not add planning or status Markdown files. Engineering state goes in `.project/` or the constitution.
7. **Change the stack through an ADR.** ADR-0002 (Rust + gpui + gpui-kit) is authoritative; do not rewrite stack policy in code or tests to work around a gate.

## Git workflow

- Never push to `main`. Use a short-lived branch (`implementation/<area>`, `claude/<topic>`), open a PR and wait for CI.
- One workpack (`.project/workpacks/WP-xxxx.yaml`) per PR where possible. Update its `status` and evidence in the same PR.
- In the PR description, list the commands you ran and their results.

## Definition of done for a change

- `cargo test --workspace`, `cargo clippy --workspace --all-targets`, and `cargo fmt --all -- --check` pass.
- New behaviour has tests. Cross-platform CI is still required before milestone credit.
- `.project/` reflects the change (workpack status, capability evidence). Nothing claims more than the tests show.
- Accepted checkpoints are immutable. Record new evidence in a new checkpoint, not by editing an existing one's hashed state.

## Where to read more in `docs/CONSTITUTION.md`

| Topic | Section |
|---|---|
| Scope, year-one tiers, what "parity" means | §1–2 |
| Legal and clean-room procedure | §3 |
| Architecture, process isolation, MCP boundary | §5 |
| Language/toolchain policy, ADR-0002 gates | §7 |
| Data model, transactions, files | §8 |
| PDKs | §9 |
| Solvers (SPICE, DRC, LVS, PEX, EM, …) | §10 |
| Workbench UX, automation/MCP | §11–12 |
| Milestone programme | §17 |
