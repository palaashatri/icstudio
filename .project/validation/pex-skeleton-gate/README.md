# PEX skeleton gate — real sky130 `inv_1` vs `--rules-from-extracttech`

Gate experiment for Slice B: the skeleton-deck generator in
`rust/icstudio-pex/src/deck.rs` (`pex_deck_text_from_extract`) and
the CLI flag pair
`pex run --rules-from-extracttech FILE --calma-file FILE`
(`rust/icstudio-cli/src/lib.rs`), exercised against the **real**
sky130A extract.tech and cifintech files and the real
`sky130_fd_sc_hd__inv_1` cell. Fixture bytes are generated at run
time into a temp directory by
[`make_inv1_fixture.py`](make_inv1_fixture.py) (the same klayout.db
strip as the LVS skeleton gate); nothing GDS/PDK is vendored in
this repository. This README records only numbers copied from
actual runs.

## Reproduce

```bash
# build the CLI first (from rust/)
cargo build -p icstudio-cli

# generate fixtures and run the whole gate (uses the klayout.db venv)
~/.local/share/icstudio-tools/venv/bin/python \
  .project/validation/pex-skeleton-gate/make_inv1_fixture.py --run
```

Optional overrides: `--gds`, `--extracttech`, `--calma-file`,
`--outdir`, `--cli`. Without `--run` the script only generates the
stripped fixture, prints a python-mirror census of the generator
rules over the real files, and prints a JSON report. Manual
equivalent: `project create`, `layout import --format gds`
(stripped GDS), then
`pex run --rules-from-extracttech <real sky130A-extract.tech>
--calma-file <real sky130A-cifin.tech>`.

Sources found on this machine for the recorded run (user-local,
not committed): `~/.ciel/ciel/sky130/versions/354ca965…/sky130A/…`
`libs.tech/magic/sky130A-extract.tech`,
`libs.tech/magic/sky130A-cifin.tech`,
`libs.ref/sky130_fd_sc_hd/gds/sky130_fd_sc_hd.gds`.

## Fixture generation (recorded numbers)

- Stripped GDS: cell `sky130_fd_sc_hd__inv_1` copied as the sole
  top cell, all other cells deleted, all text shapes erased:
  **54 shapes before strip, 8 text shapes erased, 46 shapes
  stored** on layout import, DBU 0.001 µm. Shapes on the
  skeleton-bound pairs in the cell: POLY 66/20 ×1, CONT 66/44 ×11,
  LI 67/20 ×6, MCON 67/44 ×6, MET1 68/20 ×2 (plus unbound layers
  such as NWELL 64/20, DIFF 65/20, PSDM 94/20, NSDM 93/44, … —
  20 shapes on unbound pairs extract nothing under this deck).
- No schematic/CDL fixture is needed: `pex run` without
  `--schematic` extracts the layout alone.

## Generated deck from the real files (exact text)

7 conductors, 6 contacts, 21 couplings. `<TAB>` is a literal tab.
Resist values are the default-variant (`variants (),(orig),(si)`)
milliohms/sq divided by 1000; capacitances are the default
`defaultareacap`/`defaultoverlap` aF/µm² divided by 1000. Note
`MET1` sheet **0.125 ohm/sq** (125 milliohms/sq ÷ 1000), as
expected, and `RDL` is absent: it has a default
`resist mrdl/metali 5` but no default `defaultareacap`, and the
generator emits a conductor only when both are found. The f64
renderings below (e.g. `0.016980000000000002`) are the Rust
generator's shortest-round-trip decimal for value/1000 and are
byte-identical to what the harness mirror prints.

```text
ICSTUDIO_PEX<TAB>1
conductor<TAB>POLY<TAB>66<TAB>20<TAB>48.2<TAB>0.10586
conductor<TAB>LI<TAB>67<TAB>20<TAB>12.8<TAB>0.036888
conductor<TAB>MET1<TAB>68<TAB>20<TAB>0.125<TAB>0.026009
conductor<TAB>MET2<TAB>69<TAB>20<TAB>0.125<TAB>0.01843
conductor<TAB>MET3<TAB>70<TAB>20<TAB>0.047<TAB>0.013292
conductor<TAB>MET4<TAB>71<TAB>20<TAB>0.047<TAB>0.009153
conductor<TAB>MET5<TAB>72<TAB>20<TAB>0.029<TAB>0.006785
contact<TAB>CONT<TAB>66<TAB>44
contact<TAB>MCON<TAB>67<TAB>44
contact<TAB>VIA1<TAB>68<TAB>44
contact<TAB>VIA2<TAB>69<TAB>44
contact<TAB>VIA3<TAB>70<TAB>44
contact<TAB>VIA4<TAB>71<TAB>44
coupling<TAB>LI<TAB>POLY<TAB>0.092869
coupling<TAB>MET1<TAB>POLY<TAB>0.045234
coupling<TAB>MET1<TAB>LI<TAB>0.11695
coupling<TAB>MET2<TAB>POLY<TAB>0.026372
coupling<TAB>MET2<TAB>LI<TAB>0.041047
coupling<TAB>MET2<TAB>MET1<TAB>0.14757
coupling<TAB>MET3<TAB>POLY<TAB>0.016980000000000002
coupling<TAB>MET3<TAB>LI<TAB>0.022057
coupling<TAB>MET3<TAB>MET1<TAB>0.036034
coupling<TAB>MET3<TAB>MET2<TAB>0.08854000000000001
coupling<TAB>MET4<TAB>POLY<TAB>0.010763
coupling<TAB>MET4<TAB>LI<TAB>0.012601000000000001
coupling<TAB>MET4<TAB>MET1<TAB>0.016187999999999998
coupling<TAB>MET4<TAB>MET2<TAB>0.022068
coupling<TAB>MET4<TAB>MET3<TAB>0.093081
coupling<TAB>MET5<TAB>POLY<TAB>0.007632
coupling<TAB>MET5<TAB>LI<TAB>0.008512
coupling<TAB>MET5<TAB>MET1<TAB>0.010010999999999999
coupling<TAB>MET5<TAB>MET2<TAB>0.011986
coupling<TAB>MET5<TAB>MET3<TAB>0.020466
coupling<TAB>MET5<TAB>MET4<TAB>0.070131
```

Census behind the deck (default variant section, bridged names):
resist milliohms/sq — LI 12800, MET1 125, MET2 125, MET3 47,
MET4 47, MET5 29, POLY 48200 (via `allpolynonres`), RDL 5 (via
`mrdl`, dropped: no areacap). Default areacap aF/µm² — LI 36.888,
MET1 26.009, MET2 18.430, MET3 13.292, MET4 9.153, MET5 6.785,
POLY 105.860 (via `*poly`). 21 of the 35 default `defaultoverlap`
lines map both sides to emitted conductors; the rest name the
well/active planes (`nwell,pwell`, `allactivenonfet`, …) and are
dropped.

## Gate results (verbatim from the actual run)

All 3 CLI steps (project create / layout import / pex run
`--persist`) exited 0. The `pex run` summary:

```json
{"layout":"inv_1","nets":4,"totalResistance":1089.1580951024987,"totalGroundCapacitance":0.1577746044,"totalCoupling":0.0063175497,"perNet":[{"net":"N$0","resistance":665.2110471315846,"groundCapacitance":0.0525592836,"couplingCount":3},{"net":"N$1","resistance":176.1890668767507,"groundCapacitance":0.0410156064,"couplingCount":1},{"net":"N$2","resistance":154.3522138746803,"groundCapacitance":0.039510576000000006,"couplingCount":1},{"net":"N$3","resistance":93.40576721948305,"groundCapacitance":0.0246891384,"couplingCount":1}],"persistedRun":"66176ae1e900ad26"}
```

Persisted full report (`--persist`, run `66176ae1e900ad26`):
per-net `shapes` 3/9/8/6 (26 = the 9 conductor shapes POLY×1 +
LI×6 + MET1×2 plus the 17 CONT/MCON contact shapes merged into
the nets), `conflicts: []`, and coupling capacitances
`N$0–N$1 0.0009159885000000001`,
`N$0–N$2 0.0009159885000000001`,
`N$0–N$3 0.0044855727` (fF), summing to the
`totalCoupling` 0.0063175497 fF.

## Analysis / findings

- **Finite, plausible numbers on the real cell.** 4 nets, every
  resistance and ground capacitance finite and positive,
  coupling non-zero on 3 net pairs. There is no label layer in
  the skeleton, so nets are the extractor's `N$0`..`N$3`.
- **MET1 sheet checks out exactly**: the generated deck carries
  0.125 ohm/sq for MET1 (125 milliohms/sq ÷ 1000) and 0.026009
  fF/µm² ground area cap (26.009 aF/µm² ÷ 1000).
- **Magnitudes are dominated by LI and POLY**, as expected for
  this cell: LI at 12.8 ohm/sq and POLY at 48.2 ohm/sq over
  micron-scale narrow shapes give the hundreds-of-ohms
  series-sum resistances under the crate's documented
  per-shape `sheet * L / W` summation (a bounded series-chain
  convention, not a solved resistor network). Ground capacitances
  are correspondingly sub-fF for cell-scale areas.
- **Coupling is small because the geometry is small**: 21
  couplings are declared in the deck, but only pairs whose
  shapes actually overlap in this cell produce capacitance —
  3 unordered net pairs, 0.0063175497 fF in total.
- **First real-file run refused, grammar corrected**: the first
  gate attempt failed with `line 275: malformed defaultareacap
  line … found 6` on
  `defaultareacap nwell well dnwell dwell 120`. The real grammar
  has a six-token areacap form (type/plane of the layer below
  named explicitly); the generator now accepts 4- or 6-token
  `defaultareacap` with the value last, documented in
  `pex_deck_text_from_extract` and covered by the synthetic unit
  test's six-token line. The `nwell` type itself remains
  unbridged and skipped.
- **Recusals exercised by this gate:** perimeter, sidewall and
  side-overlap capacitance dropped (ground cap is the
  area-to-ground `defaultareacap * area` approximation, with
  Magic's plane-stack/shielding dependence flattened to one
  per-layer number); substrate and shielding terms dropped;
  contact resistance from `contact` lines validated then
  dropped (the deck `contact` directive carries no resistance);
  corner-variant resist/capacitance sections ignored (only the
  default `()` variant is read); derived types with no raw mask
  skipped (diffusion families, wells, `allactivenonfet`, type
  lists such as `nwell,pwell`); no labels bound (TEXT stripped);
  `RDL` omitted by the both-values rule.

## Verdict

PEX has no pass/fail verdict, so there is no `matched` analogue
to report — and none is claimed. The gate criterion is finite,
plausible R/C values plus named recusals, and it is met on the
real sky130A files and the real `inv_1` cell: a 7-conductor /
6-contact / 21-coupling deck generated from the real
extract+cifin pair runs through the normal compile/run/persist
path and produces finite per-net resistances (93.4–665.2 ohm),
ground capacitances (0.0247–0.0526 fF) and coupling (3 pairs,
0.0063175497 fF total). These numbers are an area-to-ground,
area-overlap skeleton approximation — explicitly not signoff
equivalence with Magic/PEX extraction.
