# ICStudio Rust workspace tasks (ADR-0002). The Cargo workspace is rooted at rust/.
cargo := "cargo --manifest-path rust/Cargo.toml"

# List the available recipes.
default:
    @just --list

# Fetch every locked dependency into the local Cargo cache.
bootstrap:
    {{cargo}} fetch

# Build every workspace crate.
build:
    {{cargo}} build --workspace

# Fast test pass over the whole workspace.
test-fast:
    {{cargo}} test --workspace

# The definition of done: tests, lints, and formatting.
verify: test-fast
    {{cargo}} clippy --workspace --all-targets -- -D warnings
    cd rust && cargo fmt --all -- --check

# Recorded M1 geometry baseline (differential oracle under rust/oracle/geometry).
test-m1-geometry:
    {{cargo}} test -p icstudio-geometry

# Headless CLI. Example: just cli project show --path demo.icstudio
cli *ARGS:
    {{cargo}} run -q -p icstudio-cli -- {{ARGS}}

# Stdio MCP smoke test: send one JSON-RPC initialize request and print the response.
mcp-smoke:
    cd rust && printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"just","version":"0"}}}' | cargo run -q -p icstudio-mcp

# Desktop workbench. Example: just studio --project demo.icstudio
studio *ARGS:
    {{cargo}} run -q -p icstudio-ui -- {{ARGS}}

# Validate the programme state (.project/, schemas, MCP lock).
validate:
    {{cargo}} run -q -p icstudio-cli -- validate

# Print the conservative truth score.
truth:
    {{cargo}} run -q -p icstudio-cli -- truth

# Print the evidence-backed capability matrix.
capabilities:
    {{cargo}} run -q -p icstudio-cli -- capabilities

# Record a checkpoint: just checkpoint CP-RUST-M1-KERNEL
checkpoint name:
    {{cargo}} run -q -p icstudio-cli -- checkpoint --name {{name}}

# Verify a checkpoint is compatible with the current tree: just resume-check CP-RUST-M1-KERNEL
resume-check name:
    {{cargo}} run -q -p icstudio-cli -- resume-check --checkpoint {{name}}

# Enforce the MIT project licence and the permissive dependency allowlist.
license-check:
    {{cargo}} run -q -p icstudio-cli -- license-check

# Everything CI runs locally.
ci: verify validate license-check truth
