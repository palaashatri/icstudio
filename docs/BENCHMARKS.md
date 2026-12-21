# ICStudio benchmarks and parity harness

The parity harness is `icstudio-parity` (`rust/icstudio-parity`). It is a
registry of checks: each check drives a real engine through its public API on
a small analytic or independent-reference case and records the expected value,
the measured value, the tolerance, and the outcome. Convergence studies add
resolution sweeps with an error sequence and the observed order. The run is
deterministic and is rendered as text or JSON (`rust/icstudio-parity/src/lib.rs`
module docs).

Recorded state at the time of writing (`.project/validation/parity-audit.json`):

- 32 checks, 32 passed, 0 failed, across 11 engine families
  (`drc` 4, `em3d` 1, `emir` 2, `experiment` 1, `lvs` 2, `mcp` 4, `models` 1,
  `pex` 6, `photonics` 2, `spice` 7, `thermal` 2);
- 6 convergence studies.

These are bounded reference measurements, not a proof that the engines are
correct for arbitrary inputs, and not foundry signoff.

---

## 1. Running the harness

```bash
cd rust

# Human-readable run (also writes the audit file)
cargo run -p icstudio-parity -- --format text

# JSON on stdout
cargo run -p icstudio-parity -- --format json

# Write the audit somewhere else
cargo run -p icstudio-parity -- --audit /tmp/parity-audit.json

# Verify the recorded audit instead of rewriting it
cargo run -p icstudio-parity -- --check

# Record or verify the signed benchmark baseline
cargo run -p icstudio-parity -- --record-baseline .project/benchmarks/baseline.toml
ICSTUDIO_BASELINE_KEY=<key> cargo run -p icstudio-parity -- \
    --record-baseline .project/benchmarks/baseline.toml
cargo run -p icstudio-parity -- --verify-baseline .project/benchmarks/baseline.toml

# Harness acceptance tests
cargo test -p icstudio-parity
```

CLI semantics (`rust/icstudio-parity/src/main.rs`):

| Flag | Meaning |
|---|---|
| `--format json\|text` | Output format (default `text`) |
| `--audit PATH` | Where the audit is written/read (default `.project/validation/parity-audit.json`) |
| `--check` | Compare the recorded audit at `--audit` with a fresh run instead of overwriting it |
| `--record-baseline PATH` | Record every measurement into a baseline; signs it when `ICSTUDIO_BASELINE_KEY` is set |
| `--verify-baseline PATH` | Recompute the harness, check the baseline manifest and signature, and fail on drift |

The exit code is non-zero when any check or convergence study fails, when
`--check` finds the recorded audit stale, or when baseline verification fails.
`--record-baseline` and `--verify-baseline` are mutually exclusive.

Two hidden evidence modes are deliberately absent from the usage text and
documented in `rust/icstudio-parity/src/resource.rs`:

- `--stress [--project DIR]` - a bounded heavy 3D field-extraction workload
  used by cancellation/SIGTERM/SIGKILL/CPU-limit tests; it opens the project
  read-only and never writes.
- `--field-bench SPACING` - one field extraction at a given mesh spacing,
  printing mesh size and solve statistics for wall-time/peak-memory scaling.

Both are deterministic in their solver inputs; only the measured timings and
memory depend on the host.

In CI (`.github/workflows/ci.yml`) the harness runs as
`cargo run -q --manifest-path rust/Cargo.toml -p icstudio-parity -- --audit artifacts/parity-audit.json`
and the baseline is checked with `--verify-baseline .project/benchmarks/baseline.toml`.

## 2. Accuracy envelopes

`.project/validation/accuracy-envelopes.toml` is the published contract of
what each engine supports and where it stops being accurate. There is one
`[[engine]]` block per audited solver family:

```toml
[[engine]]
id = "spice"
crate = "icstudio-spice"
version = "0.1.0"
supported_analyses = [
  { name = "DC operating point (Newton with source stepping)", source = "rust/icstudio-spice/src/lib.rs::Circuit::operating_point" },
]
accuracy_limits = [
  { statement = "...", source = "..." },
]
unsupported_constructs = [
  { construct = "...", source = "..." },
]
```

How to read it:

- **`supported_analyses`** - what the engine actually does, each with the
  module doc, public item, or test that backs the claim.
- **`accuracy_limits`** - the specific numerical or modelling limits (solver
  order, tolerances, bounded device models, caps, mesh conventions).
- **`unsupported_constructs`** - what is deliberately not implemented. These
  are stated limits, not hidden disagreements.

The harness test
`rust/icstudio-parity/tests/parity.rs::the_accuracy_envelopes_cover_every_engine_with_sourced_claims`
requires every engine in the parity registry to have a block, every block to
carry `version`, `supported_analyses`, `accuracy_limits`, and
`unsupported_constructs`, and every claim line to carry `source = `.

Envelopes describe **bounded reference implementations**, not qualified
foundry signoff claims (file header). A per-engine summary is in
[`docs/KNOWN-LIMITS.md`](KNOWN-LIMITS.md).

### Tolerance semantics

A parity check is one of:

- **relative**: passes when `|measured - expected| <= tolerance * |expected|`
  (`Check::relative`);
- **absolute**: passes when `|measured - expected| <= tolerance`
  (`Check::absolute`);
- **custom**: a caller-decided criterion (one-sided bound, set equality, ...)
  stated in the record's `detail` (`Check::custom`).

Pass/fail always uses the raw in-memory value; the recorded audit rounds only
for storage.

## 3. Reading the audit JSON

The JSON audit (`Audit::to_json`) has this shape:

```json
{
  "tool": "icstudio-parity",
  "toolVersion": "0.1.0",
  "summary": { "checks": 32, "passed": 32, "failed": 0, "convergenceStudies": 6 },
  "engines": [
    { "engine": "drc", "checks": 4, "passed": 4, "failed": 0 }
  ],
  "checks": [
    {
      "engine": "em3d",
      "name": "one_dimensional_wave_impedance",
      "expected": 376.7303135,
      "measured": 367.9014298,
      "tolerance": 0.05,
      "passed": true,
      "detail": "|E/H| of a one-dimensional TEM pulse windowed around its first arrival; criterion < 5% from eta0"
    }
  ],
  "convergence": [
    {
      "engine": "spice",
      "case": "rc_step",
      "parameter": "timeStep",
      "values": [0.0001, 0.00005, 0.000025, 0.0000125, 0.00000625, 0.000003125],
      "errors": [0.01766384852, 0.009010041966, 0.004551182791, 0.002287345853, 0.00114663903, 0.0005740646058],
      "observedOrder": 0.9981262791,
      "passed": true,
      "verdict": "backward Euler is first order at a fixed time; observed order 0.9981262791 (inside the accepted 0.9..1.1 window)"
    }
  ]
}
```

(These entries are quoted from the recorded `.project/validation/parity-audit.json`;
the surrounding `engines` array is elided.)

Field notes:

- `summary` is the roll-up; `engines` gives per-family counts (sorted by name).
- `checks` are sorted by engine then name. `expected`/`measured`/`tolerance`
  are numbers rounded to 10 significant decimal digits
  (`RECORD_SIGNIFICANT_DIGITS`), so the file stays byte-comparable across
  platforms; pass/fail in the record is the raw-value outcome.
- `detail` states what was measured and the exact pass criterion.
- `convergence` records are sorted by engine, case, then parameter.
- Comparing a recorded audit with a fresh run (`--check` or
  `Audit::record_differences`) requires check count, engine/name identity, and
  pass/fail to match exactly, and numeric fields to agree within
  `RECORD_RELATIVE_TOLERANCE = 1e-8` relative. Prose details are not compared.

## 4. Convergence-study format

Each `ConvergenceRecord` is:

| Field | Meaning |
|---|---|
| `engine`, `case`, `parameter` | Identity of the study, e.g. `em3d` / `vacuum_wave_speed` / `fdtdCells` |
| `values` | The swept resolution parameter, one entry per run |
| `errors` | The measured error against the analytic/reference value, same length |
| `observedOrder` | Order `p` from the last refinement pair above round-off: `ln(e_prev/e_last) / ln(h_prev/h_last)` (parameter ratio), or `null` |
| `passed` | Outcome of the study's expectation |
| `verdict` | Prose: the expectation and whether the measured order was inside it |

A study asserts one of two expectations (`rust/icstudio-parity/src/convergence.rs`):

- **Order** - `observedOrder` must fall in an accepted window, e.g. SPICE
  backward-Euler transient `0.9..1.1`, EM3D Yee dispersion `1.5..2.5`,
  Monte Carlo standard error `0.35..0.65`.
- **Plateau** - errors must be non-increasing from an index within a relative
  slack, or already below a round-off floor (used where the discretisation is
  mesh-exact up to solver tolerance, e.g. the interface-aligned thermal slab
  and the parallel-plate 2.5D capacitance).

The six registered studies are `spice/rc_step/timeStep`,
`pex/parallel_plate_capacitance/meshSpacing`, `thermal/slab_resistance/meshSpacing`,
`em3d/vacuum_wave_speed/fdtdCells`, `photonics/ring_fsr/ringRadius`, and
`experiment/normal_mean/sampleCount`.

## 5. Baseline

`.project/benchmarks/baseline.toml` records every check's `engine`, `name`,
`value`, and `tolerance` plus the harness version. Integrity is two-layered
(`rust/icstudio-parity/src/baseline.rs`):

- `manifest_sha256` - SHA-256 of the canonical payload (everything except the
  signature and manifest line), so any edit is detectable;
- `signature` - `"unsigned"`, or `"hmac-sha256:<hex>"` when
  `ICSTUDIO_BASELINE_KEY` was supplied at record time. The real key is
  user-provided and never stored in the repository.

`--verify-baseline` recomputes the harness and fails when a recorded check is
missing, a new check is unrecorded, or a measurement drifts by more than
`tolerance * max(|recorded|, 1)` (exact when tolerance is 0). The currently
archived baseline is **unsigned**
(`signature = "unsigned"`, `manifest_sha256 =
022893324e150667114e437e8a6ef233b1e9dad0a26382201eef5036a616f531`).

## 6. Known limits of the benchmark evidence

- The audit is a regression net over the registered checks, not a coverage
  proof: an engine can be correct on the registered case and wrong elsewhere.
- Recorded numbers are rounded to 10 significant digits and compared with a
  `1e-8` relative tolerance, so a real change smaller than that would not be
  detected - by design, to absorb platform `libm` differences.
- The baseline is unsigned; signing requires the user-provided key.
- No real open-PDK data or external cross-check tool (KLayout, Magic/Netgen,
  gdstk, OpenVAF) is present in this environment, so cross-tool validation is
  pending - the oracle adapters for ngspice/Xyce skip when the binary is
  absent.
- Convergence studies exist only for engines with a public resolution
  parameter; exact integer-geometry engines (DRC, LVS) and the direct EM/IR
  solve are covered by envelopes instead.
- The MCP engine is audited separately (`.project/validation/mcp-audit.toml`,
  44 cases) as well as by the 4 parity `mcp` checks; the parity audit's
  `mcp` family is not a second-host interoperability claim.

## 7. Where the evidence lives

| Record | Path |
|---|---|
| Parity audit | `.project/validation/parity-audit.json` |
| Signed benchmark baseline | `.project/benchmarks/baseline.toml` |
| Accuracy envelopes | `.project/validation/accuracy-envelopes.toml` |
| MCP audit | `.project/validation/mcp-audit.toml` |
| Schema freeze | `.project/validation/schema-freeze.toml` |
| Harness acceptance tests | `rust/icstudio-parity/tests/{parity,audits,baseline,resource,capabilities}.rs` |

Key test names: `the_registry_runs_and_every_check_passes`,
`every_engine_family_is_represented`, `every_convergence_study_passes`,
`two_runs_are_byte_identical`, `the_audit_json_round_trips`,
`the_recorded_audit_matches_a_fresh_run`,
`last_bit_perturbations_do_not_change_the_record`,
`a_real_value_change_is_still_detected`,
`the_accuracy_envelopes_cover_every_engine_with_sourced_claims`,
`a_deliberately_broken_check_is_reported_as_failed`, and
`the_binary_writes_an_audit_and_checks_it`.
