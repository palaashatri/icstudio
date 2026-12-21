# ICStudio

ICStudio is an MIT-licensed, local-first custom-IC design and signoff platform under active clean-room development. It is pre-alpha: the Java 25 + Swing workbench, headless CLI and read-only MCP gateway share one authoritative project model, with no schematic editor, simulator, DRC or LVS yet. The product, solver, architecture and milestone contract is [docs/CONSTITUTION.md](docs/CONSTITUTION.md).

## Features

- Reproducible JDK 25 factory: Maven Wrapper, Temurin 25 image, CycloneDX SBOM and a dependency licence allowlist enforced in CI
- Library/cell/view project hierarchy with stable 128-bit IDs and deterministic serialization
- Revision-checked transactions with a write-ahead journal and crash recovery
- Exact signed 64-bit rectangle geometry, a reference spatial index and an accepted one-million-shape baseline
- Versioned worker protocol with an isolated worker JVM; a worker crash cannot corrupt project state
- Headless CLI and read-only MCP gateway sharing the same project services and revision
- Swing workbench with the ICStudio design system and a Skia-rendered engineering canvas
- PDK metadata, structural SPICE netlist IR, an exact IEEE-754 result store and GDSII record framing
- Conformance suite replaying the recorded Rust M1 behaviour

## Requirements

- JDK 25
- [`just`](https://github.com/casey/just)
- On Linux: `libegl1` and `libgl1` (Skia links against them)

## Build

```bash
just bootstrap
just test-fast
just verify
```

Without `just`, use the Maven Wrapper directly: `./mvnw -B -ntp verify` (on Windows, `.\mvnw.cmd -B -ntp verify`).

## Run

Open the desktop workbench on an existing project:

```bash
just studio --project demo.icstudio
```

In a headless environment, `just studio` prints the authoritative summary instead of opening a window.

## Usage

Create a project and apply revision-safe hierarchy edits with the CLI:

```bash
just cli project create --path demo.icstudio --name demo
just cli project show --path demo.icstudio

just cli project add-library --path demo.icstudio --name analog --expected-revision 0
just cli project add-cell --path demo.icstudio --library analog --name inverter --expected-revision 1
just cli project add-view --path demo.icstudio --library analog --cell inverter \
  --name schematic --kind schematic --expected-revision 2
```

Every mutating command validates the caller's expected revision: a stale edit fails rather than silently overwriting newer project state.

## License

MIT. See [LICENSE](LICENSE).
